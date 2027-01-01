//! What a call of an app across shards leaves on them besides its writes
//! and what it changes in the graph: that it ran, if it is to run once,
//! what it publishes, and its outcalls.
//!
//! A call on one shard leaves all of it there as it applies. One across
//! shards leaves each on the shard that looks for it later, as the part of
//! the call there commits ([`Part::leaving`]): that it ran, and
//! what it publishes, where its own first key is; and an outcall where the
//! first key of the handler that takes the answer is, since the shard whose
//! outbox holds it runs that handler.
//!
//! [`Part::leaving`]: crate::Part::leaving

use oleaph_codec::{DecodeError, Reader, put_bytes};

use crate::command::app::AppName;
use crate::command::call::Call;
use crate::command::outcall::cause::{Cause, Once};
use crate::command::outcall::{Outcall, Sent};
use crate::command::script::asked::{Asked, Published};
use crate::error::{Error, Result};
use crate::outcome::Interpreted;
use crate::span::{Span, Spans};

/// The tag of nothing left.
const NOTHING: u8 = 0;
/// The tag of something left.
const SOMETHING: u8 = 1;

/// An outcall, with the first key of the handler that takes its answer.
type Homed = (Vec<u8>, Sent);

/// What a call of an app across shards leaves on some of them besides its
/// writes, once it commits.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Leaving {
    /// The first key of the call, whose shard keeps `ran` and tells
    /// `published`: empty when there is neither.
    home: Vec<u8>,
    ran: Option<Once>,
    published: Vec<Published>,
    /// Its outcalls, each kept by the shard of its handler's first key.
    sent: Vec<Sent>,
}

impl Leaving {
    /// What `call` leaves when it replied `reply` and asked for `asked`: a
    /// call of no app leaves nothing.
    #[must_use]
    pub fn of(call: &Call, reply: &Interpreted, asked: Asked) -> Self {
        let Some(app) = call.app_name() else {
            return Self::default();
        };
        let (outcalls, published) = asked.into_parts();
        let sent = outcalls
            .into_iter()
            .map(|outcall| Sent::new(app.clone(), outcall).of_person(call.person()));
        let mut left = Self {
            home: Vec::new(),
            ran: call.once(reply),
            published,
            sent: sent.collect(),
        };
        if left.stays_home() {
            left.home = call.home();
        }
        left
    }

    /// Whether it leaves nothing.
    pub(crate) const fn is_empty(&self) -> bool {
        !self.stays_home() && self.sent.is_empty()
    }

    /// Whether it leaves anything where the call's first key is.
    const fn stays_home(&self) -> bool {
        self.ran.is_some() || !self.published.is_empty()
    }

