//! The commands a replica decided lately, so that it drops those another
//! replica forwards once they are decided.
//!
//! A replica forwards the commands it holds undecided to the proposers of
//! each view it enters. One that lags a view or two still holds commands
//! the others decided, and forwards them; proposed again, they would be
//! applied again, which the ledger refuses only after it checks their
//! signatures, and the copies forwarded on from there multiply.

use std::collections::BTreeMap;

use crate::chain::block::Block;
use crate::view::View;

/// How many views a replica remembers the commands it decided in.
pub(crate) const FORWARDED: u64 = 16;

/// The commands of the blocks of the last [`FORWARDED`] views decided, by
/// the view of the block.
#[derive(Debug, Clone, Default)]
pub(crate) struct Lately(BTreeMap<Vec<u8>, View>);

impl Lately {
    /// Notes the commands of `block`, the next decided, and forgets those
    /// of blocks [`FORWARDED`] views or more before it.
    pub(crate) fn note(&mut self, block: &Block) {
        let recent = block.view().get().saturating_sub(FORWARDED);
        self.0.retain(|_, view| view.get() > recent);
        for command in block.commands() {
            let _view = self.0.insert(command.clone(), block.view());
        }
    }

    /// Whether a block it decided lately holds `command`.
    pub(crate) fn holds(&self, command: &[u8]) -> bool {
        self.0.contains_key(command)
    }
}

#[cfg(test)]
mod tests {
    use super::{FORWARDED, Lately};
    use crate::chain::block::Block;
    use crate::chain::vote::Justify;
    use crate::view::View;

    fn block(view: u64, command: &[u8]) -> Block {
        Block::untimed(View::new(view), Justify::Genesis, vec![command.to_vec()])
    }

    #[test]
    fn a_command_is_held_for_the_views_after_its_block_and_then_forgotten() {
        let mut lately = Lately::default();
        lately.note(&block(1, b"first"));
        assert!(lately.holds(b"first"), "decided");
        assert!(!lately.holds(b"other"), "not decided");
        lately.note(&block(FORWARDED, b"later"));
        assert!(lately.holds(b"first"), "still recent");
        lately.note(&block(FORWARDED + 1, b"last"));
        assert!(!lately.holds(b"first"), "forgotten");
        assert!(
            lately.holds(b"later") && lately.holds(b"last"),
            "the recent ones"
        );
    }
}
