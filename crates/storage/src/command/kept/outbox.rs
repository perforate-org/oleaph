//! What the apps of a shard sent, until each was told what came of it.
//!
//! Mails to daemons are numbered as they are put here (`specs/mailbox`): 1,
//! 2, 3 and so on for each daemon, in a [`Line`](crate::Line) that begins with the first
//! of them. A half that splits off takes the mails of its keys along, with
//! the numbers they have, and begins a line of its own with the next.

use std::collections::BTreeMap;
use std::io;

use oleaph_codec::{DecodeError, Reader};
use oleaph_cow::{Id as _, Sharing};

use crate::across::Deadline;
use crate::command::call::Call;
use crate::command::install::DaemonName;
use crate::command::outcall::mail::{Mail, MailId};
use crate::command::outcall::{Outcall, OutcallId, Sent};
use crate::outcome::Abort;
use crate::span::Span;
use crate::version::Version;

/// How many daemons a shard's apps may send mails to.
const MOST_DAEMONS: usize = 10_000;

/// How many mails to daemons a shard keeps before it takes no more.
const MOST_MAILS: usize = 10_000;

/// How many bytes of them it keeps before it takes no more.
const MOST_BYTES: usize = 64 << 20;

/// The outcalls that await answers, in the order they were asked for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Outbox {
    awaited: Awaited,
    /// The daemons that were sent mails from keys that are here, with the
    /// last one numbered here.
    daemons: BTreeMap<DaemonName, Option<MailId>>,
}

impl Outbox {
    /// Whether there is room for what `outcalls` holds of mails.
    ///
    /// # Errors
    ///
    /// [`Abort::Overposted`] when there is not.
    pub(crate) fn admits<'sent>(
        &self,
        outcalls: impl IntoIterator<Item = &'sent Outcall>,
    ) -> Result<(), Abort> {
        let mails: Vec<&Mail> = outcalls.into_iter().filter_map(Outcall::mail).collect();
        if mails.is_empty() {
            return Ok(());
        }
        let to = Mail::addressees(&mails);
        let new = to.iter().filter(|to| !self.daemons.contains_key(**to));
        let daemons = self.daemons.len().saturating_add(new.count());
        if self.awaited.has_room(&mails) && daemons <= MOST_DAEMONS {
            Ok(())
        } else {
            Err(Abort::Overposted)
        }
    }

    /// Keeps the outcalls that a call applied at `at` on the shard's clock
    /// `now` `asked` for, each stamped with the key beside
    /// it: one the shard holds.
    pub(crate) fn put(
        &mut self,
        (at, now): (Version, Deadline),
        asked: impl IntoIterator<Item = (Vec<u8>, Sent)>,
    ) {
        for (index, (home, sent)) in (0_u32..).zip(asked) {
            let id = (at, index);
            let daemons = &mut self.daemons;
            let sent = sent.stamped((&home, id, now), |daemon| {
                daemons.entry(daemon.clone()).or_default()
            });
            self.awaited.insert(OutcallId::new(at, index), sent);
        }
    }

    /// Awaits no answer to `id` any more.
    pub(crate) fn forget(&mut self, id: OutcallId) {
        let _awaited = self.awaited.remove(id);
    }

    /// The outcall `id`, if it awaits an answer.
    pub(crate) fn get(&self, id: OutcallId) -> Option<&Sent> {
        self.awaited.get(id)
    }

    /// The outcall that is the mail `id`, if it awaits an answer.
    pub(crate) fn mail(&self, id: MailId) -> Option<OutcallId> {
        self.awaited.mail(id)
    }

    /// Everything that awaits an answer, in the order it was asked for.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (OutcallId, &Sent)> {
        self.awaited.iter()
    }

    /// The daemons whose mailboxes may hold something of the shard's apps.
    pub(crate) fn daemons(&self) -> impl Iterator<Item = &DaemonName> {
        self.daemons.keys()
    }

    /// Whether the first key of the handler of any is in `span`.
    pub(crate) fn is_from(&self, span: &Span) -> bool {
        let mut awaited = self.awaited.iter();
        awaited.any(|(_, sent)| span.contains(&Call::handling(sent).home()))
    }

    /// What the half of a split from `at` on keeps, which this one then does
    /// not: the outcalls whose handlers' first keys lie there.
    pub(crate) fn split_off(&mut self, at: &[u8]) -> Self {
        let leaves = |sent: &Sent| Call::handling(sent).home().as_slice() >= at;
        let moved = self.awaited.split_off(leaves);
        let daemons = self.daemons.keys();
        Self {
            awaited: moved,
            daemons: daemons.map(|daemon| (daemon.clone(), None)).collect(),
        }
    }

    /// Takes over what `other` keeps, of a shard whose keys came here at
    /// `at`, in its order. Mails keep their numbers, and further ones are
    /// numbered here as before.
    pub(crate) fn join(&mut self, other: &Self, at: Version) {
        // No call ran at `at`, so no outcall here has one of these ids.
        for (index, (_, sent)) in (0_u32..).zip(other.awaited.iter()) {
            self.awaited.insert(OutcallId::new(at, index), sent.clone());
        }
        for daemon in other.daemons.keys() {
            let _last = self.daemons.entry(daemon.clone()).or_default();
        }
    }

    /// Appends `count u32 | (id | sent)* | count u32 | (daemon | 0)*`, or
    /// `daemon | 1 | mail [24]` for one that was sent mails
    /// here, all in order.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_count(out, self.awaited.len())?;
        for (id, sent) in self.awaited.iter() {
            out.extend_from_slice(id.key().as_ref());
            sent.encode(out).map_err(io::Error::other)?;
        }
        put_count(out, self.daemons.len())?;
        for (daemon, last) in &self.daemons {
            daemon.encode(out).map_err(io::Error::other)?;
            match last {
                None => out.push(NONE),
                Some(last) => {
                    out.push(SOME);
                    out.extend_from_slice(last.key().as_ref());
                }
            }
        }
        Ok(())
    }

    /// Reads what [`Outbox::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Invalid`] when anything is out of order.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut awaited = Awaited::default();
        let mut newest: Option<OutcallId> = None;
        for _ in 0..reader.read::<u32>()? {
            let id = OutcallId::from(reader.read::<[u8; OutcallId::LEN]>()?);
            if newest.replace(id).is_some_and(|before| before >= id) {
                return Err(DecodeError::Invalid);
            }
            awaited.insert(id, Sent::decode(reader)?);
        }
        let mut daemons = BTreeMap::new();
        for _ in 0..reader.read::<u32>()? {
            let daemon = DaemonName::decode(reader)?;
            let last = match reader.read::<u8>()? {
                NONE => None,
                SOME => Some(MailId::from(reader.read::<[u8; MailId::LEN]>()?)),
                other => return Err(DecodeError::Tag(other)),
            };
            let last_name = daemons.last_key_value().map(|(name, _)| name);
            if last_name.is_some_and(|before| *before >= daemon) {
                return Err(DecodeError::Invalid);
            }
            let _new = daemons.insert(daemon, last);
        }
        Ok(Self { awaited, daemons })
    }
}

