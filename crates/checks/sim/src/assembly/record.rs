//! What the members of an [`Assembly`](super::Assembly) that follow the
//! rules decided and committed, as the first of them to say so said it.

use oleaph_bft::dag::{Applied, Decision, Slot, Subdag};
use oleaph_crypto::merkle::Digest;

/// What members said one after another, each from its own start: all
/// must say the same.
#[derive(Debug)]
pub(super) struct Said<T>(Vec<T>);

impl<T: PartialEq + Clone> Said<T> {
    /// Whether what a member says in `place`, `item`, is what the others
    /// said there: the first to say it is right.
    pub(super) fn agrees(&mut self, place: usize, item: &T) -> bool {
        let known = self.0.get(place);
        let same = known.is_none_or(|known| known == item);
        if known.is_none() {
            self.0.push(item.clone());
        }
        same
    }

    /// All that was said, in order.
    pub(super) fn all(&self) -> &[T] {
        &self.0
    }
}

/// The ledger a member has applied once it ran the commands of `subdag`,
/// if that is a height: its state root stands for the commands run so
/// far, and here it is the name of the leader block, the same for all
/// who commit the same.
pub(super) fn applied(subdag: &Subdag) -> Option<Applied> {
    let root = Digest::new(*subdag.leader().as_bytes());
    subdag.height().map(|height| Applied::new(height, root))
}

/// The decisions and the sub-DAGs they commit, in order.
#[derive(Debug)]
pub(super) struct Record {
    decided: Said<(Slot, Decision)>,
    ordered: Said<Subdag>,
}

impl Record {
    /// Nothing decided yet.
    pub(super) const fn new() -> Self {
        Self {
            decided: Said(Vec::new()),
            ordered: Said(Vec::new()),
        }
    }

    /// The decisions given so far, in order.
    pub(super) fn given(&self) -> &[(Slot, Decision)] {
        self.decided.all()
    }

    /// The sub-DAGs committed so far, in order.
    pub(super) fn committed(&self) -> &[Subdag] {
        self.ordered.all()
    }

    /// The decisions.
    pub(super) const fn decided(&mut self) -> &mut Said<(Slot, Decision)> {
        &mut self.decided
    }

    /// The sub-DAGs the decisions commit, block for block in order.
    pub(super) const fn ordered(&mut self) -> &mut Said<Subdag> {
        &mut self.ordered
    }
}

#[cfg(test)]
mod tests {
    use super::Said;

    #[test]
    fn the_first_to_say_it_is_right_and_another_word_is_not() {
        let mut said = Said(Vec::new());
        assert!(said.agrees(0, &1));
        assert!(said.agrees(0, &1));
        assert!(!said.agrees(0, &2));
        assert!(said.agrees(1, &2));
        assert!(!said.agrees(1, &1));
        assert_eq!(said.all(), [1, 2]);
    }
}
