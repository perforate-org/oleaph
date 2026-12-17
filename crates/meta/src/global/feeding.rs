//! Feeds in the registry: leave for a crash fault tolerant namespace's
//! operator to import its keys into a span of a BFT shard.
//!
//! The shard cannot check the keys an import hands it, so it takes them
//! on the operator's word; the risk is the shard's, so a quorum of its
//! committee of today consents. The namespace's operator, whose keys are
//! kept apart from its nodes, names in the feed the caller that imports
//! for it, one of its nodes, and signs the feed with both of its keys;
//! that caller then signs each import. A later feed of the same caller
//! from the same namespace into the same shard takes the place of the
//! one before, and a withdrawn one, which needs the committee alone,
//! takes it away.

use std::io::{self, Write};

use oleaph_bft::{Domain, Feed, Grant, Signatures, Vouchers};
use oleaph_codec::{DecodeError, Reader};

use super::whole;
use oleaph_crypto::{DualKey, DualSignature, Principal};
use oleaph_shard::{NamespaceId, ShardId};
use oleaph_storage::{Span, WriteBatch};

/// What a signature on a feeding is over, after the domain.
const FEEDING: &[u8] = b"oleaph-registry feed";

/// Leave for a BFT shard to take imports a [`Feed`] lets in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Feeding {
    shard: ShardId,
    feed: Feed,
}

impl Feeding {
    /// Leave for `shard` to take the imports `feed` lets in.
    #[must_use]
    pub const fn new(shard: ShardId, feed: Feed) -> Self {
        Self { shard, feed }
    }

    /// The shard.
    #[must_use]
    pub const fn shard(&self) -> ShardId {
        self.shard
    }

    /// The feed.
    #[must_use]
    pub const fn feed(&self) -> &Feed {
        &self.feed
    }

    /// What the shard's committee signs to consent to it, in its domain.
    #[must_use]
    pub fn statement(&self, domain: Domain) -> Vec<u8> {
        let mut bytes = [domain.as_bytes().as_slice(), FEEDING].concat();
        // Writing to a vector does not fail, and a principal and a span's
        // start are shorter than a `u32` counts.
        let _written = self.encode(&mut bytes);
        bytes
    }

    /// Writes the shard, `u64`, then the feed.
    fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.shard.get().to_le_bytes())?;
        self.feed.encode(out)
    }

    /// Reads what [`Feeding::encode`] wrote.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let shard = ShardId::new(reader.read()?);
        Ok(Self::new(shard, Feed::decode(reader)?))
    }
}

/// A [`Feeding`] with the consent of those who bear its risk.
///
/// A quorum of the shard's committee of today signs it, and, for a feed
/// that grants a span, the namespace's operator, each on
/// [`Feeding::statement`] in the shard's domain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeedingCertificate {
    feeding: Feeding,
    by_committee: Signatures,
    by_operator: Option<DualSignature>,
}

/// The tag of a [`FeedingCertificate`] without the operator's signature.
const UNSIGNED: u8 = 0;
/// The tag of a [`FeedingCertificate`] with it.
const SIGNED: u8 = 1;

impl FeedingCertificate {
    /// `feeding`, with the signatures of the shard's committee and, if
    /// any, of the namespace's operator.
    #[must_use]
    pub const fn new(
        feeding: Feeding,
        by_committee: Signatures,
        by_operator: Option<DualSignature>,
    ) -> Self {
        Self {
            feeding,
            by_committee,
            by_operator,
        }
    }

    /// The feeding.
    #[must_use]
    pub const fn feeding(&self) -> &Feeding {
        &self.feeding
    }

    /// The shard the feeding is of.
    #[must_use]
    pub const fn shard(&self) -> ShardId {
        self.feeding.shard()
    }

    /// The feed it records.
    #[must_use]
    pub const fn feed(&self) -> &Feed {
        self.feeding.feed()
    }

    /// Whether a quorum of `committee`, the shard's of today, consents.
    pub(super) fn consented(&self, committee: &Vouchers) -> Result<(), oleaph_bft::Rejection> {
        self.by_committee.verify(
            committee.committee(),
            &self.feeding.statement(committee.domain()),
        )
    }

    /// Whether the operator whose key is `key` signed it, in `domain`,
    /// the shard's.
    pub(super) fn signed_by(&self, key: &DualKey, domain: Domain) -> bool {
        self.by_operator
            .as_ref()
            .is_some_and(|signature| key.verify(&self.feeding.statement(domain), signature))
    }

