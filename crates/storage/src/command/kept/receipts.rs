//! That calls of the apps of an area took messages, which keys of the area
//! say.
//!
//! What a shard's own apps took, the shard remembers ([`Received`]). For an
//! area it holds nothing but keys: so each message taken has one there, with
//! what the call replied, which goes where the area goes and is gone a while
//! after the message may no longer be delivered. So a request that is
//! delivered to the shard an area moved to is not run there again.
//!
//! [`Received`]: super::received::Received

use std::time::Duration;

use oleaph_codec::Reader;

use super::received::admitted;
use crate::across::Deadline;
use crate::command::outcall::message::Delivery;
use crate::command::script::prefix::Prefix;
use crate::command::txn::WriteBatch;
use crate::group;
use crate::lifetime::Lifetime;
use crate::outcome::{Abort, Interpreted};

/// How long after a message's moment an area remembers taking it. The keys of
/// an area are what it may store, so it is far shorter than a shard's own
/// memory, and still longer than the clocks of two shards are apart: one that
/// the area moved to must not take what the last forgot.
const MEMORY: Duration = Duration::from_secs(120);

/// The messages that the apps of an area took.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Receipts<'a>(&'a Prefix);

impl<'a> Receipts<'a> {
    /// Those of `area`.
    pub(super) const fn of(area: &'a Prefix) -> Self {
        Self(area)
    }

    /// The key that says that the message of `delivery` was taken.
    pub(crate) fn key(self, delivery: Delivery) -> Vec<u8> {
        self.0
            .key(&[group::TAKEN, delivery.id().bytes().as_slice()].concat())
    }

    /// Whether to run a call that makes `delivery` at `now`, when its key holds
    /// `held`: `None` when it is to run, or the reply of the call that took the
    /// message before.
    ///
    /// # Errors
    ///
    /// As [`Received::admit`](super::received::Received::admit) says.
    pub(crate) fn admit(
        delivery: Delivery,
        now: Deadline,
        held: Option<&[u8]>,
    ) -> Result<Option<Interpreted>, Abort> {
        let read = |reply| Interpreted::decode(&mut Reader::new(reply));
        let taken = held.map(read).transpose();
        let taken = taken.map_err(|_garbled| Abort::Unrecalled)?;
        admitted(delivery, (now, MEMORY), taken)
    }

    /// `writes`, and that the call that makes them took the message of
    /// `delivery` and replied `reply`.
    ///
    /// # Errors
    ///
    /// [`Abort::Full`] when the reply is too long to write down.
    pub(crate) fn note(
        self,
        writes: WriteBatch,
        (delivery, reply): (Delivery, &Interpreted),
    ) -> Result<WriteBatch, Abort> {
        let mut taken = Vec::new();
        reply.encode(&mut taken).map_err(|_| Abort::Full)?;
        let until = Lifetime::Until(delivery.until().after(MEMORY));
        Ok(writes.put_for(self.key(delivery), taken, until))
    }
}

#[cfg(test)]
mod tests {
    use super::Receipts;
    use crate::across::Deadline;
    use crate::command::outcall::message::{Delivery, MessageId};
    use crate::command::script::prefix::Prefix;
    use crate::command::txn::{KvOp, WriteBatch};
    use crate::lifetime::Lifetime;
    use crate::outcome::{Abort, Interpreted};

    #[test]
    fn a_message_is_taken_once_until_no_one_takes_it() {
        let area = Prefix::new(b"shop/");
        let receipts = Receipts::of(&area);
        let until = Deadline::from_millis(1_000);
        let delivery = Delivery::new(MessageId::new([7; 20]), until);
        let reply = Interpreted::Failed(b"no".to_vec());
        let batch = WriteBatch::new().put("shop/a", "1");
        let noted = receipts.note(batch, (delivery, &reply)).unwrap();
        let [
            _own,
            KvOp::Put {
                key,
                value,
                lifetime,
            },
        ] = noted.ops()
        else {
            panic!("{noted:?}");
        };
        assert_eq!(*key, receipts.key(delivery));
        assert_eq!(*key, [b"shop/app.took/".as_slice(), &[7; 20]].concat());
        // Two minutes, written out so that they are checked.
        let forgotten = Deadline::from_millis(121_000);
        assert_eq!(*lifetime, Lifetime::Until(forgotten));

        let at = |now, held| Receipts::admit(delivery, now, held);
        let late = Deadline::from_millis(1_001);
        let taken = Some(value.as_slice());
        assert_eq!(at(until, None), Ok(None), "it runs");
        assert_eq!(at(until, taken), Ok(Some(reply.clone())), "it did");
        assert_eq!(at(late, None), Err(Abort::Expired), "it never will");
        assert_eq!(at(late, taken), Ok(Some(reply)));
        let past = Deadline::from_millis(121_001);
        assert_eq!(at(past, None), Err(Abort::Unrecalled), "who knows");
        assert_eq!(at(until, Some(b"\xff")), Err(Abort::Unrecalled), "garbled");
    }
}
