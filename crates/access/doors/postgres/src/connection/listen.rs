//! Who listens on which channel, and what `NOTIFY` tells them.
//!
//! A notice is told once the transaction that it is of is done, to those
//! who listen then, and is kept nowhere: whoever is not there does not hear
//! it later. Each hears what one server hands on in the order in which the
//! transactions came to their end there.
//!
//! Where a committee keeps the space, it tells them itself, as it makes the
//! changes ([`Voice::Committee`]): no server is believed that says what another
//! client told there, and all hear of the transactions in the same order.

use std::collections::{BTreeMap, BTreeSet};
use std::mem;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use futures_util::future::{Either, select};
use oleaph_doors::listening::{Alone, Ears, Heard, Inbox, Listeners, Message, Relay};
use oleaph_query::{Bulletin, Notice, Voice};
use oleaph_shard::SpaceId;
use parking_lot::Mutex;

use crate::refusal::{Refusal, State};

/// A channel of a space, and who is heard on it.
type Place = (Voice, SpaceId, String);

/// The channels of a server's spaces, and who listens on each.
#[derive(Debug)]
pub struct Channels {
    listening: Mutex<Listeners<Place, Arc<Said>>>,
    opened: AtomicU64,
    relay: Arc<dyn Relay>,
}

impl Default for Channels {
    fn default() -> Self {
        Self::relaying(Arc::new(Alone))
    }
}

impl Channels {
    /// Channels that hand what clients say on them on through `relay` too.
    #[must_use]
    pub fn relaying(relay: Arc<dyn Relay>) -> Self {
        Self {
            listening: Mutex::default(),
            opened: AtomicU64::new(0),
            relay,
        }
    }

    /// Hands `message`, said on `channel` elsewhere and handed on here by a
    /// [`Relay`], to each connection that listens there, unless a committee keeps
    /// the space.
    pub fn hear(&self, channel: &[u8], message: &[u8]) {
        if let Some((space, said)) = read(channel, message) {
            self.hand((Voice::Asker, space), &Arc::new(said));
        }
    }

    /// Hands the notices of `bulletin`, a [`Bulletin`] that the committee of
    /// `space` told, to each connection that listens for them.
    pub fn attend(&self, space: SpaceId, bulletin: &[u8]) {
        let Ok(bulletin) = Bulletin::decode(bulletin) else {
            return;
        };
        let (process, notices) = bulletin.into_parts();
        for notice in notices {
            self.hand(
                (Voice::Committee, space),
                &Arc::new(Said { process, notice }),
            );
        }
    }

    /// Hands `said` to each connection that listens on its channel in
    /// `space`, here and through the relay.
    fn publish(&self, space: SpaceId, said: Said) {
        let channel = [&space.get().to_le_bytes(), said.notice.channel().as_bytes()].concat();
        let payload = said.notice.payload().as_bytes();
        let message = [&said.process.to_le_bytes(), payload].concat();
        self.relay.relay(&channel, &message);
        self.hand((Voice::Asker, space), &Arc::new(said));
    }

    /// Hands `said` by `voice` to each connection here that listens for it.
    fn hand(&self, (voice, space): (Voice, SpaceId), said: &Arc<Said>) {
        let place = (voice, space, said.notice.channel().to_owned());
        let _reached = self.listening.lock().hand(&place, said);
    }
}

/// What a relay handed on as `message` on `channel`, and in which space.
fn read(channel: &[u8], message: &[u8]) -> Option<(SpaceId, Said)> {
    let (space, name) = channel.split_first_chunk()?;
    let (process, payload) = message.split_first_chunk()?;
    let text = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).ok();
    let said = Said {
        process: u32::from_le_bytes(*process),
        notice: Notice::new(text(name)?, text(payload)?).ok()?,
    };
    Some((SpaceId::new(u32::from_le_bytes(*space)), said))
}

/// A notice, and who gave it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Said {
    /// The process, as clients call a connection.
    pub process: u32,
    pub notice: Notice,
}

/// What a connection heard, one after another: nothing, if it fell behind.
#[derive(Debug)]
pub(crate) struct Gathered(Vec<Arc<Said>>);

impl Gathered {
    /// What was said, in the order in which it is to be told.
    pub(crate) fn each(&self) -> impl Iterator<Item = &Said> {
        self.0.iter().map(Arc::as_ref)
    }
}

impl Message for Said {
    fn size(&self) -> usize {
        let (channel, payload) = (self.notice.channel(), self.notice.payload());
        channel.len().saturating_add(payload.len())
    }
}

/// What a transaction has done about channels once it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Word {
    /// Others are told.
    Tell(Notice),
    /// The connection listens on a channel.
    Listen(String),
    /// It does no more: on one, or on any.
    Leave(Option<String>),
}

