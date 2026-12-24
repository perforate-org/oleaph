//! Asking the members of a committee, any of which may lie, until enough
//! of them answer alike.

use std::collections::BTreeSet;

use oleaph_consensus::{NodeId, Peer};

use super::{Missed, Tally};
use crate::remote::{Call, Reply};

/// What the members of a committee asked to make a call answered so far.
#[derive(Debug)]
pub(super) struct Canvass {
    tally: Tally,
    /// Those asked that did not answer yet.
    waiting: BTreeSet<NodeId>,
    /// A member whose answer was lost is asked once more, after the rest:
    /// with as many members up as must agree, one lost message would leave
    /// them short.
    lost: Lost,
}

impl Canvass {
    /// Of a committee of `members`, none asked yet.
    pub(super) fn new(members: usize) -> Option<Self> {
        Some(Self {
            tally: Tally::new(members)?,
            waiting: BTreeSet::new(),
            lost: Lost::default(),
        })
    }

    /// How many members to ask for `call` at first, as [`Tally::wanted`].
    pub(super) const fn wants(&self, call: &Call) -> usize {
        self.tally.wanted(call)
    }

    /// Those asked that did not answer yet.
    pub(super) const fn waiting(&self) -> &BTreeSet<NodeId> {
        &self.waiting
    }

    /// A member whose answer was lost, to ask once more.
    pub(super) fn again(&mut self) -> Option<(NodeId, Peer)> {
        self.lost.again()
    }

    /// Notes that `id` was asked.
    pub(super) fn ask(&mut self, id: NodeId) {
        let _new = self.waiting.insert(id);
    }

    /// Takes what `id`, reached at `peer`, answered: the reply enough agree
    /// on, once they do.
    pub(super) fn hear(
        &mut self,
        (id, peer, answer): (NodeId, Peer, Result<Reply, Missed>),
    ) -> Option<Reply> {
        let _waited = self.waiting.remove(&id);
        match answer {
            Ok(reply) => self.tally.add(reply),
            Err(Missed::Unanswered) => {
                self.lost.lose(id, peer);
                None
            }
            Err(Missed::Late) => None,
        }
    }
}

/// The members whose answers to a call were lost: each is asked again
/// once, after the rest.
#[derive(Debug, Default)]
struct Lost {
    /// Those to ask again, the last lost first.
    lost: Vec<(NodeId, Peer)>,
    /// Those asked again already.
    again: BTreeSet<NodeId>,
}

impl Lost {
    /// Notes that the answer of `id`, reached at `peer`, was lost.
    fn lose(&mut self, id: NodeId, peer: Peer) {
        if !self.again.contains(&id) {
            self.lost.push((id, peer));
        }
    }

    /// The member to ask again, if any is left.
    fn again(&mut self) -> Option<(NodeId, Peer)> {
        let (id, peer) = self.lost.pop()?;
        let _first = self.again.insert(id);
        Some((id, peer))
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{node, peer};
    use super::{Call, Canvass, Missed};

    #[test]
    fn as_many_as_must_agree_are_asked_at_once_and_waited_for_until_they_answer() {
        let mut canvass = Canvass::new(4).unwrap();
        let read = Call::Latest(vec![b"k".to_vec()]);
        assert_eq!(canvass.wants(&read), 2);
        assert_eq!(canvass.wants(&Call::Begin), 3);
        let [one, two] = [1, 2].map(node);
        canvass.ask(one);
        canvass.ask(two);
        assert_eq!(*canvass.waiting(), [one, two].into());
        assert_eq!(canvass.hear((one, peer(1), Err(Missed::Late))), None);
        assert_eq!(*canvass.waiting(), [two].into());
    }
}
