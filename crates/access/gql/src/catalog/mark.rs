//! What a partition says of the indexes that its vertices were changed by.

use oleaph_codec::{DecodeError, Reader};
use oleaph_data::index_mark_key;
use oleaph_graph::Vgp;

/// Which [`Indexes`](super::index::Indexes) are the newest that the vertices
/// of a partition were changed by: the greater the newer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Mark(u64);

impl Mark {
    /// That of a catalog which never said anything of what is marked.
    pub(super) const NONE: Self = Self(0);

    /// The partition whose mark a query reads for that of all: the last, the
    /// nearest to where the entries of indexes are.
    pub const READ: Vgp = Vgp::new(Vgp::COUNT - 1);

    /// The key of the mark that a query reads.
    #[must_use]
    pub fn read_key() -> Vec<u8> {
        Self::key(Self::READ)
    }

    /// The key that `partition` keeps it under.
    #[must_use]
    pub fn key(partition: Vgp) -> Vec<u8> {
        index_mark_key(partition.get())
    }

    /// That of what comes after one more change, of which there are fewer
    /// than 2^35, eight for each index.
    pub(crate) const fn next(self) -> Self {
        Self(self.0.saturating_add(1))
    }

    /// The mark a partition keeps as `bytes`; that of none when it keeps
    /// nothing.
    ///
    /// # Errors
    ///
    /// [`DecodeError`] when `bytes` are no mark.
    pub fn decode(bytes: Option<&[u8]>) -> Result<Self, DecodeError> {
        let Some(bytes) = bytes else {
            return Ok(Self::default());
        };
        let mut reader = Reader::new(bytes);
        let mark = Self::read(&mut reader)?;
        reader.finish()?;
        Ok(mark)
    }

    /// Takes its bytes off the front of `reader`.
    pub(crate) fn read(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        reader.read().map(Self)
    }

    /// Its bytes.
    #[must_use]
    pub fn encode(self) -> Vec<u8> {
        self.0.to_le_bytes().to_vec()
    }
}

#[cfg(test)]
mod tests {
    use oleaph_data::index_mark_key;
    use oleaph_graph::Vgp;

    use super::Mark;

    #[test]
    fn the_mark_of_a_partition_is_beside_its_vertices() {
        let keys = [0, 7].map(|partition| Mark::key(Vgp::new(partition)));
        assert_eq!(keys, [0, 7].map(index_mark_key));
        assert_eq!(Mark::read_key(), index_mark_key(16_383));
    }

    #[test]
    fn a_mark_is_kept_as_bytes() {
        let mark = Mark::default().next();
        assert!(mark > Mark::default());
        assert_eq!(Mark::decode(Some(&mark.encode())), Ok(mark));
        assert_eq!(Mark::decode(None), Ok(Mark::default()));
        assert!(Mark::decode(Some(&[1])).is_err());
        assert!(Mark::decode(Some(&[0; 9])).is_err());
    }
}
