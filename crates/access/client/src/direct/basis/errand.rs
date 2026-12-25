//! One run of a query at another node, which whoever sent it can settle.

use oleaph_codec::{DecodeError, Reader};
use oleaph_graph::Vgp;
use oleaph_shard::NamespaceId;
use oleaph_storage::group::Slot;
use oleaph_storage::{Deadline, Decided, Lock, Primary, Settling, TxnId};

use super::drawn::Carrying;
use super::tries::Tries;
use crate::across::LOCK_TTL;
use crate::across::resolve::end;
use crate::across::telling::caught_up;
use crate::direct::placing::draw;
use crate::remote::{Call, Reply};
use crate::shards::Shards;

/// How often its sender asks what became of an errand: once more after the
/// shards turned out to have moved.
const ASKS: usize = 2;

/// One run of a query that changes a crash fault tolerant namespace, on the
/// node of a leader, near what it reads.
///
/// Its sender names the one transaction it may commit, where that is decided
/// and by when. So the sender can still settle it once the node's answer is
/// lost: by asking there for its abort, as whoever runs into its locks
/// would. Whichever comes first there, that or the commit, stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Errand {
    id: TxnId,
    namespace: NamespaceId,
    /// The partition it is decided beside, and where its new vertices go
    /// that have no neighbors.
    home: Slot,
    deadline: Deadline,
    settling: Settling,
    carrying: Carrying,
}

/// What a sender heard of its errand.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "a node says something, runs nothing, or is not heard"
)]
pub enum Returned {
    /// This, of its run.
    Ran(Vec<u8>),
    /// It did not run, and never will.
    Declined,
    /// Nothing: [`Errand::settle`] tells what became of it.
    Nothing,
}

/// How an errand ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "its changes were made, or not")]
pub enum Fate {
    /// Its changes are made.
    Made,
    /// None of its changes is made, nor will be.
    Unmade,
}

impl Errand {
    /// The next of `tries` to run a query over `namespace`, near partition
    /// `home`; near any one, without.
    pub fn new(
        shards: &impl Shards,
        namespace: NamespaceId,
        home: Option<Vgp>,
        tries: &Tries,
    ) -> Self {
        let home = home.and_then(|vgp| Slot::new(vgp.get()));
        Self {
            id: shards.next_txn(),
            namespace,
            home: home.unwrap_or_else(|| draw(shards)),
            deadline: shards.now().after(LOCK_TTL),
            settling: tries.settling(),
            carrying: tries.carrying(),
        }
    }

    /// The namespace it is for.
    #[must_use]
    pub const fn namespace(&self) -> NamespaceId {
        self.namespace
    }

    /// Where vertices without neighbors go.
    pub(super) const fn home(&self) -> Slot {
        self.home
    }

    /// Where the others go.
    pub(super) const fn settling(&self) -> Settling {
        self.settling
    }

    /// What the edges that it adds carry.
    pub(super) const fn carrying(&self) -> Carrying {
        self.carrying
    }

    /// What its transaction goes by.
    pub(super) fn lock(&self) -> Lock {
        let primary = Primary::new(self.namespace, self.home.start());
        Lock::new(self.id, primary, self.deadline)
    }

    /// Sends it, as `asked` puts it and its query, to the leader of the
    /// shard it is near, once every shard is told of what this client
    /// changed there: nobody knows yet what the query touches.
    pub async fn send(&self, shards: &impl Shards, asked: Vec<u8>) -> Returned {
        caught_up(shards, |_, _| true).await;
        let Some(shard) = shards.locate(self.namespace, &self.home.start()) else {
            return Returned::Declined;
        };
        match shards.call(shard, Call::Run(asked)).await {
            Some(Reply::Ran(report)) => Returned::Ran(report),
            Some(Reply::Discarded(_)) | None => Returned::Nothing,
            // Any other answer is of a node that ran nothing.
            Some(_) => Returned::Declined,
        }
    }

