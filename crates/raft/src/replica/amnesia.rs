//! What a replica does after it may have forgotten entries it
//! acknowledged: a crash under [`Flush::Every`](crate::Flush::Every)
//! leaves its log [`Recall::Forgetful`].
//!
//! Raft counts on a replica keeping every entry it acknowledged. One that
//! forgot some could vote for a candidate that lacks an entry its
//! acknowledgement helped commit, and the entry would be lost. So a
//! forgetful replica neither campaigns nor grants votes. It recalls once
//! it holds an entry of a leader of a later term than the one it crashed
//! in: that leader's log holds every entry committed before, and this
//! replica's log now matches it up to there.
//!
//! When a quorum crashed, no leader comes, and every replica that could
//! elect one waits. A replica that hears from no leader for a whole wait
//! takes part in elections again: the longest log wins, and the entries
//! the crashed quorum acknowledged since its last sync are lost, as
//! syncing only every so often allows.

use std::sync::{Arc, Weak};
use std::time::Duration;

use openraft::Raft;
use openraft::type_config::TypeConfigExt as _;
use openraft::type_config::async_runtime::WatchReceiver as _;
use parking_lot::Mutex;

use super::log_store::LogStore;
use crate::config::Config;
use crate::error::Result;
use crate::state_machine::StateMachine;
use crate::types::{LogId, NodeId, Recall, Vote};

/// Whether a replica grants votes and campaigns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Ballot {
    /// It does, as Raft says.
    Cast,
    /// It does not: it may have forgotten entries it acknowledged.
    Withheld,
}

/// Where a replica stands in recalling what it forgot.
#[derive(Debug)]
pub(super) struct Amnesia(Arc<Mutex<State>>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// It holds every entry it acknowledged.
    Remembers,
    /// It forgot, in a term up to `term`, and waits for a leader of a
    /// later one.
    Waiting { term: u64, heard: Heard },
    /// No leader came for a whole wait: it votes and campaigns again,
    /// and recalls once a leader of a term after `term` leads it, or it
    /// leads.
    Recovering { term: u64 },
}

/// Whether a waiting replica heard from a leader since the last look.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Heard {
    Nothing,
    Leader,
}

impl Amnesia {
    /// The Raft config a replica whose log recalls as `recall` starts
    /// with. As a leader, it takes a follower's log going back as that
    /// follower forgetting: whether that is safe is the follower's own
    /// recall to answer for, by withholding its vote. A forgetful replica
    /// neither campaigns nor resumes leading.
    pub(super) fn config(recall: Recall, config: &openraft::Config) -> Arc<openraft::Config> {
        let mut config = config.clone();
        config.allow_log_reversion = Some(true);
        if recall == Recall::Forgetful {
            config.enable_elect = false;
            config.enable_leader_restore = Some(false);
        }
        Arc::new(config)
    }

    /// Where the replica `id`, which runs `raft` over `log`, stands. A
    /// forgetful one hears from no leader for `wait` before it takes part
    /// in elections again.
    pub(super) fn open<C: Config>(
        id: NodeId,
        log: &LogStore,
        raft: &Raft<C, StateMachine>,
        wait: Duration,
    ) -> Self {
        let state = match log.recall() {
            Recall::Whole => State::Remembers,
            Recall::Forgetful => State::Waiting {
                term: log.vote().map_or(0, |vote| vote.leader_id.term),
                heard: Heard::Nothing,
            },
        };
        let amnesia = Self(Arc::new(Mutex::new(state)));
        if state != State::Remembers {
            let watch = Watch {
                id,
                state: Arc::downgrade(&amnesia.0),
                log: log.clone(),
                raft: raft.clone(),
            };
            drop(C::spawn(watch.run(wait)));
        }
        amnesia
    }

    /// Whether the replica grants votes.
    pub(super) fn ballot(&self) -> Ballot {
        let state = *self.0.lock();
        match state {
            State::Waiting { .. } => Ballot::Withheld,
            State::Remembers | State::Recovering { .. } => Ballot::Cast,
        }
    }

    /// Notes that the leader of `leader` replicated to this replica, whose
    /// log now matches the leader's up to `matched`, and recalls when that
    /// leader's term is after the one the replica forgot in.
    ///
    /// # Errors
    ///
    /// When the log fails.
    pub(super) fn heard<C: Config>(
        &self,
        log: &LogStore,
        raft: &Raft<C, StateMachine>,
        leader: Vote,
        matched: LogId,
    ) -> Result<()> {
        let forgot = {
            let mut state = self.0.lock();
            match *state {
                State::Remembers => return Ok(()),
                State::Waiting { term, .. } => {
                    *state = State::Waiting {
                        term,
                        heard: Heard::Leader,
                    };
                    term
                }
                State::Recovering { term } => term,
            }
        };
        let led = leader.leader_id.term;
        if leader.committed && matched.leader_id.term == led && led > forgot {
            recall(&self.0, log, raft)?;
        }
        Ok(())
    }
}

/// Records that the replica recalls, and lets it campaign again. A
/// second recall changes nothing.
fn recall<C: Config>(
    state: &Mutex<State>,
    log: &LogStore,
    raft: &Raft<C, StateMachine>,
) -> Result<()> {
    log.recalled()?;
    *state.lock() = State::Remembers;
    raft.runtime_config().elect(true);
    Ok(())
}

/// Looks at a forgetful replica once every wait, while it is open.
struct Watch<C: Config> {
    id: NodeId,
    state: Weak<Mutex<State>>,
    log: LogStore,
    raft: Raft<C, StateMachine>,
}

impl<C: Config> Watch<C> {
    async fn run(self, wait: Duration) {
        loop {
            C::sleep(wait).await;
            match self.look() {
                Ok(State::Remembers) | Err(_) => break,
                Ok(State::Waiting { .. } | State::Recovering { .. }) => {}
            }
        }
    }

    /// Moves a replica that heard from no leader for a whole wait to
    /// recovering, and one that leads a later term than it forgot in to
    /// remembering. Returns where it stands then; a closed replica
    /// remembers, as nothing is left to watch.
    fn look(&self) -> Result<State> {
        let Some(shared) = self.state.upgrade() else {
            return Ok(State::Remembers);
        };
        let now = *shared.lock();
        let next = match now {
            State::Remembers => now,
            State::Waiting {
                term,
                heard: Heard::Leader,
            } => State::Waiting {
                term,
                heard: Heard::Nothing,
            },
            State::Waiting {
                term,
                heard: Heard::Nothing,
            } => {
                self.raft.runtime_config().elect(true);
                State::Recovering { term }
            }
            State::Recovering { .. } => {
                // It can lead only by winning an election since it opened,
                // and every election is for a term after the vote it
                // opened with.
                let leader = self.raft.metrics().borrow_watched().current_leader;
                if leader == Some(self.id) {
                    recall(&shared, &self.log, &self.raft)?;
                    return Ok(State::Remembers);
                }
                now
            }
        };
        // A leader may have been heard, or recalled, meanwhile: that stands.
        let mut state = shared.lock();
        if *state == now {
            *state = next;
        }
        Ok(*state)
    }
}