/// Outcalls in the order they were asked for, and the mails among them by
/// their numbers. A copy of the shard shares them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Awaited {
    sent: Sharing<OutcallId, Sent>,
    /// Where each mail is, which keeps its number wherever it goes.
    mails: Sharing<MailId, OutcallId>,
    load: Load,
}

/// How many mails there are, and how many bytes their requests hold.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Load {
    mails: usize,
    bytes: usize,
}

impl Load {
    /// What `mail` adds to it.
    fn of(mail: &Mail) -> Self {
        let bytes = mail.size();
        Self { mails: 1, bytes }
    }

    const fn with(self, other: Self) -> Self {
        Self {
            mails: self.mails.saturating_add(other.mails),
            bytes: self.bytes.saturating_add(other.bytes),
        }
    }

    const fn without(self, other: Self) -> Self {
        Self {
            mails: self.mails.saturating_sub(other.mails),
            bytes: self.bytes.saturating_sub(other.bytes),
        }
    }
}

/// The number of `sent`, if it is a mail.
fn number(sent: &Sent) -> Option<MailId> {
    Some(sent.outcall().mail()?.posted()?.id())
}

impl Awaited {
    const fn len(&self) -> usize {
        self.sent.len()
    }

    /// Whether there is room for `mails` too.
    fn has_room(&self, mails: &[&Mail]) -> bool {
        let new = mails.iter().map(|mail| Load::of(mail));
        let load = new.fold(self.load, Load::with);
        load.mails <= MOST_MAILS && load.bytes <= MOST_BYTES
    }

    fn get(&self, id: OutcallId) -> Option<&Sent> {
        self.sent.get(&id)
    }

    /// Where the mail `id` is, if it is one of them.
    fn mail(&self, id: MailId) -> Option<OutcallId> {
        self.mails.get(&id).copied()
    }

