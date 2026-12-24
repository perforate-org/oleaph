//! What a session did to keys that lie beside the graph, which no call
//! declares.

use std::collections::{BTreeMap, BTreeSet};

use crate::command::txn::WriteBatch;

/// The keys beside the graph that a session read and those that it wrote.
#[derive(Debug, Default)]
pub(crate) struct Beside {
    /// The keys read as they were before the session.
    read: BTreeSet<Vec<u8>>,
    /// What each key written holds now, or nothing.
    written: BTreeMap<Vec<u8>, Option<Vec<u8>>>,
}

impl Beside {
    pub(super) const NONE: Self = Self {
        read: BTreeSet::new(),
        written: BTreeMap::new(),
    };

    /// Those of `keys` that were not written.
    pub(super) fn unwritten(&self, keys: &[Vec<u8>]) -> Vec<Vec<u8>> {
        let unwritten = keys.iter().filter(|key| !self.written.contains_key(*key));
        unwritten.cloned().collect()
    }

    /// What each of `keys` holds now, `held` being what the
    /// [`Beside::unwritten`] of them held before.
    pub(super) fn over(
        &mut self,
        keys: &[Vec<u8>],
        held: impl IntoIterator<Item = Option<Vec<u8>>>,
    ) -> Vec<Option<Vec<u8>>> {
        let mut held = held.into_iter();
        let each = keys.iter().map(|key| {
            let written = self.written.get(key).cloned();
            written.unwrap_or_else(|| {
                let _new = self.read.insert(key.clone());
                held.next().flatten()
            })
        });
        each.collect()
    }

    /// Has each key of `writes` hold its value, or nothing.
    pub(super) fn write(&mut self, writes: BTreeMap<Vec<u8>, Option<Vec<u8>>>) {
        self.written.extend(writes);
    }

    /// `batch`, and what the session wrote.
    pub(crate) fn written_with(&mut self, batch: WriteBatch) -> WriteBatch {
        let written = std::mem::take(&mut self.written).into_iter();
        written.fold(batch, |batch, (key, value)| match value {
            Some(value) => batch.put(key, value),
            None => batch.delete(key),
        })
    }

    /// The keys that the session read.
    pub(crate) fn into_read(self) -> BTreeSet<Vec<u8>> {
        self.read
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_holds_what_was_written_last() {
        let keys = ["a", "b", "c"].map(|key| key.as_bytes().to_vec());
        let mut beside = Beside::NONE;
        let writes = [(keys[1].clone(), None), (keys[2].clone(), Some(vec![2]))];
        beside.write(writes.into());
        beside.write([(keys[2].clone(), Some(vec![3]))].into());
        assert_eq!(beside.unwritten(&keys), [b"a"]);
        let over = beside.over(&keys, [Some(vec![1])]);
        assert_eq!(over, [Some(vec![1]), None, Some(vec![3])]);
        let batch = beside.written_with(WriteBatch::new().put("z", "z"));
        let wanted = WriteBatch::new().put("z", "z");
        assert_eq!(batch, wanted.delete("b").put("c", [3]));
        assert_eq!(beside.into_read(), [b"a".to_vec()].into());
    }
}
