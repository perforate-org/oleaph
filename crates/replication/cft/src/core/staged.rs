//! What a follower does with entries that differ from its own while more of
//! them are to come.
//!
//! Entries of the leader that differ from the log's cut it. The log must not
//! end in an earlier term for that than before, or the follower would vote
//! for a candidate that lacks what it held and acknowledged: with what a
//! voter that lost its disk forgot, that loses writes. A leader's log ends in
//! an entry of its own term, later than any the follower holds, but it sends
//! it in pieces. So the follower takes no piece that cuts its log before the
//! one with an entry of the leader's term came, and takes them together then,
//! as if they had come as one.

use crate::log::Log;
use crate::message::{Answer, Append};
use crate::position::Time;

/// The pieces that came so far, as one append, which cuts the log.
#[derive(Debug, Default)]
pub(crate) struct Staged(Option<Append>);

/// What came of an append.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Arrival {
    /// The log may take this one, with what was staged before it.
    Taken(Append),
    /// It waits for more. The leader is told so, with the append's stamp.
    Awaits(Answer, Time),
}

impl Staged {
    /// Takes `append`, of the leader of the follower's term, whose log is
    /// `log`.
    pub(crate) fn arrive(&mut self, append: Append, log: &Log) -> Arrival {
        let stamp = append.stamp();
        let append = match self
            .0
            .take()
            .filter(|staged| staged.term() == append.term())
        {
            None => append,
            Some(staged) if append.prev().index() > staged.last() => {
                let lacks = Answer::Lacks(staged.last());
                self.0 = Some(staged);
                return Arrival::Awaits(lacks, stamp);
            }
            Some(staged) if append.prev().index() < staged.prev().index() => append,
            Some(staged) => staged.joined(append),
        };
        if append.last_term() == append.term() || !log.is_cut_by(append.prev(), append.entries()) {
            return Arrival::Taken(append);
        }
        let took = Answer::Took(append.last());
        self.0 = Some(append);
        Arrival::Awaits(took, stamp)
    }
}