    /// Ends it, unless it came to its end already: how it did, or `None`
    /// when that cannot be learned now.
    pub async fn settle(&self, shards: &impl Shards) -> Option<Fate> {
        for _ in 0..ASKS {
            match end(shards, &self.lock()).await {
                Some(Decided::Committed(_)) => return Some(Fate::Made),
                Some(Decided::Aborted) => return Some(Fate::Unmade),
                Some(_) | None => {}
            }
        }
        None
    }

    /// Appends it to `out`.
    pub fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.id.get().to_le_bytes());
        out.extend_from_slice(&self.namespace.get().to_le_bytes());
        out.extend_from_slice(&self.home.get().to_le_bytes());
        out.extend_from_slice(&self.deadline.nanos().to_le_bytes());
        out.push(match self.settling {
            Settling::Beside => BESIDE,
            Settling::Around => AROUND,
        });
        out.push(match self.carrying {
            Carrying::Properties => PROPERTIES,
            Carrying::Number => NUMBER,
        });
    }

    /// Reads what [`Errand::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it is not one.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            id: TxnId::new(reader.read()?),
            namespace: NamespaceId::new(reader.read()?),
            home: Slot::new(reader.read()?).ok_or(DecodeError::Invalid)?,
            deadline: Deadline::from_nanos(reader.read()?),
            settling: match reader.read::<u8>()? {
                BESIDE => Settling::Beside,
                AROUND => Settling::Around,
                other => return Err(DecodeError::Tag(other)),
            },
            carrying: match reader.read::<u8>()? {
                PROPERTIES => Carrying::Properties,
                NUMBER => Carrying::Number,
                other => return Err(DecodeError::Tag(other)),
            },
        })
    }
}

/// The tag of [`Settling::Beside`].
const BESIDE: u8 = 0;
/// The tag of [`Settling::Around`].
const AROUND: u8 = 1;
/// The tag of [`Carrying::Properties`].
const PROPERTIES: u8 = 0;
/// The tag of [`Carrying::Number`].
const NUMBER: u8 = 1;

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn errand() -> impl Strategy<Value = Errand> {
        let how = (
            prop_oneof![Just(Settling::Beside), Just(Settling::Around)],
            prop_oneof![Just(Carrying::Properties), Just(Carrying::Number)],
        );
        let home = any::<u16>().prop_filter_map("no partition", Slot::new);
        (any::<u128>(), any::<u32>(), home, any::<u64>(), how).prop_map(
            |(id, namespace, home, deadline, (settling, carrying))| Errand {
                carrying,
                id: TxnId::new(id),
                namespace: NamespaceId::new(namespace),
                home,
                deadline: Deadline::from_nanos(deadline),
                settling,
            },
        )
    }

    proptest! {
        #[test]
        fn an_errand_reads_back_as_it_was_written(errand in errand(), cut in any::<prop::sample::Index>()) {
            let mut bytes = Vec::new();
            errand.encode(&mut bytes);
            let mut reader = Reader::new(&bytes);
            prop_assert_eq!(Errand::decode(&mut reader), Ok(errand));
            let part = bytes.get(..cut.index(bytes.len())).unwrap_or_default();
            prop_assert!(Errand::decode(&mut Reader::new(part)).is_err());
        }
    }

    #[test]
    fn an_errand_of_no_known_settling_does_not_read() {
        let namespace = NamespaceId::DEFAULT;
        let errand = Errand {
            id: TxnId::new(7),
            namespace,
            home: Slot::FIRST,
            deadline: Deadline::from_millis(9),
            settling: Settling::Around,
            carrying: Carrying::Number,
        };
        let mut bytes = Vec::new();
        errand.encode(&mut bytes);
        for back in 1..=2 {
            let mut other = bytes.clone();
            if let Some(tag) = other.iter_mut().nth_back(back - 1) {
                *tag = 9;
            }
            let read = Errand::decode(&mut Reader::new(&other));
            assert_eq!(read, Err(DecodeError::Tag(9)), "no such way");
        }
    }
}