    /// A key of each shard it leaves something on: each takes part in the
    /// call, whatever it does there.
    pub fn homes(&self) -> impl Iterator<Item = Vec<u8>> + '_ {
        let home = self.stays_home().then(|| self.home.clone());
        home.into_iter()
            .chain(self.sent.iter().map(|sent| Call::handling(sent).home()))
    }

    /// What of it a shard that holds `held` keeps.
    #[must_use]
    pub fn within(&self, held: &Spans) -> Self {
        let mut here = if self.stays_home() && held.contains(&self.home) {
            self.clone()
        } else {
            Self::default()
        };
        let sent = self.sent.iter().cloned();
        here.sent = sent
            .filter(|sent| held.contains(&Call::handling(sent).home()))
            .collect();
        here
    }

    /// Whether `held` holds every key it is left at.
    pub(crate) fn fits(&self, held: &Spans) -> bool {
        self.homes().all(|home| held.contains(&home))
    }

    /// Whether any key it is left at is in `span`.
    pub(crate) fn touches(&self, span: &Span) -> bool {
        self.homes().any(|home| span.contains(&home))
    }

    /// What brought the call, if that it ran is left here.
    pub(crate) fn cause(&self) -> Option<Cause> {
        self.ran.as_ref().map(Once::cause)
    }

    /// The outcalls it leaves.
    pub(in crate::command::kept) fn outcalls(&self) -> impl Iterator<Item = &Outcall> {
        self.sent.iter().map(Sent::outcall)
    }

    /// That the call ran, what it publishes, and its outcalls, each with its
    /// handler's first key.
    pub(in crate::command::kept) fn into_parts(self) -> (Option<Once>, Vec<Published>, Vec<Homed>) {
        let sent = self.sent.into_iter();
        let sent = sent.map(|sent| (Call::handling(&sent).home(), sent));
        (self.ran, self.published, sent.collect())
    }

    /// Appends `0` for nothing, or `1 | home | ran | count u32 |
    /// published* | count u32 | sent*`, the home length prefixed and the
    /// others as [`Once::put`], [`Published::encode`] and [`Sent::encode`]
    /// write them.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        if self.is_empty() {
            out.push(NOTHING);
            return Ok(());
        }
        out.push(SOMETHING);
        put_bytes(out, &self.home).map_err(Error::too_large)?;
        Once::put(self.ran.as_ref(), out)?;
        put_count(out, self.published.len())?;
        for published in &self.published {
            published.encode(out)?;
        }
        put_count(out, self.sent.len())?;
        self.sent.iter().try_for_each(|sent| sent.encode(out))
    }

    /// Reads what [`Leaving::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            NOTHING => return Ok(Self::default()),
            SOMETHING => {}
            other => return Err(DecodeError::Tag(other)),
        }
        let home = reader.bytes()?.to_vec();
        let ran = Once::read(reader)?;
        let texts = reader.read::<u32>()?;
        let published = (0..texts).map(|_| Published::decode(reader));
        let published = published.collect::<Result<_, _>>()?;
        let sends = reader.read::<u32>()?;
        let sent = (0..sends).map(|_| Sent::decode(reader));
        Ok(Self {
            home,
            ran,
            published,
            sent: sent.collect::<Result<_, _>>()?,
        })
    }
}

/// Whether a call of `app` that asked for `asked` leaves each outcall on the
/// shard that holds `keys`, its handler's first among them, if it runs on
/// one: a call that does not runs again across shards, to leave it on the
/// one that does.
pub(crate) fn stays(app: &AppName, asked: &Asked, keys: Option<&Spans>) -> bool {
    let holds = |key: Vec<u8>| keys.is_none_or(|keys| keys.contains(&key));
    let mut sent = asked.outcalls().iter();
    sent.all(|outcall| holds(Call::handling(&Sent::new(app.clone(), outcall.clone())).home()))
}

/// Appends `count u32`.
fn put_count(out: &mut Vec<u8>, count: usize) -> Result<()> {
    let count = u32::try_from(count).map_err(|_| Error::BatchTooLarge)?;
    out.extend_from_slice(&count.to_le_bytes());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Leaving, stays};
    use crate::across::Deadline;
    use crate::command::outcall::{Outcall, Recipient, Sent};
    use crate::command::script::asked::{Asked, Published, Said};
    use crate::span::{End, Span, Spans};

    #[test]
    fn a_part_that_leaves_nothing_says_so_in_a_byte() {
        let encoded = |left: &Leaving| {
            let mut bytes = Vec::new();
            left.encode(&mut bytes).unwrap();
            bytes
        };
        assert_eq!(encoded(&Leaving::default()), [0]);
        let left = Leaving {
            published: vec![Published::new("news", Said::Text("hi".into()))],
            ..Leaving::default()
        };
        assert_eq!(encoded(&left).first(), Some(&1));
    }

    #[test]
    fn an_outcall_stays_where_its_handler_first_key_is() {
        let shop = "shop".parse().unwrap();
        let timer = Outcall::to(Recipient::Later(Deadline::ZERO), b"rang");
        let timer = timer.with_prefixes(vec![b"m".to_vec()]);
        let left = Leaving {
            sent: vec![Sent::new("shop".parse().unwrap(), timer.clone())],
            ..Leaving::default()
        };
        assert_eq!(left.outcalls().collect::<Vec<_>>(), [&timer]);

        let mut asked = Asked::nothing();
        asked.call_out(timer);
        let from = |start: &str| Spans::from(Span::new(start, End::Unbounded).unwrap());
        assert!(stays(&shop, &asked, None), "no shards");
        assert!(stays(&shop, &asked, Some(&from("app/shop/m"))));
        assert!(!stays(&shop, &asked, Some(&from("app/shop/n"))));
    }
}