/// The notices that `words` have others told, in their order.
pub(super) fn told(words: &[Word]) -> Vec<Notice> {
    let notices = words.iter().filter_map(|word| match word {
        Word::Tell(notice) => Some(notice.clone()),
        Word::Listen(_) | Word::Leave(_) => None,
    });
    notices.collect()
}

/// What one connection listens on, and hears: nothing more once dropped.
#[derive(Debug)]
pub(super) struct Listens {
    channels: Arc<Channels>,
    space: SpaceId,
    id: u64,
    process: u32,
    inbox: Inbox<Arc<Said>>,
    ears: Ears<Arc<Said>>,
    /// The channels that it listens on, and who is heard there.
    on: BTreeMap<String, Voice>,
    /// What it heard while it waited for [its own](Self::echo).
    heard: Vec<Arc<Said>>,
    keeping: Keeping,
}

/// Whether a connection keeps up with what it hears.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Keeping {
    Up,
    /// It fell too far behind, and hears no more.
    Behind,
}

impl Listens {
    /// Those of the connection `process` to `space`, which listens on none of
    /// the `channels` yet.
    pub(super) fn new(channels: Arc<Channels>, space: SpaceId, process: u32) -> Self {
        let (inbox, ears) = Ears::new();
        Self {
            id: channels.opened.fetch_add(1, Ordering::Relaxed),
            channels,
            space,
            process,
            inbox,
            ears,
            on: BTreeMap::new(),
            heard: Vec::new(),
            keeping: Keeping::Up,
        }
    }

    /// Hears from now on what `voice` says where `words` have it listen, of one
    /// transaction that is not done yet: it may hear of that, and is to.
    pub(super) fn expect(&self, voice: Voice, words: &[Word]) {
        let mut listening = self.channels.listening.lock();
        for word in words {
            if let Word::Listen(name) = word {
                let place = (voice, self.space, name.clone());
                listening.listen(place, self.id, &self.inbox);
            }
        }
    }

    /// Does as `words` say, of one transaction that is done and that it
    /// [expected](Self::expect) by the same `voice`.
    pub(super) fn heed(&mut self, voice: Voice, words: Vec<Word>) {
        let mut left = Vec::new();
        for word in words {
            match word {
                Word::Tell(_) => {}
                Word::Listen(name) => {
                    let _was = self.on.insert(name, voice);
                }
                Word::Leave(Some(name)) => left.extend(self.on.remove_entry(&name)),
                Word::Leave(None) => left.extend(mem::take(&mut self.on)),
            }
        }
        self.leave(left);
    }

    /// The transaction came to nothing that it [expected](Self::expect) by
    /// `voice` and that has these `words`.
    pub(super) fn withdraw(&self, voice: Voice, words: Vec<Word>) {
        let listened = words.into_iter().filter_map(|word| match word {
            Word::Listen(name) => Some((name, voice)),
            Word::Tell(_) | Word::Leave(_) => None,
        });
        self.leave(listened.collect());
    }

    /// Hears nothing more on `channels`, but for those that it listens on.
    fn leave(&self, channels: Vec<(String, Voice)>) {
        let mut listening = self.channels.listening.lock();
        for (name, voice) in channels {
            if !self.on.contains_key(&name) {
                listening.leave(&(voice, self.space, name), self.id);
            }
        }
    }

    /// Tells others of the notices `given`, which are of one transaction that is done,
    /// the same only once. Where its `voice` is not that of who asked, others are
    /// told already: then it waits, but not for longer than `patience`, until it
    /// heard those itself that it listens for, as whoever tells something hears
    /// that before anything else.
    pub(super) async fn tell(
        &mut self,
        (voice, given): (Voice, Vec<Notice>),
        patience: impl Future<Output = ()>,
    ) {
        let Some(bulletin) = Bulletin::new(self.process, given) else {
            return;
        };
        let (process, notices) = bulletin.into_parts();
        match voice {
            Voice::Asker => {
                for notice in notices {
                    self.channels.publish(self.space, Said { process, notice });
                }
            }
            Voice::Committee => self.echo(notices, patience).await,
        }
    }

    /// Waits, but not for longer than `patience`, until it heard those of
    /// `notices`, its own, that it listens for.
    async fn echo(&mut self, notices: Vec<Notice>, patience: impl Future<Output = ()>) {
        let mut missing: BTreeSet<Notice> = notices
            .into_iter()
            .filter(|notice| self.on.contains_key(notice.channel()))
            .collect();
        let mut patience = pin!(patience);
        while !missing.is_empty() && self.keeping == Keeping::Up {
            let heard = {
                let next = pin!(self.ears.next());
                match select(next, patience.as_mut()).await {
                    Either::Left((heard, _)) => heard,
                    Either::Right(_) => return,
                }
            };
            let said = self.kept(heard);
            let own = said.as_ref().filter(|said| said.process == self.process);
            let _was = own.is_some_and(|own| missing.remove(&own.notice));
            self.heard.extend(said);
        }
    }

