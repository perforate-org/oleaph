//! How far back each replica of a crash fault tolerant shard may go: what
//! the image on its disk says.
//!
//! A replica that starts again begins from its image and applies its log
//! on, with the versions of the apps of that time. So the body of an old
//! version is needed until every replica's image is past it, which these
//! reports tell: see `specs/disuse`, whose `Report` this is.
//!
//! ```text
//! image/<shard u64 BE><node u64 BE>    revision u64 | placement
//! ```

use std::io;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::NodeId;
use oleaph_storage::Revision;

use super::placement::Placement;

/// The prefix of the key of every image's report.
pub(crate) const IMAGES: &[u8] = b"image/";
/// The first key after every image's report's.
pub(crate) const IMAGES_END: &[u8] = b"image0";

/// What a node tells of the image that its replica of a shard has on its
/// disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageReport {
    node: NodeId,
    revision: Revision,
    /// The shard as the image says it was, and the members that the
    /// replica's log settled on since.
    placement: Placement,
}

impl ImageReport {
    /// The image on the disk of `node` is of the shard of `placement`, at
    /// `revision` of its space's apps, and its log settled on the members of
    /// `placement`.
    #[must_use]
    pub const fn new(node: NodeId, revision: Revision, placement: Placement) -> Self {
        Self {
            node,
            revision,
            placement,
        }
    }

    /// The node.
    pub(crate) const fn node(&self) -> NodeId {
        self.node
    }

    /// The revision of the space's apps that the image is at.
    pub(crate) const fn revision(&self) -> Revision {
        self.revision
    }

    /// The shard as the image says it was, and its members.
    pub(crate) const fn placement(&self) -> &Placement {
        &self.placement
    }

    /// The key of its record.
    pub(crate) fn key(&self) -> Vec<u8> {
        let shard = self.placement.id().get().to_be_bytes();
        [IMAGES, &shard, &self.node.get().to_be_bytes()].concat()
    }

    /// The value of its record.
    ///
    /// # Errors
    ///
    /// When it is too long for its length to be written.
    pub(crate) fn value(&self) -> io::Result<Vec<u8>> {
        let mut out = self.revision.get().to_le_bytes().to_vec();
        self.placement.encode(&mut out)?;
        Ok(out)
    }

    /// Writes it as `node u64 | bytes(value)`.
    ///
    /// # Errors
    ///
    /// As [`ImageReport::value`].
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&self.node.get().to_le_bytes());
        put_bytes(out, &self.value()?)
    }

    /// Reads what [`ImageReport::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let node = NodeId::new(reader.read()?);
        Self::of(node, reader.bytes()?)
    }

    /// Reads the record of the key `key` and the value `value`.
    pub(crate) fn read(key: &[u8], value: &[u8]) -> Result<Self, DecodeError> {
        let named = key.strip_prefix(IMAGES).ok_or(DecodeError::Invalid)?;
        let (_, node) = named.split_last_chunk().ok_or(DecodeError::Truncated)?;
        let image = Self::of(NodeId::new(u64::from_be_bytes(*node)), value)?;
        if image.key() != key {
            return Err(DecodeError::Invalid);
        }
        Ok(image)
    }

    /// That of `node` whose record has the value `value`.
    fn of(node: NodeId, value: &[u8]) -> Result<Self, DecodeError> {
        let (revision, placement) = value.split_first_chunk().ok_or(DecodeError::Truncated)?;
        let revision = Revision::new(u64::from_le_bytes(*revision));
        Ok(Self::new(node, revision, Placement::decode(placement)?))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use oleaph_codec::{DecodeError, Reader};
    use oleaph_consensus::NodeId;
    use oleaph_shard::Shard;
    use oleaph_storage::Revision;
    use proptest::prelude::*;

    use super::ImageReport;
    use crate::nodes::placement::Placement;
    use crate::nodes::placement::tests::placements;

    pub(crate) fn images() -> impl Strategy<Value = ImageReport> {
        (any::<u64>(), any::<u64>(), placements()).prop_map(|(node, revision, placement)| {
            ImageReport::new(NodeId::new(node), Revision::new(revision), placement)
        })
    }

    #[test]
    fn a_report_is_kept_by_shard_and_node() {
        let members = [2, 3].map(NodeId::new).into();
        let placement = Placement::new(Shard::first(), members, 9);
        let image = ImageReport::new(NodeId::new(2), Revision::new(5), placement);
        assert_eq!(image.key(), b"image/\0\0\0\0\0\0\0\x01\0\0\0\0\0\0\0\x02");
        let short = [&[0; 8][..], &4_u32.to_le_bytes(), &[0; 4]].concat();
        assert_eq!(
            ImageReport::decode(&mut Reader::new(&short)),
            Err(DecodeError::Truncated)
        );
    }
}
