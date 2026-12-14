//! The proposers a replica forwarded each command it holds to.
//!
//! A replica forwards the commands it holds undecided to the proposers of
//! each view it enters, and a command submitted to it at once. A proposer
//! keeps a command until a block decides it, so each is sent to each
//! proposer once: again only once the view stalled, in case it was lost.

use std::collections::{BTreeMap, BTreeSet};

use oleaph_consensus::NodeId;
use oleaph_crypto::merkle::Digest;

use crate::chain::block::Block;

/// The proposers each command went to, by the command's digest.
#[derive(Debug, Clone, Default)]
pub(crate) struct Forwarded(BTreeMap<Digest, BTreeSet<NodeId>>);

impl Forwarded {
    /// The commands of `commands`, each with its digest, that did not go
    /// to `proposer` yet: noted as gone to it now.
    pub(crate) fn unsent(
        &mut self,
        proposer: NodeId,
        commands: &[(Digest, &Vec<u8>)],
    ) -> Vec<Vec<u8>> {
        commands
            .iter()
            .filter(|(digest, _)| self.0.entry(*digest).or_default().insert(proposer))
            .map(|(_, command)| (*command).clone())
            .collect()
    }

    /// Forgets where the commands of `block`, decided, went.
    pub(crate) fn decided(&mut self, block: &Block) {
        for command in block.commands() {
            let _sent = self.0.remove(&Digest::of(command));
        }
    }

    /// Forgets where every command went: each goes to each proposer again.
    pub(crate) fn forget(&mut self) {
        self.0.clear();
    }
}

#[cfg(test)]
mod tests {
    use oleaph_consensus::NodeId;
    use oleaph_crypto::merkle::Digest;

    use super::Forwarded;
    use crate::chain::block::Block;
    use crate::chain::vote::Justify;
    use crate::view::View;

    #[test]
    fn a_command_goes_to_each_proposer_once_until_decided_or_forgotten() {
        let (one, two) = (b"one".to_vec(), b"two".to_vec());
        let commands = [(Digest::of(&one), &one), (Digest::of(&two), &two)];
        let (first, second) = (NodeId::new(1), NodeId::new(2));
        let mut forwarded = Forwarded::default();
        assert_eq!(
            forwarded.unsent(first, &commands[..1]),
            std::slice::from_ref(&one),
            "new"
        );
        assert_eq!(
            forwarded.unsent(first, &commands),
            std::slice::from_ref(&two),
            "the other"
        );
        assert!(forwarded.unsent(first, &commands).is_empty(), "both sent");
        assert_eq!(forwarded.unsent(second, &commands).len(), 2, "another");
        forwarded.decided(&Block::untimed(
            View::new(1),
            Justify::Genesis,
            vec![one.clone()],
        ));
        assert_eq!(
            forwarded.unsent(first, &commands),
            std::slice::from_ref(&one),
            "decided"
        );
        forwarded.forget();
        assert_eq!(forwarded.unsent(second, &commands).len(), 2, "forgotten");
    }
}
