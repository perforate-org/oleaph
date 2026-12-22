//! Writes: changes to the key-value model, applied together.

use oleaph_codec::{DecodeError, Reader, put_bytes};

use crate::error::{Error, Result};
use crate::lifetime::Lifetime;
use crate::span::{Reach, Spans};

const OP_PUT: u8 = 1;
const OP_DELETE: u8 = 2;

/// One change to the key-value model.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum KvOp {
    /// Sets `key` to `value`, which lives for `lifetime`.
    Put {
        /// The key.
        key: Vec<u8>,
        /// The new value.
        value: Vec<u8>,
        /// How long it lives.
        lifetime: Lifetime,
    },
    /// Removes `key`, if it is there.
    Delete {
        /// The key.
        key: Vec<u8>,
    },
}

impl KvOp {
    /// The key it changes.
    #[must_use]
    pub fn key(&self) -> &[u8] {
        match self {
            Self::Put { key, .. } | Self::Delete { key } => key,
        }
    }
}

/// Changes that are applied together or not at all, in order.
///
/// ```
/// use oleaph_storage::WriteBatch;
///
/// let batch = WriteBatch::new().put("a", "1").delete("b");
/// assert_eq!(batch.ops().len(), 2);
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WriteBatch {
    ops: Vec<KvOp>,
}

impl WriteBatch {
    /// An empty batch.
    #[must_use]
    pub const fn new() -> Self {
        Self { ops: Vec::new() }
    }

    /// Adds a write of `value` to `key`, lasting until it is overwritten
    /// or removed.
    #[must_use]
    pub fn put(self, key: impl Into<Vec<u8>>, value: impl Into<Vec<u8>>) -> Self {
        self.put_for(key, value, Lifetime::Lasting)
    }

    /// Adds a write of `value` to `key`, living for `lifetime`.
    #[must_use]
    pub fn put_for(
        mut self,
        key: impl Into<Vec<u8>>,
        value: impl Into<Vec<u8>>,
        lifetime: Lifetime,
    ) -> Self {
        self.ops.push(KvOp::Put {
            key: key.into(),
            value: value.into(),
            lifetime,
        });
        self
    }

    /// Adds a removal of `key`.
    #[must_use]
    pub fn delete(mut self, key: impl Into<Vec<u8>>) -> Self {
        self.ops.push(KvOp::Delete { key: key.into() });
        self
    }

    /// The changes, in order.
    #[must_use]
    pub fn ops(&self) -> &[KvOp] {
        &self.ops
    }

    /// The keys it changes, from the first to the last.
    #[must_use]
    pub fn reach(&self) -> Option<Reach<'_>> {
        Reach::of(self.ops.iter().map(KvOp::key))
    }

    /// Whether it changes nothing.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    /// Whether every value it sets lasts until it is overwritten or
    /// removed: none expires.
    #[must_use]
    pub fn lasts(&self) -> bool {
        self.ops.iter().all(|op| match op {
            KvOp::Put { lifetime, .. } => *lifetime == Lifetime::Lasting,
            KvOp::Delete { .. } => true,
        })
    }

    /// Whether every key it changes is in `held`.
    #[must_use]
    pub fn fits(&self, held: &Spans) -> bool {
        self.ops.iter().all(|op| held.contains(op.key()))
    }

    /// Its changes of keys in `held`.
    pub(crate) fn within(&self, held: &Spans) -> Self {
        let ops = self.ops.iter().filter(|op| held.contains(op.key()));
        Self {
            ops: ops.cloned().collect(),
        }
    }

    /// Consumes the batch, yielding its changes in order.
    pub(crate) fn into_ops(self) -> impl Iterator<Item = KvOp> {
        self.ops.into_iter()
    }

    /// Appends `count u32 | (op u8 | key | rest)*`: put 1 with `lifetime
    /// | value`, the lifetime `0` for lasting or `1 | deadline u64`,
    /// delete 2 with nothing; keys and values length prefixed.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        let count = u32::try_from(self.ops.len()).map_err(|_| Error::BatchTooLarge)?;
        out.extend_from_slice(&count.to_le_bytes());
        for op in &self.ops {
            match op {
                KvOp::Put {
                    key,
                    value,
                    lifetime,
                } => {
                    out.push(OP_PUT);
                    put_bytes(out, key).map_err(Error::too_large)?;
                    lifetime.encode(out);
                    put_bytes(out, value).map_err(Error::too_large)?;
                }
                KvOp::Delete { key } => {
                    out.push(OP_DELETE);
                    put_bytes(out, key).map_err(Error::too_large)?;
                }
            }
        }
        Ok(())
    }

    /// Reads a batch written by [`WriteBatch::encode`].
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut ops = Vec::new();
        for _ in 0..reader.read::<u32>()? {
            let tag = reader.read::<u8>()?;
            let key = reader.bytes()?.to_vec();
            ops.push(match tag {
                OP_PUT => {
                    let lifetime = Lifetime::decode(reader)?;
                    KvOp::Put {
                        key,
                        value: reader.bytes()?.to_vec(),
                        lifetime,
                    }
                }
                OP_DELETE => KvOp::Delete { key },
                other => return Err(DecodeError::Tag(other)),
            });
        }
        Ok(Self { ops })
    }
}
