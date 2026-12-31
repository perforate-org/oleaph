//! What a leader sends a follower of its log.

use oleaph_consensus::NodeId;

use super::config::Flow;
use super::peers::Peers;
use super::{Prompt, Step};
use crate::log::{Entry, Log};
use crate::message::{Append, Message, Reach};
use crate::position::{Incarnation, Index, Term, Time};

/// A leader's log, as it sends it now to a follower it addresses in one
/// incarnation.
#[derive(Debug)]
pub(crate) struct Sending<'a> {
    log: &'a Log,
    term: Term,
    now: Time,
    commit: Index,
    incarnation: Option<Incarnation>,
    flow: Flow,
}

impl<'a> Sending<'a> {
    /// Of `log`, by the leader of `term` at `now`, which knows it committed
    /// up to `commit`, as much at once as `flow` says.
    pub(crate) const fn new(
        log: &'a Log,
        (term, now): (Term, Time),
        commit: Index,
        (incarnation, flow): (Option<Incarnation>, Flow),
    ) -> Self {
        Self {
            log,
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
            if after < self.log.start() {
                peers.sent_snapshot(peer, last.next().unwrap_or(last));
                let (term, base) = (self.term, self.log.snapshot());
                step.send(peer, Message::Snapshot { term, base });
                return;
            }
            let entries = if peers.has_room(peer, self.flow) {
                self.log.piece(after, self.flow.piece())
            } else {
                &[]
            };
            let Some(append) = self.append(after, entries) else {
                return;
            };
            let (end, reach) = (append.last(), append.reach());
            if entries.is_empty() {
                if prompt == Prompt::Heartbeat || reach == Reach::End {
                    step.send(peer, Message::Append(append));
                }
                return;
            }
            let bytes = entries.iter().map(Entry::weight);
            let bytes = bytes.fold(0, usize::saturating_add);
            peers.sent(peer, end.next().unwrap_or(end), bytes);
            step.send(peer, Message::Append(append));
            if reach == Reach::End {
                return;
            }
            // It heard from the leader now.
            prompt = Prompt::Growth;
        }
    }

    /// `entries`, which follow the first `after` of the log.
    fn append(&self, after: Index, entries: &[Entry]) -> Option<Append> {
        let prev = self.log.position(after)?;
        let append = Append::new(self.term, prev, entries.to_vec(), self.commit)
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
