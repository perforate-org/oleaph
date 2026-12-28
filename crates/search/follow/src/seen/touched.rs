//! What the log told of, and a reader may not see yet.

use std::collections::{BTreeMap, VecDeque};

use super::snapshot::{Snapshot, TransactionId};
use crate::wire::log::Lsn;

/// The transactions that the log told of and that were not known to be seen
/// by readers, and the documents they changed.
#[derive(Debug, Default)]
pub(crate) struct Touched {
    /// The last of them to change each document, by its id.
    documents: BTreeMap<String, TransactionId>,
    /// The last of them to empty the table.
    emptied: Option<TransactionId>,
    /// In the order of the log, where each ends there.
    ended: VecDeque<(TransactionId, Lsn)>,
}

impl Touched {
    /// `transaction` changed the document `id`.
    pub(crate) fn touch(&mut self, id: String, transaction: TransactionId) {
        let _earlier = self.documents.insert(id, transaction);
    }

    /// `transaction` emptied the table, and so changed every document.
    ///
    /// It waited for all who changed the table before to end.
    pub(crate) fn empty(&mut self, transaction: TransactionId) {
        self.documents.clear();
        self.emptied = Some(transaction);
    }

    /// The changes of `transaction` were all told, and end at `end`.
    pub(crate) fn end(&mut self, transaction: TransactionId, end: Lsn) {
        self.ended.push_back((transaction, end));
    }

    /// Whether a row as `snapshot` saw it lacks what the log told of the
    /// document `id`.
    pub(crate) fn is_newer(&self, id: &str, snapshot: &Snapshot) -> bool {
        let changed = self.documents.get(id).into_iter().chain(&self.emptied);
        changed
            .copied()
            .any(|transaction| !snapshot.sees(transaction))
    }

    /// Whether every transaction told of is known to be seen.
    pub(crate) fn is_settled(&self) -> bool {
        self.ended.is_empty()
    }

    /// Forgets what readers see from now on, as `snapshot` does, and tells
    /// up to where in the log all of it is seen, if that is any further.
    pub(crate) fn settle(&mut self, snapshot: &Snapshot) -> Option<Lsn> {
        self.documents
            .retain(|_, &mut transaction| !snapshot.sees(transaction));
        self.emptied = self
            .emptied
            .take_if(|transaction| !snapshot.sees(*transaction));
        let mut reached = None;
        while let Some(&(transaction, end)) = self.ended.front()
            && snapshot.sees(transaction)
        {
            let _seen = self.ended.pop_front();
            reached = Some(end);
        }
        reached
    }
}

#[cfg(test)]
mod tests {
    use super::{Lsn, Snapshot, Touched};

    #[test]
    fn a_row_read_before_a_change_shows_is_older_than_it() {
        let snapshot = |text: &str| text.parse::<Snapshot>().unwrap();
        let (held, after) = (snapshot("10:12:10"), snapshot("12:12:"));
        let [ten, eleven] = [10, 11].map(|low| after.nearest(low));
        let mut touched = Touched::default();
        assert!(touched.is_settled());
        touched.touch("a".to_owned(), eleven);
        touched.touch("a".to_owned(), ten);
        touched.touch("b".to_owned(), eleven);
        touched.end(ten, Lsn::new(5));
        touched.end(eleven, Lsn::new(7));
        assert!(touched.is_newer("a", &held));
        assert!(!touched.is_newer("b", &held));
        assert!(!touched.is_newer("c", &held));
        // Where the one that is held ends, the log is needed again.
        assert_eq!(touched.settle(&held), None);
        assert!(!touched.is_settled());
        assert!(touched.is_newer("a", &held), "still");
        assert!(!touched.is_newer("b", &snapshot("1:1:")), "forgotten");
        assert_eq!(touched.settle(&after), Some(Lsn::new(7)));
        assert!(touched.is_settled());
        assert!(!touched.is_newer("a", &held), "forgotten");
    }

    #[test]
    fn a_table_emptied_is_newer_than_any_row_read_before() {
        let snapshot = |text: &str| text.parse::<Snapshot>().unwrap();
        let (before, after) = (snapshot("10:10:"), snapshot("11:11:"));
        let mut touched = Touched::default();
        touched.empty(after.nearest(10));
        assert!(touched.is_newer("any", &before));
        assert!(!touched.is_newer("any", &after));
        assert_eq!(touched.settle(&before), None);
        assert!(touched.is_newer("any", &before));
        assert_eq!(touched.settle(&after), None);
        assert!(!touched.is_newer("any", &before), "forgotten");
    }
}