    /// Whether it keeps up with what it hears.
    ///
    /// # Errors
    ///
    /// It does not, and is to end.
    pub(super) fn check(&self) -> Result<(), Refusal> {
        match self.keeping {
            Keeping::Up => Ok(()),
            Keeping::Behind => {
                let said =
                    "terminating connection because it fell too far behind what it listens to";
                Err(Refusal::new(State::TooLarge, said).fatal())
            }
        }
    }

    /// What it heard, once there is something: whoever stops waiting loses
    /// nothing.
    pub(super) async fn next(&mut self) -> Gathered {
        if self.heard.is_empty() {
            let first = self.ears.next().await;
            let first = self.kept(first);
            self.heard.extend(first);
        }
        self.ready()
    }

    /// What it heard by now.
    pub(super) fn ready(&mut self) -> Gathered {
        let mut all = mem::take(&mut self.heard);
        while let Some(heard) = self.ears.ready() {
            all.extend(self.kept(heard));
        }
        // It may listen there no more.
        all.retain(|said| self.on.contains_key(said.notice.channel()));
        Gathered(all)
    }

    /// What was `heard`, unless it is that it fell behind.
    fn kept(&mut self, heard: Heard<Arc<Said>>) -> Option<Arc<Said>> {
        match heard {
            Heard::Message(said) => Some(said),
            Heard::Cut => {
                self.keeping = Keeping::Behind;
                None
            }
        }
    }
}

impl Drop for Listens {
    fn drop(&mut self) {
        self.channels.listening.lock().forget(self.id);
    }
}

#[cfg(test)]
mod tests {
    use std::future::{pending, ready};
    use std::sync::Arc;

    use futures_util::FutureExt as _;
    use oleaph_doors::listening::{MOST_WAITING, Relay};
    use oleaph_query::{Bulletin, Notice, Voice};
    use oleaph_shard::SpaceId;

    use super::{Channels, Gathered, Listens, Said, Word, told};

    /// The channels of another server, which hear all that is said on these.
    #[derive(Debug)]
    struct Toward(Arc<Channels>);

    impl Relay for Toward {
        fn relay(&self, channel: &[u8], message: &[u8]) {
            self.0.hear(channel, message);
        }
    }

    fn tell(channel: &str, payload: &str) -> Word {
        Word::Tell(Notice::new(channel.to_owned(), payload.to_owned()).unwrap())
    }

    fn listen(channel: &str) -> Word {
        Word::Listen(channel.to_owned())
    }

    /// Has `listens` do as `words` say, of a transaction that is done.
    fn heed(listens: &mut Listens, words: Vec<Word>) {
        let notices = told(&words);
        listens.expect(Voice::Asker, &words);
        listens.heed(Voice::Asker, words);
        let telling = listens.tell((Voice::Asker, notices), pending());
        telling.now_or_never().unwrap();
    }

    fn texts(heard: &Gathered) -> Vec<String> {
        let text = |said: &Said| {
            let Said { process, notice } = said;
            format!("{process} {} {}", notice.channel(), notice.payload())
        };
        heard.each().map(text).collect()
    }

    #[test]
    fn whoever_listens_hears_what_is_said_on_the_same_channel_of_the_space() {
        let there = Arc::new(Channels::default());
        let here = Arc::new(Channels::relaying(Arc::new(Toward(Arc::clone(&there)))));
        let space = SpaceId::new(300);
        let mut one = Listens::new(Arc::clone(&here), space, 7);
        let mut far = Listens::new(there, space, 8);
        let mut other = Listens::new(Arc::clone(&here), SpaceId::new(301), 9);
        heed(&mut far, vec![listen("a")]);
        heed(&mut other, vec![listen("a")]);
        assert!(one.next().now_or_never().is_none());
        // It hears what it says itself, though it listens later, and once.
        heed(
            &mut one,
            vec![tell("a", "x"), tell("a", ""), tell("a", "x"), listen("a")],
        );
        heed(&mut one, vec![tell("b", "nobody"), tell("a", "x")]);
        for listens in [&mut one, &mut far] {
            let heard = listens.next().now_or_never().unwrap();
            assert_eq!(texts(&heard), ["7 a x", "7 a ", "7 a x"]);
        }
        assert!(texts(&other.ready()).is_empty());
        heed(
            &mut one,
            vec![listen("b"), Word::Leave(Some("a".to_owned()))],
        );
        heed(&mut one, vec![tell("a", "1"), tell("b", "2")]);
        assert_eq!(texts(&one.ready()), ["7 b 2"]);
        heed(&mut one, vec![Word::Leave(None), tell("b", "3")]);
        assert!(texts(&one.ready()).is_empty());
        drop((one, other));
        assert_eq!(here.listening.lock().places().count(), 0);
    }

