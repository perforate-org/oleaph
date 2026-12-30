//! The messages a shard took: what answers a second delivery of one.
//!
//! See [`message`](crate::command::outcall::message) for how a message
//! is delivered exactly once.

use std::io;
use std::time::Duration;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_cow::{Id, Lasting, Lasts};

use crate::across::Deadline;
use crate::command::outcall::message::{Delivery, MessageId, Took};
use crate::outcome::{Abort, Interpreted};
use crate::span::Span;
use crate::version::Version;

/// The messages a shard took, each until [`MEMORY`] after its delivery's
/// moment, with what the call that took it replied: what answers a second
/// delivery of one, and tells one that came too late from one taken
/// before.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Received {
    /// A shard may remember an hour of messages, and forgets with each it
    /// takes: a copy of the shard shares them.
    taken: Lasting<MessageId, Taken>,
}

impl Id for MessageId {
    fn key(&self) -> impl AsRef<[u8]> {
        self.bytes()
    }

    fn of(key: &[u8]) -> Option<Self> {
        Some(Self::new(key.try_into().ok()?))
    }
}

/// A message a shard took: until when, the first key of the call that
/// took it, the version it applied at, and what it replied.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Taken {
    until: Deadline,
    home: Vec<u8>,
    at: Version,
    reply: Interpreted,
}

impl Lasts for Taken {
    fn until(&self) -> u64 {
        self.until.nanos()
    }
}

/// How long after a message's moment its receiving shard remembers taking
/// it: a delivery that comes later is answered as forgotten, since the
/// shard cannot tell whether it took the message.
const MEMORY: Duration = Duration::from_secs(3_600);

/// The moment after which a shard no longer remembers whether it took a
/// message that may be taken until `until`.
fn remembered(until: Deadline) -> Deadline {
    until.after(MEMORY)
}

/// Whether a call that makes `delivery` may run at `now`, where what took a
/// message is remembered for `memory` past its moment: `None` when it may, or
/// what is `recalled` of the call that took it before.
///
/// # Errors
///
/// As [`Received::admit`] says.
pub(super) fn admitted<T>(
    delivery: Delivery,
    (now, memory): (Deadline, Duration),
    recalled: Option<T>,
) -> Result<Option<T>, Abort> {
    let until = delivery.until();
    if until.after(memory).has_passed(now) {
        return Err(Abort::Unrecalled);
    }
    if recalled.is_none() && until.has_passed(now) {
        return Err(Abort::Expired);
    }
    Ok(recalled)
}

impl Received {
    /// Whether a call that took one, as it remembers at `now`, has its
    /// first key in `span`.
    pub(crate) fn is_from(&self, span: &Span, now: Deadline) -> bool {
        let mut kept = self.taken.iter();
        kept.any(|(_, taken)| {
            !remembered(taken.until).has_passed(now) && span.contains(&taken.home)
        })
    }

    /// Whether to run the call that makes `delivery` at `now`: `None`
    /// when it is to run, or the version and reply of the call that
    /// took the message before.
    ///
    /// # Errors
    ///
    /// [`Abort::Expired`] when the moment of `delivery` passed by `now`
    /// and the shard did not take the message before, and
    /// [`Abort::Unrecalled`] when its memory passed too, so that the shard
    /// cannot tell.
    pub(crate) fn admit(
        &self,
        delivery: Delivery,
        now: Deadline,
    ) -> Result<Option<(Version, Interpreted)>, Abort> {
        admitted(delivery, (now, MEMORY), self.recall(delivery))
    }

    /// The version and reply of the call that took the message of
    /// `delivery`, if one did and the shard remembers it.
    pub(crate) fn recall(&self, delivery: Delivery) -> Option<(Version, Interpreted)> {
        let taken = self.taken.get(&delivery.id())?;
        Some((taken.at, taken.reply.clone()))
    }

    /// Notes that a call applied at `at` on the shard's clock `now` took a
    /// message, as `took` says, and forgets each message whose memory passed
    /// by then.
    pub(crate) fn took(&mut self, took: Took, (at, now): (Version, Deadline)) {
        let passed = |until| remembered(Deadline::from_nanos(until)).has_passed(now);
        self.taken.forget(passed, drop);
        let delivery = took.delivery();
        let (home, reply) = took.into_parts();
        self.taken.insert(
            &delivery.id(),
            Taken {
                until: delivery.until(),
                home,
                at,
                reply,
            },
        );
    }

    /// The messages a half of a split from `at` on took, which this half
    /// then no longer holds: those whose calls' first keys lie there.
    pub(crate) fn split_off(&mut self, at: &[u8]) -> Self {
        let taken = self.taken.part(|taken| taken.home.as_slice() >= at);
        Self { taken }
    }

    /// Remembers what `other`, of another shard, does too.
    pub(crate) fn join(&mut self, other: &Self) {
        let theirs = other.taken.iter();
        self.taken
            .extend(theirs.map(|(id, taken)| (id, taken.clone())));
    }

