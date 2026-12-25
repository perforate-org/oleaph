//! The messages a shard took: what answers a second delivery of one.
//!
//! See [`message`](crate::command::outcall::message) for how a message
//! is delivered exactly once.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::time::Duration;

use oleaph_codec::{DecodeError, Reader, put_bytes};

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
    taken: BTreeMap<MessageId, Taken>,
    /// The messages of `taken` by their moments, for those whose memory
    /// passed to be found without looking at the others: a shard may
    /// remember an hour of messages, and forgets with each it takes.
    moments: BTreeSet<(Deadline, MessageId)>,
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

/// How long after a message's moment its receiving shard remembers taking
/// it: a delivery that comes later is answered as forgotten, since the
/// shard cannot tell whether it took the message.
const MEMORY: Duration = Duration::from_secs(60 * 60);

/// The moment after which a shard no longer remembers whether it took a
/// message that may be taken until `until`.
fn remembered(until: Deadline) -> Deadline {
    until.after(MEMORY)
}

impl Received {
    /// None taken.
    pub(crate) const EMPTY: Self = Self {
        taken: BTreeMap::new(),
        moments: BTreeSet::new(),
    };

    /// Whether a call that took one, as it remembers at `now`, has its
    /// first key in `span`.
    pub(crate) fn is_from(&self, span: &Span, now: Deadline) -> bool {
        let mut kept = self.taken.values();
        kept.any(|taken| !remembered(taken.until).has_passed(now) && span.contains(&taken.home))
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
        if remembered(delivery.until()).has_passed(now) {
            return Err(Abort::Unrecalled);
        }
        if let Some(recalled) = self.recall(delivery) {
            return Ok(Some(recalled));
        }
        if delivery.until().has_passed(now) {
            return Err(Abort::Expired);
        }
        Ok(None)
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
        while let Some((until, id)) = self.moments.first().copied()
            && remembered(until).has_passed(now)
        {
            let _passed = self.moments.pop_first();
            let _forgotten = self.taken.remove(&id);
        }
        let delivery = took.delivery();
        let (home, reply) = took.into_parts();
        self.keep(
            delivery.id(),
            Taken {
                until: delivery.until(),
                home,
                at,
                reply,
            },
        );
    }

    /// Remembers `taken` of the message `id`, in place of what it did.
    fn keep(&mut self, id: MessageId, taken: Taken) {
        let until = taken.until;
        if let Some(before) = self.taken.insert(id, taken) {
            let _gone = self.moments.remove(&(before.until, id));
        }
        let _new = self.moments.insert((until, id));
    }

    /// The messages a half of a split from `at` on took, which this half
    /// then no longer holds: those whose calls' first keys lie there.
    pub(crate) fn split_off(&mut self, at: &[u8]) -> Self {
        let (kept, moved): (Vec<_>, Vec<_>) = std::mem::take(self)
            .taken
            .into_iter()
            .partition(|(_, taken)| taken.home.as_slice() < at);
        *self = kept.into_iter().collect();
        moved.into_iter().collect()
    }

    /// Remembers what `other`, of another shard, does too.
    pub(crate) fn join(&mut self, other: Self) {
        self.extend(other.taken);
    }

    /// Appends `count u32 | (id [20] | until u64 | home | at u64 |
    /// reply)*` in id order, each home length prefixed and each reply as
    /// [`Interpreted`] encodes it.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        let count = u32::try_from(self.taken.len()).map_err(io::Error::other)?;
        out.extend_from_slice(&count.to_le_bytes());
        for (id, taken) in &self.taken {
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
        let mut received = BTreeMap::new();
        for _ in 0..reader.read::<u32>()? {
            let id = MessageId::new(reader.read()?);
            if received
                .last_key_value()
                .is_some_and(|(before, _)| *before >= id)
            {
                return Err(DecodeError::Invalid);
            }
            let taken = Taken {
                until: Deadline::decode(reader)?,
                home: reader.bytes()?.to_vec(),
                at: Version::new(reader.read()?),
                reply: Interpreted::decode(reader)?,
            };
            let _new = received.insert(id, taken);
        }
        Ok(received.into_iter().collect())
    }
}

impl Extend<(MessageId, Taken)> for Received {
    fn extend<T: IntoIterator<Item = (MessageId, Taken)>>(&mut self, iter: T) {
        for (id, taken) in iter {
            self.keep(id, taken);
        }
    }
}

impl FromIterator<(MessageId, Taken)> for Received {
    fn from_iter<T: IntoIterator<Item = (MessageId, Taken)>>(iter: T) -> Self {
        let mut received = Self::EMPTY;
        received.extend(iter);
        received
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
        let mut received = Received::EMPTY;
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
        let mut one = Received::EMPTY;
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
        joined.join(high.clone());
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
        let mut received = Received::EMPTY;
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
        assert_eq!(received.taken.len(), received.moments.len());
    }
}