    #[test]
    fn what_is_no_notice_is_not_heard() {
        let channels = Arc::new(Channels::default());
        let mut one = Listens::new(Arc::clone(&channels), SpaceId::new(1), 7);
        heed(&mut one, vec![listen("a")]);
        let channel = b"\x01\0\0\0a";
        for (named, message) in [
            (&channel[..], &b"\0\0\0"[..]),
            (&channel[..3], b"\0\0\0\0x"),
            (&channel[..4], b"\0\0\0\0x"),
            (channel, b"\0\0\0\0\xff"),
        ] {
            channels.hear(named, message);
        }
        assert!(texts(&one.ready()).is_empty());
        channels.hear(channel, b"\x02\x01\0\0x");
        assert_eq!(texts(&one.ready()), ["258 a x"]);
    }

    /// That `process` told `payloads` on channel `a`, as a committee tells it.
    fn bulletin(process: u32, payloads: &[&str]) -> Vec<u8> {
        let notices = payloads.iter().map(|payload| {
            let notice = Notice::new("a".to_owned(), (*payload).to_owned());
            notice.unwrap()
        });
        let bulletin = Bulletin::new(process, notices.collect());
        bulletin.unwrap().encode().unwrap()
    }

    #[test]
    fn where_a_committee_keeps_the_space_nobody_else_is_heard() {
        let channels = Arc::new(Channels::default());
        let space = SpaceId::new(1);
        let listening = |voice| {
            let mut listens = Listens::new(Arc::clone(&channels), space, 7);
            listens.expect(voice, &[listen("a")]);
            listens.heed(voice, vec![listen("a")]);
            listens
        };
        let mut kept = listening(Voice::Committee);
        let mut led = listening(Voice::Asker);
        channels.hear(b"\x01\0\0\0a", b"\x02\0\0\0one");
        channels.attend(space, &bulletin(3, &["x", "y"]));
        channels.attend(SpaceId::new(2), &bulletin(3, &["elsewhere"]));
        channels.attend(space, b"no bulletin");
        assert_eq!(texts(&kept.ready()), ["3 a x", "3 a y"]);
        assert_eq!(texts(&led.ready()), ["2 a one"]);
    }

    #[test]
    fn whoever_has_a_committee_tell_something_waits_until_it_hears_it() {
        let channels = Arc::new(Channels::default());
        let space = SpaceId::new(1);
        let mut one = Listens::new(Arc::clone(&channels), space, 7);
        let words = vec![listen("a"), tell("a", "x"), tell("b", "not for it")];
        let notices = told(&words);
        one.expect(Voice::Committee, &words);
        one.heed(Voice::Committee, words);
        channels.attend(space, &bulletin(8, &["x"]));
        {
            let mut telling = Box::pin(one.tell((Voice::Committee, notices), pending()));
            assert!(telling.as_mut().now_or_never().is_none(), "another's");
            channels.attend(space, &bulletin(7, &["x"]));
            telling.now_or_never().unwrap();
        }
        assert_eq!(texts(&one.ready()), ["8 a x", "7 a x"]);
        let lost = vec![Notice::new("a".to_owned(), "lost".to_owned()).unwrap()];
        let telling = one.tell((Voice::Committee, lost), ready(()));
        telling.now_or_never().unwrap();
        assert!(texts(&one.ready()).is_empty());
    }

    #[test]
    fn whoever_expected_what_came_to_nothing_hears_nothing() {
        let channels = Arc::new(Channels::default());
        let space = SpaceId::new(1);
        let mut one = Listens::new(Arc::clone(&channels), space, 7);
        one.expect(Voice::Committee, &[listen("a")]);
        channels.attend(space, &bulletin(8, &["x"]));
        one.withdraw(Voice::Committee, vec![listen("a")]);
        assert!(texts(&one.ready()).is_empty());
        assert_eq!(channels.listening.lock().places().count(), 0);
        one.expect(Voice::Committee, &[listen("a")]);
        one.heed(Voice::Committee, vec![listen("a")]);
        one.withdraw(Voice::Committee, vec![listen("a")]);
        channels.attend(space, &bulletin(8, &["y"]));
        assert_eq!(texts(&one.ready()), ["8 a y"], "it listened before");
    }

    #[test]
    fn whoever_does_not_read_is_to_end() {
        let channels = Arc::new(Channels::default());
        let mut one = Listens::new(channels, SpaceId::new(1), 7);
        heed(&mut one, vec![listen("a")]);
        let payload = "x".repeat(4000);
        let many = MOST_WAITING.div_ceil(payload.len());
        for number in 0..many {
            heed(&mut one, vec![tell("a", &format!("{number}{payload}"))]);
        }
        one.check().unwrap();
        assert!(one.ready().each().count() < many);
        let _behind = one.check().unwrap_err();
    }
}
