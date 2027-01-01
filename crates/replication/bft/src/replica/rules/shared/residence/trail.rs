//! The trail of a space that leaves its shard: what changed there since
//! it was asked to, which the shard keeps past the space's keys, each
//! change under its number.
//!
//! A space may be written to while it is copied, so its keys are read at
//! one version after another, and what one of them held may have changed by
//! then. Whoever applies the trail from its start to such a copy, in order,
//! has what the shard holds: each key changed since is in it, and the last
//! change of each is what the key holds. At the height's end the shard adds
//! the keys the height wrote, each once, with what they hold by then.
//!
//! The last of a trail is the space's tenancy, and once that is there
//! nobody writes to the space on the shard any more.

use std::collections::BTreeSet;
use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_storage::{FieldedState, Lifetime, Stored as Value, WriteBatch};

use super::super::{Disallowed, Move, Tenancy, Tenant};
use crate::rejection::{Faulty as _, Undone};

const REMOVED: u8 = 1;
const WRITTEN: u8 = 2;
const LEFT: u8 = 3;

/// How many changes a shard may still have ahead of whoever copies a
/// space when it lets it go: fewer than one more chunk brings.
const NEAR: u64 = 1024;

/// A space that leaves its shard, which its writers write to until the
/// shard it goes to has all but the last of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Leaving {
    to: Move,
    /// How many changes its trail holds, and the bytes of those.
    changes: u64,
    bytes: u64,
}

impl Leaving {
    /// One that begins to leave by the move `to`.
    pub(in super::super) const fn new(to: Move) -> Self {
        Self {
            to,
            changes: 0,
            bytes: 0,
        }
    }

    /// The move that takes it away.
    #[must_use]
    pub const fn to(&self) -> Move {
        self.to
    }

    /// The same, which leaves for the shard of `to`.
    pub(in super::super) const fn on_to(self, to: Move) -> Self {
        Self { to, ..self }
    }

    /// Whether whoever read `read` changes of its trail has nearly all.
    pub(super) const fn is_near(&self, read: u64) -> bool {
        self.changes.saturating_sub(read) <= NEAR
    }

    /// Whether its trail holds more than `most` bytes.
    pub(super) const fn is_past(&self, most: u64) -> bool {
        self.bytes > most
    }

    /// `batch`, which also adds what `kv` holds of `keys`, those of `tenant`
    /// that a height wrote, to its trail; and the space as it leaves then.
    pub(super) fn wrote(
        mut self,
        (kv, tenant): (&FieldedState, Tenant),
        keys: BTreeSet<Vec<u8>>,
        mut batch: WriteBatch,
    ) -> Result<(Self, WriteBatch), Undone<Disallowed>> {
        for key in keys {
            let Some((_, own)) = Tenant::split(&key) else {
                continue;
            };
            let held = kv.latest().stored(&key).faulty()?;
            let own = own.to_vec();
            let change = match held {
                Some((value, lifetime)) => Change::Written(own, value, lifetime),
                None => Change::Removed(own),
            };
            batch = self.then(tenant, &change, batch)?;
        }
        Ok((self, batch))
    }

    /// `batch`, which also ends the trail of `tenant`, whose tenancy is
    /// this by then.
    pub(super) fn end(
        mut self,
        (tenant, tenancy): (Tenant, &Tenancy),
        batch: WriteBatch,
    ) -> Result<WriteBatch, Undone<Disallowed>> {
        self.then(tenant, &Change::Left(tenancy.clone()), batch)
    }

    /// `batch`, which also adds `change` to the trail of `tenant`.
    fn then(
        &mut self,
        tenant: Tenant,
        change: &Change,
        batch: WriteBatch,
    ) -> Result<WriteBatch, Undone<Disallowed>> {
        let mut bytes = Vec::new();
        change
            .encode(&mut bytes)
            .map_err(|error| Disallowed::new(format_args!("no trail of {tenant}: {error}")))?;
        let key = tenant.trail(self.changes);
        self.changes = self.changes.saturating_add(1);
        let length = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        self.bytes = self.bytes.saturating_add(length);
        Ok(batch.put(key, bytes))
    }

    /// Writes the move, how many changes the trail holds and their bytes,
    /// `u64` each.
    pub(super) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.to.encode(out)?;
        out.write_all(&self.changes.to_le_bytes())?;
        out.write_all(&self.bytes.to_le_bytes())
    }

    /// Reads what [`Leaving::encode`] wrote off the front of `reader`.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            to: Move::decode(reader)?,
            changes: reader.read()?,
            bytes: reader.read()?,
        })
    }
}

/// A change of a space's own key, as a trail holds it, or its end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Change {
    /// The key is gone.
    Removed(Vec<u8>),
    /// The key holds this value, which lives for so long.
    Written(Vec<u8>, Vec<u8>, Lifetime),
    /// Nobody writes to the space after, of which this is the tenancy.
    Left(Tenancy),
}

impl Change {
    /// Writes a tag, then: 1 removed, the key; 2 written, the key with its
    /// length, and the value as a state stores it; 3 left, the tenancy.
    fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        match self {
            Self::Removed(key) => {
                out.write_all(&[REMOVED])?;
                out.write_all(key)
            }
            Self::Written(key, value, lifetime) => {
                out.write_all(&[WRITTEN])?;
                put_bytes(out, key)?;
                out.write_all(&Value::new(value, *lifetime).encode())
            }
            Self::Left(tenancy) => {
                out.write_all(&[LEFT])?;
                tenancy.encode(out)
            }
        }
    }

    /// Reads what [`Change::encode`] wrote.
    pub(super) fn from_bytes(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        match reader.read::<u8>()? {
            REMOVED => Ok(Self::Removed(reader.rest().to_vec())),
            WRITTEN => {
                let key = reader.bytes()?.to_vec();
                let held = Value::read(reader.rest()).ok_or(DecodeError::Invalid)?;
                Ok(Self::Written(key, held.value().to_vec(), held.lifetime()))
            }
            LEFT => {
                let tenancy = Tenancy::decode(&mut reader)?;
                reader.finish()?;
                Ok(Self::Left(tenancy))
            }
            tag => Err(DecodeError::Tag(tag)),
        }
    }
}

#[cfg(test)]
mod tests {
    use oleaph_shard::ShardId;
    use oleaph_storage::WriteBatch;

    use super::{Leaving, Move, Tenancy, Tenant};

    #[test]
    fn a_trail_may_be_as_long_as_the_most_and_no_longer() {
        let mut leaving = Leaving::new(Move::new(1, ShardId::new(2)));
        assert!(!leaving.is_past(0), "nothing changed");
        let change = super::Change::Left(Tenancy::new([]));
        let batch = leaving.then(Tenant::new(7), &change, WriteBatch::new());
        assert_eq!(batch.unwrap().ops().len(), 1);
        let bytes = leaving.bytes;
        assert!(!leaving.is_past(bytes));
        assert!(leaving.is_past(bytes - 1));
    }
}
