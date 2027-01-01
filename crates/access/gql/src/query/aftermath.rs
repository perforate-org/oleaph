//! What comes of a statement beside its rows.

use oleaph_codec::{DecodeError, Reader, put_count};

use super::recalled::{self, Recalled};
use crate::catalog::Catalog;
use crate::parsed::defining::falling::Remark;
use crate::run::graph::Notice;

/// What comes of a statement beside its rows, for whoever asked it to see to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Aftermath {
    recalled: Vec<Recalled>,
    notices: Vec<Notice>,
    /// Whoever has something declared is the one who hears of it, so that these are never
    /// sent.
    remarks: Vec<Remark>,
}

impl Aftermath {
    /// Nothing.
    pub(super) const fn none() -> Self {
        Self::new(Vec::new(), Vec::new())
    }

    /// The numbers `recalled` that sequences came to, the last of them last,
    /// and the `notices` for others, in their order.
    #[must_use]
    pub const fn new(recalled: Vec<Recalled>, notices: Vec<Notice>) -> Self {
        Self {
            recalled,
            notices,
            remarks: Vec::new(),
        }
    }

    /// The `remarks` to be made of what was declared.
    pub(super) const fn declaring(remarks: Vec<Remark>) -> Self {
        Self {
            recalled: Vec::new(),
            notices: Vec::new(),
            remarks,
        }
    }

    /// The remarks.
    pub(super) fn remarks(&self) -> &[Remark] {
        &self.remarks
    }

    /// The same, but for the numbers of sequences that `catalog` lacks.
    #[must_use]
    pub fn known_in(mut self, catalog: &Catalog) -> Self {
        self.recalled.retain(|one| one.is_known(catalog));
        self
    }

    /// The numbers.
    pub(super) fn recalled(&self) -> &[Recalled] {
        &self.recalled
    }

    /// The notices, each to be handed on.
    pub(super) fn notices(&self) -> impl Iterator<Item = Notice> + '_ {
        self.notices.iter().cloned()
    }

    /// Appends it to `out`.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        recalled::encode(&self.recalled, out)?;
        put_count(out, self.notices.len())?;
        self.notices
            .iter()
            .try_for_each(|notice| notice.encode(out))
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let recalled = recalled::decode(reader)?;
        let count = reader.read::<u32>()?;
        let notices = (0..count).map(|_| Notice::decode(reader));
        Ok(Self::new(recalled, notices.collect::<Result<_, _>>()?))
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::Reader;

    use super::Aftermath;
    use crate::run::graph::Notice;

    #[test]
    fn what_comes_of_a_statement_reads_back() {
        let notice = |payload: &str| Notice::new("c".to_owned(), payload.to_owned()).unwrap();
        for notices in [vec![], vec![notice("a"), notice("")]] {
            let after = Aftermath::new(Vec::new(), notices);
            let mut bytes = Vec::new();
            after.encode(&mut bytes).unwrap();
            let mut reader = Reader::new(&bytes);
            assert_eq!(Aftermath::decode(&mut reader), Ok(after));
            assert_eq!(reader.finish(), Ok(()));
        }
    }
}
