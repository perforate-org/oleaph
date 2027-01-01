//! What a leader sends a follower of its log.

use oleaph_consensus::NodeId;

use super::Step;
use super::arrears::{Arrears, Kept};
use super::config::Flow;
use super::peers::Peers;
use crate::log::{Base, Entry, Log};
use crate::message::{Append, Message, Reach};
use crate::position::{Incarnation, Index, Position, Term, Time};

/// Why a leader may send, or a follower acknowledge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Prompt {
    /// A heartbeat, which a leader sends even if it has nothing else to, and
    /// a follower answers even if it holds no more than it said.
    Heartbeat,
    /// Its log or its disk may hold more than it sent or said.
    Growth,
}

/// A leader's log, as it sends it now to a follower it addresses in one
/// incarnation.
#[derive(Debug)]
pub(crate) struct Sending<'a> {
    log: &'a Log,
    arrears: &'a Arrears,
    term: Term,
    now: Time,
    commit: Index,
    incarnation: Option<Incarnation>,
    flow: Flow,
}

impl<'a> Sending<'a> {
    /// Of `log`, and of `arrears` before it, by the leader of `term` at `now`, which knows it committed
    /// up to `commit`, as much at once as `flow` says.
    pub(crate) const fn new(
        (log, arrears): (&'a Log, &'a Arrears),
        (term, now): (Term, Time),
        commit: Index,
        (incarnation, flow): (Option<Incarnation>, Flow),
    ) -> Self {
        Self {
            log,
            arrears,
            term,
            now,
            commit,
            incarnation,
            flow,
        }
    }

    /// Sends `peer` the entries from its next index on, a piece at a time
    /// for as long as there is room under way to it, and takes them as sent.
    /// Without room, or entries to send, it sends a heartbeat if it is time
    /// for one, and without entries to send in any case. Where the log no
    /// longer has the entries, the snapshot goes in their place.
    pub(crate) fn send(&self, peers: &mut Peers, peer: NodeId, prompt: Prompt, step: &mut Step) {
        let last = self.log.last_index();
        let mut prompt = prompt;
        while let Some(next) = peers.next(peer) {
            let after = next.prev();
            let Some(kept) = self.log_after(after) else {
                let base = self.snapshot(peers, peer);
                peers.sent_snapshot(peer, last.next().unwrap_or(last));
                let term = self.term;
                step.send(peer, Message::Snapshot { term, base });
                return;
            };
            let (prev, entries) = match kept {
                Kept::Here(log) if peers.has_room(peer, self.flow) => {
                    (log.position(after), log.piece(after, self.flow.piece()))
                }
                Kept::Here(log) => (log.position(after), [].as_slice()),
                // It goes once the shelf gave it back. Until then the follower
                // hears from the leader.
                Kept::Shelved(base) => (Some(base.last()), [].as_slice()),
            };
            let Some(append) = self.append(prev, entries) else {
                return;
            };
            let (end, reach) = (append.last(), append.reach());
            let empty = entries.is_empty();
            if empty && prompt == Prompt::Growth && reach == Reach::Short {
                return;
            }
            if !empty {
                let bytes = entries.iter().map(Entry::weight);
                let bytes = bytes.fold(0, usize::saturating_add);
                peers.sent(peer, end.next().unwrap_or(end), bytes);
            }
            step.send(peer, Message::Append(append));
            if empty || reach == Reach::End {
                return;
            }
            // It heard from the leader now.
            prompt = Prompt::Growth;
        }
    }

    /// Where it has what follows the first `after` entries: its log, or what
    /// it kept from before.
    fn log_after(&self, after: Index) -> Option<Kept<'a>> {
        if after < self.log.start() {
            self.arrears.after(after)
        } else {
            Some(Kept::Here(self.log))
        }
    }

    /// The snapshot to send `peer`: the one it is taking already, if the
    /// leader has all that follows it, or the log's.
    fn snapshot(&self, peers: &Peers, peer: NodeId) -> Base {
        let taking = peers.taking(peer);
        let taking = taking.filter(|base| self.log_after(base.last().index()).is_some());
        taking.cloned().unwrap_or_else(|| self.log.snapshot())
    }

    /// `entries`, which follow the one at `prev`.
    fn append(&self, prev: Option<Position>, entries: &[Entry]) -> Option<Append> {
        let append = Append::new(self.term, prev?, entries.to_vec(), self.commit)
            .stamped(self.now)
            .addressed(self.incarnation)
            .spread(self.log.everywhere());
        let reach = if append.last() < self.log.last_index() {
            Reach::Short
        } else {
            Reach::End
        };
        Some(append.reaching(reach))
    }
}