    /// Appends `count u32 | (id [20] | until u64 | home | at u64 |
    /// reply)*` in id order, each home length prefixed and each reply as
    /// [`Interpreted`] encodes it.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        let count = u32::try_from(self.taken.len()).map_err(io::Error::other)?;
        out.extend_from_slice(&count.to_le_bytes());
        for (id, taken) in self.taken.iter() {
            out.extend_from_slice(id.bytes());
            taken.until.encode(out);
            put_bytes(out, &taken.home)?;
            out.extend_from_slice(&taken.at.get().to_le_bytes());
            taken.reply.encode(out)?;
        }
        Ok(())
    }

    /// Reads what [`Received::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Invalid`] when the ids are out of order.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut taken = Lasting::default();
        let mut last: Option<MessageId> = None;
        for _ in 0..reader.read::<u32>()? {
            let id = MessageId::new(reader.read()?);
            if last.replace(id).is_some_and(|before| before >= id) {
                return Err(DecodeError::Invalid);
            }
            let one = Taken {
                until: Deadline::decode(reader)?,
                home: reader.bytes()?.to_vec(),
                at: Version::new(reader.read()?),
                reply: Interpreted::decode(reader)?,
            };
            taken.insert(&id, one);
        }
        Ok(Self { taken })
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader};

    use super::Received;
    use crate::across::Deadline;
    use crate::command::outcall::message::{Delivery, MessageId, Took};
    use crate::outcome::{Abort, Interpreted};
    use crate::version::Version;

    #[test]
    fn messages_taken_split_by_their_calls_and_round_trip() {
        let mut received = Received::default();
        let delivery = |id: u8| Delivery::new(MessageId::new([id; 20]), Deadline::from_millis(9));
        received.took(
            Took::new(
                delivery(2),
                b"z".to_vec(),
                Interpreted::Failed(b"no".to_vec()),
            ),
            (Version::new(4), Deadline::ZERO),
        );
        received.took(
            Took::new(
                delivery(1),
                b"a".to_vec(),
                Interpreted::Replied(b"ok".to_vec()),
            ),
            (Version::new(3), Deadline::ZERO),
        );
        let mut out = Vec::new();
        received.encode(&mut out).unwrap();
        assert_eq!(
            Received::decode(&mut Reader::new(&out)),
            Ok(received.clone())
        );
        let mut one = Received::default();
        one.took(
            Took::new(
                delivery(1),
                b"a".to_vec(),
                Interpreted::Replied(b"ok".to_vec()),
            ),
            (Version::new(3), Deadline::ZERO),
        );
        let mut single = Vec::new();
        one.encode(&mut single).unwrap();
        let entry = &single[4..];
        let twice = [&2_u32.to_le_bytes(), entry, entry].concat();
        assert_eq!(
            Received::decode(&mut Reader::new(&twice)),
            Err(DecodeError::Invalid),
            "an id twice"
        );
        let mut low = received.clone();
        // A message whose call begins at the split goes with the keys from it.
        let high = low.split_off(b"z");
        let mut joined = low.clone();
        joined.join(&high);
        assert_eq!(joined, received, "and come back");
        let replied = Some((Version::new(3), Interpreted::Replied(b"ok".to_vec())));
        assert_eq!(low.admit(delivery(1), Deadline::ZERO), Ok(replied));
        assert_eq!(low.admit(delivery(2), Deadline::ZERO), Ok(None));
        assert_eq!(
            high.admit(delivery(2), Deadline::from_millis(9)),
            Ok(Some((Version::new(4), Interpreted::Failed(b"no".to_vec()))))
        );
        let taken = Ok(Some((Version::new(4), Interpreted::Failed(b"no".to_vec()))));
        assert_eq!(
            high.admit(delivery(2), Deadline::from_millis(10)),
            taken,
            "remembered after its moment"
        );
        assert_eq!(
            high.admit(delivery(3), Deadline::from_millis(10)),
            Err(Abort::Expired)
        );
        // An hour past its moment, written out so that the hour is checked.
        let last = Deadline::from_millis(9 + 3_600_000);
        assert_eq!(
            high.admit(delivery(2), last),
            taken,
            "until its memory passes"
        );
        assert_eq!(high.admit(delivery(3), last), Err(Abort::Expired));
        let past = Deadline::from_millis(10 + 3_600_000);
        assert_eq!(high.admit(delivery(3), past), Err(Abort::Unrecalled));
        assert_eq!(
            high.admit(delivery(2), past),
            Err(Abort::Unrecalled),
            "then forgotten"
        );
        // Taking another drops what is remembered no more, and nothing sooner.
        let mut later = high;
        let another = |id: u8, until: u64| {
            let longer = Delivery::new(MessageId::new([id; 20]), Deadline::from_millis(until));
            Took::new(longer, b"z".to_vec(), Interpreted::Replied(Vec::new()))
        };
        later.took(another(4, 9_000_000), (Version::new(5), last));
        assert!(later.recall(delivery(2)).is_some());
        later.took(another(5, 9_000_000), (Version::new(6), past));
        assert_eq!(later.recall(delivery(2)), None);
    }

    #[test]
    fn a_message_taken_again_is_remembered_by_its_later_moment() {
        let took = |id: u8, until: u64| {
            let delivery = Delivery::new(MessageId::new([id; 20]), Deadline::from_millis(until));
            Took::new(delivery, b"a".to_vec(), Interpreted::Replied(Vec::new()))
        };
        let of = |id: u8| Delivery::new(MessageId::new([id; 20]), Deadline::ZERO);
        let mut received = Received::default();
        received.took(took(1, 9), (Version::new(1), Deadline::ZERO));
        received.took(took(2, 5), (Version::new(2), Deadline::ZERO));
        received.took(took(1, 20), (Version::new(3), Deadline::ZERO));
        // Past the first moment of 1 and the only one of 2.
        let past = Deadline::from_millis(10 + 3_600_000);
        received.took(took(3, 9_000_000), (Version::new(4), past));
        assert!(received.recall(of(1)).is_some());
        assert_eq!(received.recall(of(2)), None);
        let last = Deadline::from_millis(21 + 3_600_000);
        received.took(took(4, 9_000_000), (Version::new(5), last));
        assert_eq!(received.recall(of(1)), None);
        assert_eq!(received.taken.len(), 2);
    }
}