    pub(super) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.feeding.encode(out)?;
        self.by_committee.encode(out)?;
        match &self.by_operator {
            None => out.write_all(&[UNSIGNED]),
            Some(signature) => {
                out.write_all(&[SIGNED])?;
                signature.encode(out)
            }
        }
    }

    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let feeding = Feeding::decode(reader)?;
        let by_committee = Signatures::decode(reader)?;
        let by_operator = match reader.read::<u8>()? {
            UNSIGNED => None,
            SIGNED => Some(DualSignature::decode(reader)?),
            other => return Err(DecodeError::Tag(other)),
        };
        Ok(Self::new(feeding, by_committee, by_operator))
    }
}

/// `batch`, and the record of `feed` for `shard` under `prefix`: the span
/// it grants, in place of any before, or none, if it is withdrawn.
pub(super) fn recorded(
    batch: WriteBatch,
    prefix: &[u8],
    shard: ShardId,
    feed: &Feed,
) -> WriteBatch {
    let key = feed_key(prefix, shard, feed);
    match feed.grant() {
        Grant::Into(span) => {
            let mut bytes = Vec::new();
            // Writing to a vector does not fail, and a span's start is
            // shorter than a `u32` counts.
            let _written = span.encode(&mut bytes);
            batch.put(key, bytes)
        }
        Grant::Withdrawn | _ => batch.delete(key),
    }
}

/// Where the registry keeps a shard's feeds: under the shard, `u64`, the
/// namespace, `u32`, both big-endian, and the operator's bytes, so that a
/// shard's feeds sort together, by namespace and operator.
fn feed_key(prefix: &[u8], shard: ShardId, feed: &Feed) -> Vec<u8> {
    [
        prefix,
        &shard.get().to_be_bytes(),
        &feed.source().get().to_be_bytes(),
        feed.operator().as_bytes(),
    ]
    .concat()
}

/// The shard and feed that `key`, under `prefix`, and its value `bytes`,
/// the span, record; `None` when they do not read so.
pub(super) fn feed_of(prefix: &[u8], key: &[u8], bytes: &[u8]) -> Option<(ShardId, Feed)> {
    let rest = key.strip_prefix(prefix)?;
    let (shard, rest) = rest.split_first_chunk::<8>()?;
    let (source, operator) = rest.split_first_chunk::<4>()?;
    let span = whole(bytes, Span::decode).ok()?;
    let feed = Feed::new(
        Principal::from_bytes(operator)?,
        NamespaceId::new(u32::from_be_bytes(*source)),
        span,
    );
    Some((ShardId::new(u64::from_be_bytes(*shard)), feed))
}

#[cfg(test)]
mod tests {
    use oleaph_bft::Feed;
    use oleaph_crypto::{Algorithm, Principal, SigningKey};
    use oleaph_shard::{NamespaceId, ShardId};
    use oleaph_storage::{End, Span};

    use oleaph_storage::{KvOp, Lifetime, WriteBatch};

    use super::{feed_key, feed_of, recorded};

    #[test]
    fn a_feed_reads_back_from_where_the_registry_keeps_it() {
        let operator =
            Principal::of(&SigningKey::from_seed(Algorithm::Ed25519, [7; 32]).verifying_key());
        let span = Span::new("a", End::Before(b"m".to_vec())).unwrap();
        let feed = Feed::new(operator, NamespaceId::new(3), span.clone());
        let key = feed_key(b"feed/", ShardId::new(9), &feed);
        let mut bytes = Vec::new();
        span.encode(&mut bytes).unwrap();
        assert_eq!(
            feed_of(b"feed/", &key, &bytes),
            Some((ShardId::new(9), feed.clone())),
            "round trip"
        );
        assert_eq!(feed_of(b"other/", &key, &bytes), None, "another prefix");
        assert_eq!(feed_of(b"feed/", &key[..12], &bytes), None, "cut short");
        assert_eq!(feed_of(b"feed/", &key, &[]), None, "no span");
        let long = [key.as_slice(), &[0; 30]].concat();
        assert_eq!(
            feed_of(b"feed/", &long, &bytes),
            None,
            "too long an operator"
        );
        let put = recorded(WriteBatch::new(), b"feed/", ShardId::new(9), &feed);
        let withdrawn = Feed::withdrawn(operator, NamespaceId::new(3));
        let gone = recorded(WriteBatch::new(), b"feed/", ShardId::new(9), &withdrawn);
        assert_eq!(
            put.ops(),
            [KvOp::Put {
                key: key.clone(),
                value: bytes,
                lifetime: Lifetime::Lasting,
            }],
            "a grant keeps its span"
        );
        assert_eq!(gone.ops(), [KvOp::Delete { key }], "a withdrawal none");
    }
}
