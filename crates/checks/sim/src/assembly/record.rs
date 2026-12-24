//! What the members of an [`Assembly`](super::Assembly) that follow the
//! rules decided and committed, as the first of them to say so said it.

use std::collections::BTreeMap;

use oleaph_bft::Succession;
use oleaph_bft::dag::{Applied, Command, Decision, Slot, Subdag};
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

/// The decisions of one epoch and the sub-DAGs they commit, in order.
#[derive(Debug)]
struct Era {
    decided: Said<(Slot, Decision)>,
    ordered: Said<Subdag>,
}

/// The decisions and the sub-DAGs they commit, in order, epoch by
/// epoch, and what ends an epoch.
#[derive(Debug)]
pub(super) struct Record {
    /// By how many epochs after the first each is.
    eras: BTreeMap<usize, Era>,
    /// The command that ends an epoch at the height that runs it, and
    /// the committee's word that it ended so.
    ending: Option<(Command, Succession)>,
}

impl Record {
    /// Nothing decided yet.
    pub(super) const fn new() -> Self {
        Self {
            eras: BTreeMap::new(),
            ending: None,
        }
    }

    /// The epoch `era` after the first, to add to.
    fn era(&mut self, era: usize) -> &mut Era {
        self.eras.entry(era).or_insert_with(|| Era {
            decided: Said(Vec::new()),
            ordered: Said(Vec::new()),
        })
    }

    /// How many epochs after the first a member went on to.
    pub(super) fn newest(&self) -> usize {
        self.eras.keys().next_back().copied().unwrap_or(0)
    }

    /// The decisions given so far in the epoch `era` after the first,
    /// in order.
    pub(super) fn given(&self, era: usize) -> &[(Slot, Decision)] {
        self.eras.get(&era).map_or(&[], |era| era.decided.all())
    }

    /// The sub-DAGs committed so far in the epoch `era` after the
    /// first, in order.
    pub(super) fn committed(&self, era: usize) -> &[Subdag] {
        self.eras.get(&era).map_or(&[], |era| era.ordered.all())
    }

    /// The sub-DAGs committed so far, in order, whatever their epochs.
    pub(super) fn run(&self) -> impl Iterator<Item = &Subdag> {
        self.eras.values().flat_map(|era| era.ordered.all())
    }

    /// The decisions of the epoch `era` after the first.
    pub(super) fn decided(&mut self, era: usize) -> &mut Said<(Slot, Decision)> {
        &mut self.era(era).decided
    }

    /// The sub-DAGs the decisions of the epoch `era` after the first
    /// commit, block for block in order.
    pub(super) fn ordered(&mut self, era: usize) -> &mut Said<Subdag> {
        &mut self.era(era).ordered
    }

    /// From now on `command` ends the epoch before the one `succession`
    /// starts, at the height that runs it.
    pub(super) fn ends(&mut self, command: Command, succession: Succession) {
        self.ending = Some((command, succession));
    }

    /// The command that ends an epoch, and how the next succeeds
    /// it.
    pub(super) fn ending(&self) -> Option<(&Command, &Succession)> {
        self.ending
            .as_ref()
            .map(|(command, succession)| (command, succession))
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
