//! The reads a leader answers once it is sure that it is the only one.

use super::{Outcome, Reply};
use crate::core::{Core, ReadError};
use crate::position::{Index, Term};

/// A read, and the entry its caller asks it to wait for, with the term it
/// asked in.
pub(super) type Read<O> = (Option<(Term, Index)>, Reply<O>);

/// The reads a leader's core was not sure of yet, or that wait for the
/// writes it answered as appended.
pub(super) struct Reads<O> {
    waiting: Vec<Read<O>>,
    /// The last write it answered as appended, and the term it led in
    /// then: a read in that term waits until it commits.
    appended: Option<(Term, Index)>,
}

impl<O> Default for Reads<O> {
    fn default() -> Self {
        Self {
            waiting: Vec::new(),
            appended: None,
        }
    }
}

impl<O> Reads<O> {
    /// Answers a read if `core` can say now whether it may go to the
    /// machine, or keeps it. A driver applies every commit as it carries
    /// the step that made it, so the machine holds the log up to the
    /// read's index already.
    pub(super) fn ask(&mut self, core: &Core, (through, answer): Read<O>) {
        let term = core.term();
        match core.read() {
            Ok(index) if index >= floor(self.appended, term).max(floor(through, term)) => {
                answer.send(Outcome::Readable(index));
            }
            Ok(_) | Err(ReadError::Unsure) => self.waiting.push((through, answer)),
            Err(ReadError::NotLeader(not)) => {
                answer.send(Outcome::Refused(not));
            }
        }
    }

    /// Notes that the leader in `term` answered a write at `index` as
    /// appended.
    pub(super) const fn appended(&mut self, term: Term, index: Index) {
        self.appended = Some((term, index));
    }

    /// Asks again for every read it keeps.
    pub(super) fn retry(&mut self, core: &Core) {
        for read in std::mem::take(&mut self.waiting) {
            self.ask(core, read);
        }
    }
}

/// How far a read in `term` waits for the log to commit: up to `entry`, of
/// the term it names, if that is `term`. An entry of an earlier term
/// committed before the leader in `term` reads anything, or is gone from
/// the log.
fn floor(entry: Option<(Term, Index)>, term: Term) -> Index {
    match entry {
        Some((appended, index)) if appended == term => index,
        Some(_) | None => Index::ZERO,
    }
}

/// The last fence a leader proposed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Fence {
    #[default]
    None,
    /// In this term, at this index.
    At(Term, Index),
}

impl Fence {
    /// Whether it sits after `checked` in `term`. One proposed in an
    /// earlier term is before the term's first entry, or gone from the
    /// log.
    pub(super) fn after(self, term: Term, checked: Index) -> bool {
        match self {
            Self::At(fenced, at) if fenced == term => at > checked,
            Self::At(..) | Self::None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Reads, floor};
    use crate::position::{Index, Term};

    #[test]
    fn a_read_waits_only_for_the_writes_answered_early_in_its_term() {
        let mut reads = Reads::<()>::default();
        assert_eq!(reads.appended, None, "none answered");
        assert_eq!(floor(None, Term::new(1)), Index::ZERO);
        reads.appended(Term::new(1), Index::new(5));
        let in_term = |term| floor(reads.appended, Term::new(term));
        assert_eq!(in_term(1), Index::new(5), "in its term");
        assert_eq!(
            in_term(2),
            Index::ZERO,
            "one answered in an earlier term may be gone from the log"
        );
    }
}
