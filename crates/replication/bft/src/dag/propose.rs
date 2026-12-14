//! What a member's next block refers to and claims.

use std::collections::{BTreeMap, BTreeSet};

use oleaph_consensus::{NodeId, Tolerance};

use super::{BlockId, Dag, Header, Rota, Round, Slot};

/// A member's next block, from its DAG under a rota and a committee's
/// sizes.
#[derive(Debug, Clone, Copy)]
pub struct Proposer<'a> {
    dag: &'a Dag,
    rota: &'a Rota,
    tolerance: Tolerance,
}

impl<'a> Proposer<'a> {
    /// The blocks the holder of `dag` makes when the leaders are `rota`'s
    /// and the committee is of `tolerance`.
    #[must_use]
    pub const fn new(dag: &'a Dag, rota: &'a Rota, tolerance: Tolerance) -> Self {
        Self {
            dag,
            rota,
            tolerance,
        }
    }

    /// The block after `own`, its author's last: it refers to `own`, to
    /// a block of each leader of the round before, and, if its author
    /// leads, to the last block held of every member; it claims what the
    /// DAG shows of the slots two rounds before it.
    ///
    /// `None` until the DAG holds a quorum's blocks of the round of
    /// `own`, when `own` is not held, and after the last round. Of the
    /// blocks an author made in one round, it refers to the one `choose`
    /// picks: a member refers to the one it took in first.
    #[must_use]
    pub fn after(
        self,
        own: BlockId,
        choose: impl Fn(&BTreeSet<BlockId>) -> Option<BlockId>,
    ) -> Option<Header> {
        let last = self.dag.get(own)?;
        let author = last.author();
        let before = last.round();
        let round = before.next()?;
        if before != Round::FIRST && self.dag.authors_of(before) < self.tolerance.quorum() {
            return None;
        }
        // Its own block, and its vote for each leader of the round before
        // whose block it holds.
        let mut refs = BTreeSet::from([own]);
        refs.extend(
            self.dag
                .held(before)
                .filter(|(member, _)| *member != author && self.rota.leads(*member, before))
                .filter_map(|(_, ids)| choose(ids)),
        );
        if self.rota.leads(author, round) {
            refs.extend(self.latest(author, round, &choose));
        }
        // Round 0 has no slots to claim anything of.
        let slots = before.before().filter(|of| *of != Round::FIRST);
        let claims = slots.into_iter().flat_map(|of| {
            self.rota.ranks().filter_map(move |rank| {
                let shown = self
                    .dag
                    .shown(Slot::new(of, rank), self.rota, self.tolerance)?;
                Some((rank, shown))
            })
        });
        Some(Header::new(author, round, refs, claims))
    }

    /// The last block before `round` the DAG holds of every member but
    /// `author`: what a leader's block sweeps up, so that the blocks no
    /// vote reaches are in some block's history.
    fn latest(
        self,
        author: NodeId,
        round: Round,
        choose: &impl Fn(&BTreeSet<BlockId>) -> Option<BlockId>,
    ) -> Vec<BlockId> {
        let mut last: BTreeMap<NodeId, &BTreeSet<BlockId>> = BTreeMap::new();
        // The rounds in order, so that a later block replaces an earlier.
        for (member, ids) in self.dag.earlier(round) {
            if member != author {
                let _earlier = last.insert(member, ids);
            }
        }
        last.into_values().filter_map(choose).collect()
    }
}