    fn iter(&self) -> impl Iterator<Item = (OutcallId, &Sent)> {
        self.sent.iter()
    }

    fn insert(&mut self, id: OutcallId, sent: Sent) {
        let load = sent.outcall().mail().map(Load::of);
        self.load = self.load.with(load.unwrap_or_default());
        if let Some(mail) = number(&sent) {
            let _new = self.mails.insert(&mail, id);
        }
        let _new = self.sent.insert(&id, sent);
    }

    fn remove(&mut self, id: OutcallId) -> Option<Sent> {
        let sent = self.sent.remove(&id)?;
        let load = sent.outcall().mail().map(Load::of);
        self.load = self.load.without(load.unwrap_or_default());
        if let Some(mail) = number(&sent) {
            let _place = self.mails.remove(&mail);
        }
        Some(sent)
    }

    /// Takes out those that `leaves` says.
    fn split_off(&mut self, leaves: impl Fn(&Sent) -> bool) -> Self {
        let left = self.iter().filter(|(_, sent)| leaves(sent));
        let left: Vec<OutcallId> = left.map(|(id, _)| id).collect();
        let taken = left.into_iter().map(|id| Some((id, self.remove(id)?)));
        taken.flatten().collect()
    }
}

impl FromIterator<(OutcallId, Sent)> for Awaited {
    fn from_iter<T: IntoIterator<Item = (OutcallId, Sent)>>(iter: T) -> Self {
        let mut awaited = Self::default();
        for (id, sent) in iter {
            awaited.insert(id, sent);
        }
        awaited
    }
}

/// Appends `count` as a `u32`.
fn put_count(out: &mut Vec<u8>, count: usize) -> io::Result<()> {
    let count = u32::try_from(count).map_err(io::Error::other)?;
    out.extend_from_slice(&count.to_le_bytes());
    Ok(())
}

