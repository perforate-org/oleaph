//! Feeds in the registry: leave for a crash fault tolerant namespace's
//! operator to import its keys into a span of a BFT shard.
//!
//! The shard cannot check the keys an import hands it, so it takes them
//! on the operator's word; the risk is the shard's alone, so a quorum of
//! its committee of today consents, and no one else. The namespace's
//! side is only read from, so its operator's consent is the import
//! itself, which it signs. A later feed of the same operator from the
//! same namespace into the same shard takes the place of the one before.

use std::io::{self, Write};

use oleaph_bft::{Domain, Feed, Signatures, Vouchers};
use oleaph_codec::{DecodeError, Reader};
use oleaph_crypto::Principal;
use oleaph_shard::{NamespaceId, ShardId};
use oleaph_storage::Span;

use super::registry::whole;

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

/// A [`Feeding`] with the consent of the side that bears its risk: a
/// quorum of the shard's committee of today, in the shard's domain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeedingCertificate {
    feeding: Feeding,
    by_committee: Signatures,
}

impl FeedingCertificate {
    /// `feeding`, with the signatures of the shard's committee on
    /// [`Feeding::statement`].
    #[must_use]
    pub const fn new(feeding: Feeding, by_committee: Signatures) -> Self {
        Self {
            feeding,
            by_committee,
        }
    }

    /// The feeding.
    #[must_use]
    pub const fn feeding(&self) -> &Feeding {
        &self.feeding
    }

    /// Whether a quorum of `committee`, the shard's of today, consents.
    pub(super) fn consented(&self, committee: &Vouchers) -> Result<(), oleaph_bft::Rejection> {
        self.by_committee.verify(
            committee.committee(),
            &self.feeding.statement(committee.domain()),
        )
    }

    pub(super) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.feeding.encode(out)?;
        self.by_committee.encode(out)
    }

    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let feeding = Feeding::decode(reader)?;
        let by_committee = Signatures::decode(reader)?;
        Ok(Self::new(feeding, by_committee))
    }
}

/// Where the registry keeps a shard's feeds: under the shard, `u64`, the
/// namespace, `u32`, both big-endian, and the operator's bytes, so that a
/// shard's feeds sort together, by namespace and operator.
pub(super) fn feed_key(prefix: &[u8], shard: ShardId, feed: &Feed) -> Vec<u8> {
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

    use super::{feed_key, feed_of};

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
            Some((ShardId::new(9), feed)),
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
    }
}