/// The tag of a daemon that was sent no mail here.
const NONE: u8 = 0;
/// The tag of one that was.
const SOME: u8 = 1;

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use oleaph_codec::{DecodeError, Reader};

    use super::{MOST_BYTES, MOST_DAEMONS, MOST_MAILS, Outbox};
    use crate::across::Deadline;
    use crate::command::outcall::mail::{LIFE, Mail, MailId};
    use crate::command::outcall::{Method, Outcall, OutcallId, Recipient, Request, Sent};
    use crate::outcome::Abort;
    use crate::span::{End, Span};
    use crate::version::Version;

    const NOW: Deadline = Deadline::from_millis(1_000);

    /// A mail to `daemon` that takes `bytes`, whose answer a handler takes that declares
    /// `key` of its app.
    fn mail(daemon: &str, key: &str, bytes: usize) -> Outcall {
        let request = Request::new(Method::Post, "", 100).with_body(vec![b'x'; bytes]);
        let mail = Mail::new(daemon.parse().unwrap(), request);
        Outcall::to(Recipient::Daemon(mail), b"heard").with_prefixes(vec![key.as_bytes().to_vec()])
    }

    /// Puts `outcalls` of the app `shop` in `outbox` at version `at`.
    fn put(outbox: &mut Outbox, at: u64, outcalls: impl IntoIterator<Item = Outcall>) {
        let sent = outcalls.into_iter().map(|outcall| {
            let sent = Sent::new("shop".parse().unwrap(), outcall);
            (b"home".to_vec(), sent)
        });
        outbox.put((Version::new(at), NOW), sent);
    }

    /// The mails of `outbox` that `daemon` is asked, in order.
    fn numbers(outbox: &Outbox, daemon: &str) -> Vec<MailId> {
        let mails = outbox.iter().filter_map(|(_, sent)| sent.outcall().mail());
        mails
            .filter(|mail| mail.daemon().to_string() == daemon)
            .map(|mail| mail.posted().unwrap().id())
            .collect()
    }

    /// Whether `outbox` finds each of its mails by its number, and nothing else
    /// by that of one of `gone`.
    fn finds(outbox: &Outbox, gone: &[MailId]) -> bool {
        let mails = outbox
            .iter()
            .filter_map(|(id, sent)| Some((id, sent.outcall().mail()?.posted()?.id())));
        let mut mails = mails.map(|(id, mail)| outbox.mail(mail) == Some(id));
        mails.all(|found| found) && gone.iter().all(|id| outbox.mail(*id).is_none())
    }

    fn encoded(outbox: &Outbox) -> Vec<u8> {
        let mut out = Vec::new();
        outbox.encode(&mut out).unwrap();
        out
    }

    #[test]
    fn a_shard_numbers_its_mails_to_each_daemon() {
        let mut outbox = Outbox::default();
        let timer = Outcall::to(Recipient::Later(NOW), b"rang");
        put(
            &mut outbox,
            1,
            [mail("bot", "a", 1), timer, mail("clerk", "a", 1)],
        );
        put(&mut outbox, 2, [mail("bot", "b", 1)]);
        let [one, two] = numbers(&outbox, "bot")[..] else {
            panic!("two mails");
        };
        assert_eq!((one.number(), two.number()), (1, 2));
        assert_eq!(one.line(), two.line());
        let [other] = numbers(&outbox, "clerk")[..] else {
            panic!("one mail");
        };
        assert_eq!(other.number(), 1);
        assert_ne!(other.line(), one.line(), "a line for each daemon");

        outbox.forget(OutcallId::new(Version::new(2), 0));
        put(&mut outbox, 3, [mail("bot", "b", 1)]);
        let last = numbers(&outbox, "bot").pop().unwrap();
        assert_eq!(
            (last.line(), last.number()),
            (one.line(), 3),
            "none has a number again"
        );
        assert!(finds(&outbox, &[two]));
        let sent = outbox.get(OutcallId::new(Version::new(3), 0)).unwrap();
        let posted = sent.outcall().mail().unwrap().posted().unwrap();
        let four_days = Duration::from_hours(96);
        assert_eq!(posted.until(), NOW.after(four_days));
    }

    #[test]
    fn a_mail_waits_as_long_as_its_app_says_and_no_longer_than_any_may() {
        let mut outbox = Outbox::default();
        let brief = Duration::from_secs(5);
        for (life, waits) in [(brief, brief), (LIFE.saturating_mul(2), LIFE)] {
            let mail = Mail::new("brief".parse().unwrap(), Request::new(Method::Get, "", 1));
            let asked = Outcall::to(Recipient::Daemon(mail.within(life)), b"");
            assert!(!asked.is_followed(), "nobody takes the answer");
            put(&mut outbox, 4, [asked]);
            let sent = outbox.get(OutcallId::new(Version::new(4), 0)).unwrap();
            let posted = sent.outcall().mail().unwrap().posted().unwrap();
            assert_eq!(posted.until(), NOW.after(waits), "{life:?}");
            assert!(!sent.outcall().is_followed());
        }
        assert!(mail("bot", "a", 1).is_followed(), "`heard` does");
    }

    #[test]
    fn halves_keep_the_numbers_and_number_apart() {
        let mut low = Outbox::default();
        put(&mut low, 1, [mail("bot", "a", 1), mail("bot", "z", 1)]);
        let [first, second] = numbers(&low, "bot")[..] else {
            panic!("two mails");
        };
        let mut high = low.split_off(b"app/shop/m");
        assert_eq!(numbers(&low, "bot"), [first]);
        assert_eq!(numbers(&high, "bot"), [second]);
        assert!(finds(&low, &[second]) && finds(&high, &[first]));

        put(&mut low, 2, [mail("bot", "a", 1)]);
        put(&mut high, 2, [mail("bot", "z", 1)]);
        let third = numbers(&low, "bot").pop().unwrap();
        assert_eq!((third.line(), third.number()), (first.line(), 3));
        let apart = numbers(&high, "bot").pop().unwrap();
        assert_eq!(apart.number(), 1);
        assert_ne!(apart.line(), first.line());

        low.join(&high, Version::new(3));
        assert_eq!(numbers(&low, "bot"), [first, third, second, apart]);
        assert!(finds(&low, &[]), "where they are now");
        let read = Outbox::decode(&mut Reader::new(&encoded(&low))).unwrap();
        assert!(finds(&read, &[]));
        put(&mut low, 4, [mail("bot", "z", 1)]);
        let last = numbers(&low, "bot").pop().unwrap();
        assert_eq!(
            (last.line(), last.number()),
            (first.line(), 4),
            "in the line it had"
        );
    }

    #[test]
    fn an_outcall_is_from_where_its_handler_first_key_is() {
        let mut outbox = Outbox::default();
        put(&mut outbox, 1, [mail("bot", "m", 1)]);
        let from = |start: &str| Span::new(start, End::Unbounded).unwrap();
        assert!(outbox.is_from(&from("app/shop/m")));
        assert!(!outbox.is_from(&from("app/shop/n")));
    }

    #[test]
    fn a_half_knows_the_daemons_that_its_keys_asked() {
        let mut low = Outbox::default();
        put(&mut low, 1, [mail("bot", "z", 1)]);
        low.forget(OutcallId::new(Version::new(1), 0));
        let high = low.split_off(b"app/shop/m");
        let mut other = Outbox::default();
        other.join(&high, Version::new(5));
        for outbox in [&low, &high, &other] {
            let daemons: Vec<_> = outbox.daemons().map(ToString::to_string).collect();
            assert_eq!(daemons, ["bot"]);
        }
    }

    //= docs/apps.md#ask-a-daemon
    //# A shard keeps 10,000 unanswered requests, or 64 MiB of them.
    #[test]
    fn there_is_room_for_so_many_mails_and_bytes() {
        let mut outbox = Outbox::default();
        let timer = Outcall::to(Recipient::Later(NOW), b"rang");
        let half = MOST_BYTES.div_euclid(2);
        put(&mut outbox, 1, [mail("bot", "a", half)]);
        let (fits, over) = (mail("bot", "z", half), mail("bot", "z", half + 1));
        assert_eq!(outbox.admits([&fits]), Ok(()));
        assert_eq!(outbox.admits([&over]), Err(Abort::Overposted));
        put(&mut outbox, 2, [over]);
        assert_eq!(outbox.admits([&timer]), Ok(()), "no mail");
        let small = mail("bot", "a", 0);
        assert_eq!(outbox.admits([&small]), Err(Abort::Overposted));

        let mut high = outbox.split_off(b"app/shop/m");
        assert_eq!(outbox.admits([&fits]), Ok(()), "half of it went");
        assert_eq!(high.admits([&fits]), Err(Abort::Overposted));
        high.forget(OutcallId::new(Version::new(2), 0));
        assert_eq!(high.admits([&fits, &fits]), Ok(()));
        put(&mut high, 3, [fits]);
        outbox.join(&high, Version::new(3));
        assert_eq!(outbox.admits([&small]), Ok(()));
        assert_eq!(
            outbox.admits([&mail("bot", "a", 1)]),
            Err(Abort::Overposted)
        );

        let mut many = Outbox::default();
        put(&mut many, 1, (1..MOST_MAILS).map(|_| small.clone()));
        assert_eq!(many.admits([&small]), Ok(()));
        assert_eq!(many.admits([&small, &small]), Err(Abort::Overposted));
    }

    #[test]
    fn an_app_cannot_make_up_daemons_without_end() {
        let mut outbox = Outbox::default();
        let names = 1..MOST_DAEMONS;
        put(
            &mut outbox,
            1,
            names.map(|number| mail(&format!("d{number}"), "a", 0)),
        );
        for (_, sent) in outbox.clone().iter() {
            assert!(sent.outcall().mail().is_some());
        }
        let ids: Vec<_> = outbox.iter().map(|(id, _)| id).collect();
        for id in ids {
            outbox.forget(id);
        }
        let (one, two) = (mail("one", "a", 0), mail("two", "a", 0));
        assert_eq!(outbox.admits([&one, &one]), Ok(()));
        assert_eq!(outbox.admits([&one, &two]), Err(Abort::Overposted));
        assert_eq!(outbox.admits([&one, &mail("d1", "a", 0)]), Ok(()));
    }

    #[test]
    fn it_round_trips_in_order_only() {
        let mut outbox = Outbox::default();
        let decoded = |bytes: &[u8]| Outbox::decode(&mut Reader::new(bytes));
        assert_eq!(decoded(&encoded(&outbox)), Ok(outbox.clone()));
        put(&mut outbox, 1, [mail("bot", "a", 3), mail("clerk", "z", 4)]);
        assert_eq!(decoded(&encoded(&outbox)), Ok(outbox.clone()));
        let high = outbox.split_off(b"app/shop/m");
        assert_eq!(decoded(&encoded(&high)), Ok(high));

        outbox.forget(OutcallId::new(Version::new(1), 0));
        let bytes = encoded(&outbox.split_off(b""));
        let (none, daemons) = bytes.split_at(4);
        assert_eq!(none, [0; 4]);
        let bot = &daemons[4..12];
        let twice = [none, &2_u32.to_le_bytes(), bot, bot].concat();
        assert_eq!(decoded(&twice), Err(DecodeError::Invalid));
    }
}
