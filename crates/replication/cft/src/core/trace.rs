//! Trace validation: replays runs of the Quint model `specs/raft/raft.qnt`
//! against [`Core`], to find where the model and the code part.
//!
//! The replay is the network and the disks. It keeps a `Core` for each
//! replica and hands it the event each action of the model stands for: a
//! timeout is a tick past every deadline, a sync makes the writes so far
//! durable, a crash restarts the replica from its disk, a compaction asks
//! the core for the model's new snapshot, and a delivery hands over the
//! model's message, whatever the core sent itself. After every step it
//! checks that each replica's term, vote, part, leader, votes counted,
//! snapshot, log after it, disk, verified prefix, followers' progress and
//! commit index are the model's. A leader's core commits as far as it may
//! at once, where the model commits in steps of its own, so a leader's
//! commit index may run ahead of the model's.
//!
//! A run of `m4` starts where `ledInit` does, with a leader that has
//! committed its blank entry; the replay brings the code there first by
//! the same steps. One that starts where `leftInit` does goes on by the
//! steps of `twoCommitted`, which leave out two of the three voters.
//!
//! The traces are `specs/raft/traces/*.itf.json`, or those in the
//! directory `OLEAPH_CFT_TRACES` names. `specs/check.sh` makes new ones.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use oleaph_consensus::NodeId;
use oleaph_itf::{Result, Step as ItfStep, Term as ItfTerm, Trace};

use super::{
    Ballot, Config, Core, Event, Hard, Keeping, Patience, Recall, Role, Snapshot, Sprout, Time,
    Write,
};
use crate::log::{Base, Entry, Payload};
use crate::members::Members;
use crate::message::{Answer, Append, Ask, Disk, Message, Plea, Reach, Verdict, Voice};
use crate::position::{Incarnation, Index, Position, Term};

/// The model's name for no replica.
const NOBODY: &str = "";

fn id(name: &str) -> NodeId {
    let number = name.strip_prefix('n').and_then(|n| n.parse().ok());
    NodeId::new(number.unwrap_or_else(|| panic!("a replica named {name}")))
}

fn name(id: NodeId) -> String {
    format!("n{}", id.get())
}

fn nat(term: ItfTerm<'_>) -> Result<u64> {
    term.nat()
}

fn nodes(term: ItfTerm<'_>) -> Result<BTreeSet<NodeId>> {
    term.set()?.map(|node| node.text().map(id)).collect()
}

/// `Members`, as `Core::change` and `Core::settle` make them.
fn members(term: ItfTerm<'_>) -> Result<Members> {
    let old = nodes(term.field("old")?)?;
    let new = nodes(term.field("new")?)?;
    let learners = nodes(term.field("learners")?)?;
    let start = Members::new(old, BTreeSet::new());
    Ok(if start.new_voters() == &new {
        Members::new(new, learners)
    } else {
        start.towards(new, learners)
    })
}

fn entry(term: ItfTerm<'_>) -> Result<Entry> {
    let (tag, body) = term.field("payload")?.variant()?;
    let payload = match tag {
        "Command" => Payload::Command(body.text()?.as_bytes().into()),
        "Change" => Payload::Change(members(body)?),
        _ => Payload::Blank,
    };
    Ok(Entry::new(Term::new(term.field("term")?.nat()?), payload))
}

/// The model's `Initial` for the run in `path`, which the run does not
/// hold: `m4`'s three voters of four, every replica for `n3`'s.
fn initial(path: &Path, names: &[String]) -> BTreeSet<NodeId> {
    let file = path
        .file_name()
        .and_then(|f| f.to_str())
        .unwrap_or_default();
    names
        .iter()
        .map(|n| id(n))
        .filter(|node| !file.starts_with("m4") || node.get() <= 3)
        .collect()
}

fn entries(term: ItfTerm<'_>) -> Result<Vec<Entry>> {
    term.list()?.map(entry).collect()
}

fn who(term: ItfTerm<'_>) -> Result<Option<NodeId>> {
    let text = term.text()?;
    Ok((text != NOBODY).then(|| id(text)))
}

/// `Replica`: what the model keeps of a replica.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Model {
    term: u64,
    voted: Option<Ballot>,
    disk: Vec<Entry>,
    keeping: Keeping,
    recall: Recall,
    incarnation: Incarnation,
    ended: Position,
    left: Index,
    base: u64,
    log: Vec<Entry>,
    role: String,
    leader: Option<NodeId>,
    waits: super::Wait,
    granted: BTreeSet<NodeId>,
    forgot: BTreeSet<NodeId>,
    hurt: BTreeSet<NodeId>,
    met: BTreeMap<NodeId, Incarnation>,
    healing: Option<Index>,
    reviving: Plea,
    verified: u64,
    matched: BTreeMap<NodeId, u64>,
    incarnations: BTreeMap<NodeId, Option<Incarnation>>,
    /// The entry others are to hold before a leader addresses each, which
    /// was empty.
    since: BTreeMap<NodeId, Option<u64>>,
    commit: u64,
    stamp: Option<Time>,
    stamps: BTreeMap<NodeId, Option<Time>>,
}

impl Model {
    fn read(term: ItfTerm<'_>) -> Result<Self> {
        Ok(Self {
            term: term.field("term")?.nat()?,
            voted: who(term.field("voted")?)?
                .map(|candidate| {
                    Ok::<_, oleaph_itf::Error>(Ballot::new(
                        candidate,
                        Incarnation::new(term.field("votedIn")?.nat()?),
                    ))
                })
                .transpose()?,
            disk: entries(term.field("disk")?)?,
            keeping: if term.field("loose")?.boolean()? {
                Keeping::Loose
            } else {
                Keeping::Synced
            },
            recall: match term.field("recall")?.variant()?.0 {
                "Whole" => Recall::Whole,
                "Forgetful" => Recall::Forgetful,
                "Damaged" => Recall::Damaged,
                "Founding" => Recall::Founding,
                _ => Recall::Empty,
            },
            incarnation: Incarnation::new(term.field("incarnation")?.nat()?),
            ended: {
                let ended = term.field("ended")?;
                Position::new(
                    Index::new(ended.field("index")?.nat()?),
                    Term::new(ended.field("term")?.nat()?),
                )
            },
            left: Index::new(term.field("left")?.nat()?),
            base: term.field("base")?.nat()?,
            log: entries(term.field("log")?)?,
            role: term.field("role")?.variant()?.0.to_owned(),
            leader: who(term.field("leader")?)?,
            waits: if term.field("waits")?.boolean()? {
                super::Wait::Waiting
            } else {
                super::Wait::Over
            },
            granted: voters(term.field("granted")?)?,
            forgot: voters(term.field("forgot")?)?,
            hurt: voters(term.field("hurt")?)?,
            met: met(term.field("met")?)?,
            healing: Some(term.field("healing")?.nat()?)
                .filter(|upto| *upto > 0)
                .map(Index::new),
            reviving: if term.field("reviving")?.boolean()? {
                Plea::Revive(None)
            } else {
                Plea::Vote
            },
            verified: term.field("verified")?.nat()?,
            matched: term
                .field("matched")?
                .map()?
                .map(|(peer, index)| Ok((id(peer.text()?), nat(index)?)))
                .collect::<Result<_>>()?,
            incarnations: term
                .field("incarnations")?
                .map()?
                .map(|(peer, at)| Ok((id(peer.text()?), incarnation(at)?)))
                .collect::<Result<_>>()?,
            since: term
                .field("since")?
                .map()?
                .map(|(peer, at)| Ok((id(peer.text()?), at.nat().ok())))
                .collect::<Result<_>>()?,
            commit: term.field("commit")?.nat()?,
            stamp: stamp(term.field("stamp")?)?,
            stamps: term
                .field("stamps")?
                .map()?
                .map(|(peer, at)| Ok((id(peer.text()?), stamp(at)?)))
                .collect::<Result<_>>()?,
        })
    }
}

/// A set of replicas of the model.
fn voters(term: ItfTerm<'_>) -> Result<BTreeSet<NodeId>> {
    term.set()?.map(|voter| voter.text().map(id)).collect()
}

/// The incarnation each of the voters `term` names said in that it would
/// vote for a founder.
fn met(term: ItfTerm<'_>) -> Result<BTreeMap<NodeId, Incarnation>> {
    term.set()?
        .map(|pair| {
            let (voter, named) = pair.pair()?;
            Ok((id(voter.text()?), Incarnation::new(named.nat()?)))
        })
        .collect()
}

/// An incarnation of the model, -1 for none.
fn incarnation(term: ItfTerm<'_>) -> Result<Option<Incarnation>> {
    let raw = term.int()?;
    Ok(u64::try_from(raw).ok().map(Incarnation::new))
}

/// A stamp of the model, -1 for none.
fn stamp(term: ItfTerm<'_>) -> Result<Option<Time>> {
    let at = term.int()?;
    Ok(u64::try_from(at).ok().map(Time::from_millis))
}

/// The base of a snapshot of `entries`, which the model writes as the
/// entries themselves.
fn base_of(entries: &[Entry]) -> Base {
    let last = Position::new(
        Index::ZERO.plus(entries.len()).unwrap(),
        entries.last().map_or(Term::ZERO, Entry::term),
    );
    let change = entries
        .iter()
        .enumerate()
        .rev()
        .find_map(|(at, entry)| match entry.payload() {
            Payload::Change(members) => Some((Index::new(1).plus(at).unwrap(), members.clone())),
            Payload::Blank
            | Payload::Command(_)
            | Payload::Firm(_)
            | Payload::Fast(_)
            | Payload::Drop(_) => None,
        });
    Base::new(last, change)
}

/// The entries the model's snapshot in `step` stands for, if it delivers
/// one.
fn snapshot_state(step: ItfStep<'_>) -> Result<Option<Vec<Entry>>> {
    let (tag, body) = step.pick("m")?.variant()?;
    if tag == "Snapshot" {
        Ok(Some(entries(body.field("state")?)?))
    } else {
        Ok(None)
    }
}

/// What a replica of the model answered a candidate, a message of kind
/// `tag` in `term`.
fn verdict(tag: &str, body: ItfTerm<'_>, term: Term) -> Result<Message, Fault> {
    let forgot = tag == "PreVoted" && body.field("forgot")?.boolean()?;
    let disk = if body.field("damaged")?.boolean()? {
        Disk::Lost
    } else {
        Disk::Kept
    };
    let verdict = match body.field("verdict")?.variant()?.0 {
        "Granted" => Verdict::Granted(disk),
        _ if forgot => Verdict::Forgot(disk),
        _ => Verdict::Refused,
    };
    let asked = Incarnation::new(body.field("asked")?.nat()?);
    Ok(if tag == "PreVoted" {
        Message::PreVoted {
            term,
            verdict,
            incarnation: Incarnation::new(body.field("incarnation")?.nat()?),
            asked,
        }
    } else {
        Message::Vote {
            term,
            verdict,
            testimony: Vec::new(),
            asked,
        }
    })
}

/// What a candidate of the model asked `to` in `term`, in a message of kind
/// `tag`.
fn asked(tag: &str, body: ItfTerm<'_>, (term, to): (Term, NodeId)) -> Result<Message, Fault> {
    let last = Position::new(
        Index::new(body.field("lastIndex")?.nat()?),
        Term::new(body.field("lastTerm")?.nat()?),
    );
    let own = Incarnation::new(body.field("incarnation")?.nat()?);
    Ok(if tag == "PreVote" {
        let plea = if body.field("founding")?.boolean()? {
            Plea::Found(None)
        } else {
            Plea::Vote
        };
        Message::PreVote(Ask::new(term, last, plea, own))
    } else {
        // The model tells all voters whom it met, the code each
        // about itself.
        let met = met(body.field("met")?)?;
        let plea = if body.field("revive")?.boolean()? {
            Plea::Revive(met.get(&to).copied())
        } else if met.contains_key(&to) {
            Plea::Found(met.get(&to).copied())
        } else if body.field("handed")?.boolean()? {
            Plea::Handed
        } else {
            Plea::Vote
        };
        Message::RequestVote(Ask::new(term, last, plea, own))
    })
}

/// A message of the model, and who reads it.
fn message(step: ItfStep<'_>) -> Result<(NodeId, NodeId, Message), Fault> {
    let (tag, body) = step.pick("m")?.variant()?;
    let from = id(body.field("from")?.text()?);
    if tag == "Inquiry" {
        // The code's carries a term, which its reader does not look at.
        let message = Message::Inquiry {
            term: Term::ZERO,
            incarnation: Incarnation::new(body.field("incarnation")?.nat()?),
        };
        return Ok((from, id(step.pick("voter")?.text()?), message));
    }
    let term = Term::new(body.field("term")?.nat()?);
    Ok(match tag {
        "Dismiss" => (
            from,
            id(body.field("to")?.text()?),
            Message::Dismiss {
                term,
                incarnation: Incarnation::new(body.field("incarnation")?.nat()?),
                left: Index::new(body.field("left")?.nat()?),
            },
        ),
        "RequestVote" | "PreVote" => {
            let to = id(step.pick("voter")?.text()?);
            (from, to, asked(tag, body, (term, to))?)
        }
        "Vote" | "PreVoted" => {
            let message = verdict(tag, body, term)?;
            (from, id(body.field("to")?.text()?), message)
        }
        "Append" => {
            let prev = Position::new(
                Index::new(body.field("prev")?.nat()?),
                Term::new(body.field("prevTerm")?.nat()?),
            );
            let append = Append::new(
                term,
                prev,
                entries(body.field("entries")?)?,
                Index::new(body.field("commit")?.nat()?),
            )
            .stamped(Time::from_millis(body.field("stamp")?.nat()?))
            .addressed(incarnation(body.field("incarnation")?)?)
            .reaching(if body.field("whole")?.boolean()? {
                Reach::End
            } else {
                Reach::Short
            });
            (from, id(body.field("to")?.text()?), Message::Append(append))
        }
        "Ack" => {
            let answer = Answer::Holds(Index::new(body.field("index")?.nat()?));
            (
                from,
                id(body.field("to")?.text()?),
                Message::Ack {
                    term,
                    answer,
                    stamp: stamp(body.field("stamp")?)?,
                    incarnation: Incarnation::new(body.field("incarnation")?.nat()?),
                    voice: if body.field("empty")?.boolean()? {
                        Voice::Idle
                    } else {
                        Voice::Counts
                    },
                },
            )
        }
        "Handover" => (
            from,
            id(body.field("to")?.text()?),
            Message::Handover { term },
        ),
        "Snapshot" => {
            let base = base_of(&entries(body.field("state")?)?);
            (
                from,
                id(body.field("to")?.text()?),
                Message::Snapshot { term, base },
            )
        }
        other => return Err(Fault::Parted(format!("a message of kind {other}"))),
    })
}

/// Whether a replica's core committed further than the model since it
/// last started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pace {
    /// It commits as the model does.
    Even,
    /// As a leader it committed as far as it might, past where the model
    /// had got: its commit index may run ahead of the model's until it
    /// crashes.
    Ahead,
}

/// One replica as the replay drives it: its core, its term and vote,
/// snapshot and log on disk (the entries the snapshot holds kept, as the
/// model keeps them), and the writes not yet synced.
struct Driven {
    core: Core,
    config: Config,
    hard: Hard,
    base: Base,
    disk: Vec<Entry>,
    unsynced: Vec<Write>,
    /// The entries of the snapshot being delivered, if one is.
    state: Option<Vec<Entry>>,
    pace: Pace,
}

impl Driven {
    fn carry(&mut self, step: super::Step) {
        let (hard, snapshot, _, writes, _, _) = step.into_parts();
        if let Some(hard) = hard {
            self.hard = hard;
        }
        match snapshot {
            Some(Snapshot::Taken { base, .. }) => self.base = base,
            Some(Snapshot::Received(base)) => {
                // The writes before it reach the disk first; then the
                // snapshot takes the place of the whole log.
                self.write_unsynced();
                self.disk = self.state.clone().unwrap_or_default();
                self.base = base;
            }
            Some(Snapshot::Dropped) => {
                self.unsynced.clear();
                self.disk.clear();
                self.base = Base::default();
                // It knows nothing committed again, as if it started.
                self.pace = Pace::Even;
            }
            _ => {}
        }
        self.unsynced.extend(writes);
    }

    fn write_unsynced(&mut self) {
        for write in self.unsynced.drain(..) {
            self.disk
                .truncate(usize::try_from(write.keep().get()).unwrap());
            self.disk.extend_from_slice(write.entries());
        }
    }

    fn handle(&mut self, event: Event) {
        let step = self.core.handle(event);
        self.carry(step);
    }

    fn keep(&mut self, keeping: Keeping) {
        let step = self.core.keep(keeping);
        self.carry(step);
    }

    /// Carries out what `change` has the leader do, and syncs it.
    fn lead(&mut self, change: impl FnOnce(&mut Core) -> super::Step) {
        let step = change(&mut self.core);
        self.carry(step);
        self.sync();
    }

    fn sync(&mut self) {
        let Some(last) = self.unsynced.last().map(Write::id) else {
            return;
        };
        self.write_unsynced();
        self.handle(Event::Synced(last));
    }

    /// Starts from a seed, recalling as `recall` says: a snapshot whose last
    /// entry, the first of the log, names `voters`, on disk before it
    /// starts.
    fn seed(&mut self, voters: BTreeSet<NodeId>, recall: Recall) {
        let first = Index::new(1);
        let members = Members::new(voters, BTreeSet::new());
        let last = Position::new(first, Term::ZERO);
        self.base = Base::new(last, Some((first, members.clone())));
        self.disk = vec![Entry::new(Term::ZERO, Payload::Change(members))];
        self.crash(first);
        self.recall(recall);
        self.core.sprout(Sprout::Votes);
    }

    /// Stops as `action` of the model says, and starts again as the model's
    /// replica is `after`: what that knows committed is what its machine
    /// applied, its disk is what is left, and it recalls the same.
    fn stop(&mut self, action: &str, after: &Model) {
        let applied = Index::new(after.commit);
        match action {
            "damage" => self.damage(after.disk.len(), after.recall, applied),
            "wipe" => self.wipe(after),
            "relapse" => {
                self.crash(applied);
                self.recall(after.recall);
            }
            "crashApplied" => {
                self.land(applied);
                self.crash(applied);
            }
            // "crash"
            _ => self.crash(applied),
        }
    }

    /// Its machine's state up to `applied` is on its disk, and takes the
    /// log's place there if the log lacks its last entry.
    fn land(&mut self, applied: Index) {
        let last = applied.since(Index::ZERO).saturating_sub(1);
        if self.disk.get(last) == self.core.entry(applied) {
            return;
        }
        if self.hard.keeping() == Keeping::Synced {
            let left = base_of(&self.disk).last();
            self.hard = self.hard.gave_up(left);
        }
        let start = self.base.last().index();
        self.disk.truncate(start.since(Index::ZERO));
        let after = (0..applied.since(start)).map(|at| start.plus(at.saturating_add(1)).unwrap());
        let after = after.map(|at| self.core.entry(at).unwrap().clone());
        self.disk.extend(after);
        self.base = base_of(&self.disk);
    }

    /// Its disk loses the log after the first `kept` entries, or all of it
    /// if its snapshot holds that one, and it recalls as `recall` says: the
    /// model calls one that lost all of it empty. Its machine applied the log
    /// up to `applied`, as far as it is left.
    fn damage(&mut self, kept: usize, recall: Recall, applied: Index) {
        self.cut(kept);
        // It starts once, damaged: a loose one in no second incarnation.
        let keeping = self.hard.keeping();
        self.hard = self.hard.damaged();
        self.hard = self.hard.kept(Keeping::Synced, self.hard.recall());
        self.crash(applied);
        self.hard = self.hard.kept(keeping, self.hard.recall());
        self.recall(recall);
    }

    /// Its disk keeps the first `kept` entries of its log, or none if its
    /// snapshot holds more.
    fn cut(&mut self, kept: usize) {
        if kept < self.base.last().index().since(Index::ZERO) {
            self.disk.clear();
            self.base = Base::default();
        }
        self.disk.truncate(kept);
    }

    /// It recalls as `recall` says from its start on.
    fn recall(&mut self, recall: Recall) {
        self.hard = self.hard.kept(self.hard.keeping(), recall);
        self.core.hard = self.hard;
    }

    /// Its disk loses the log after the entries it holds `after`, as
    /// [`Replica::damage`] says, and all it kept besides, but the change it
    /// last dropped a log over, if what is left names it: it starts in the
    /// incarnation of `after`.
    fn wipe(&mut self, after: &Model) {
        self.cut(after.disk.len());
        let term = self.disk.last().map_or(Term::ZERO, Entry::term);
        self.hard = Hard::new(term, None)
            .kept(Keeping::Synced, Recall::Empty)
            .incarnated(after.incarnation)
            .dropped(Position::ORIGIN, after.left);
        self.crash(Index::ZERO);
    }

    /// Starts again from its disk, with a machine that applied the log up to
    /// `applied`.
    fn crash(&mut self, applied: Index) {
        self.unsynced.clear();
        self.pace = Pace::Even;
        let start = self.base.last().index().since(Index::ZERO);
        let tail = self.disk.get(start..).unwrap_or_default().to_vec();
        self.core = Core::recover(self.config.clone(), self.hard, self.base.clone(), tail);
        self.core.resume(applied);
        // The driver writes the new incarnation before anything else.
        self.hard = self.core.hard();
    }

    /// Where the core and the model part, if they do.
    fn differs(&mut self, model: &Model) -> Option<String> {
        if matches!(self.core.role, Role::Leader { .. }) && self.core.commit().get() > model.commit
        {
            self.pace = Pace::Ahead;
        }
        let core = &self.core;
        let mut found = Vec::new();
        let pace = self.pace;
        let mut check = |what: &str, ours: String, theirs: String| {
            if ours != theirs {
                found.push(format!("{what}: code {ours}, model {theirs}"));
            }
        };
        check(
            "term",
            core.term().get().to_string(),
            model.term.to_string(),
        );
        check(
            "vote",
            format!("{:?}", self.hard.vote()),
            format!("{:?}", model.voted),
        );
        check(
            "base",
            core.base().last().index().to_string(),
            Index::new(model.base).to_string(),
        );
        let after = usize::try_from(model.base).unwrap();
        check(
            "log",
            format!("{:?}", core.log.tail()),
            format!("{:?}", model.log.get(after..).unwrap_or_default()),
        );
        check(
            "disk",
            format!("{:?}", self.disk),
            format!("{:?}", model.disk),
        );
        check(
            "keeping",
            format!("{:?}", core.keeping()),
            format!("{:?}", model.keeping),
        );
        check(
            "recall",
            format!("{:?}", core.recall()),
            format!("{:?}", model.recall),
        );
        check(
            "healing",
            format!("{:?}", core.healing),
            format!("{:?}", model.healing),
        );
        check(
            "incarnation",
            format!("{:?}", core.hard().incarnation()),
            format!("{:?}", model.incarnation),
        );
        check(
            "ended",
            core.hard().ended().to_string(),
            model.ended.to_string(),
        );
        check(
            "left",
            core.hard().left().to_string(),
            model.left.to_string(),
        );
        check(
            "durable",
            core.durable().get().to_string(),
            common(&model.log, &model.disk).to_string(),
        );
        roles(core, model, pace, &mut found);
        (!found.is_empty()).then(|| found.join("; "))
    }
}

/// Where the core's role and the model's part, if they do.
fn roles(core: &Core, model: &Model, pace: Pace, found: &mut Vec<String>) {
    let mut check = |what: &str, ours: String, theirs: String| {
        if ours != theirs {
            found.push(format!("{what}: code {ours}, model {theirs}"));
        }
    };
    match &core.role {
        Role::Follower {
            leader,
            verified,
            wait,
            stamp,
            ..
        } => {
            check("role", "Follower".to_owned(), model.role.clone());
            check("stamp", format!("{stamp:?}"), format!("{:?}", model.stamp));
            check("waits", format!("{wait:?}"), format!("{:?}", model.waits));
            check(
                "leader",
                format!("{leader:?}"),
                format!("{:?}", model.leader),
            );
            check(
                "verified",
                verified.get().to_string(),
                model.verified.to_string(),
            );
            commits(found, pace, core.commit(), model.commit);
        }
        Role::PreCandidate { poll } => {
            check("role", "PreCandidate".to_owned(), model.role.clone());
            check(
                "granted, forgot and hurt",
                format!("{:?}", poll.told()),
                format!("{:?}", [&model.granted, &model.forgot, &model.hurt]),
            );
            check(
                "met",
                format!("{:?}", poll.met()),
                format!("{:?}", model.met),
            );
            commits(found, pace, core.commit(), model.commit);
        }
        Role::Candidate { poll, plea, .. } => {
            check("role", "Candidate".to_owned(), model.role.clone());
            let [granted, _, hurt] = poll.told();
            check(
                "granted and hurt",
                format!("{:?}", [granted, hurt]),
                format!("{:?}", [&model.granted, &model.hurt]),
            );
            // The model's candidate keeps whether it revives alone: what
            // else it asked for, it asked once, in its request.
            let revives = match plea {
                Plea::Vote | Plea::Handed | Plea::Found(_) => Plea::Vote,
                Plea::Revive(_) => Plea::Revive(None),
            };
            check(
                "plea",
                format!("{revives:?}"),
                format!("{:?}", model.reviving),
            );
            commits(found, pace, core.commit(), model.commit);
        }
        Role::Leader {
            peers, dismissed, ..
        } => {
            check("role", "Leader".to_owned(), model.role.clone());
            // Every replica of the model, so that it knows no more than
            // the code of one that is no member.
            for (peer, theirs) in &model.matched {
                let (incarnation, since, stamp) = peers.told(*peer);
                check(
                    &format!("matched {peer}"),
                    peers.matched(*peer).get().to_string(),
                    theirs.to_string(),
                );
                check(
                    &format!("incarnation of {peer}"),
                    format!("{:?}", incarnation.or_else(|| dismissed.get(peer).copied())),
                    format!("{:?}", model.incarnations.get(peer).copied().flatten()),
                );
                check(
                    &format!("stamp of {peer}"),
                    format!("{stamp:?}"),
                    format!("{:?}", model.stamps.get(peer).copied().flatten()),
                );
                check(
                    &format!("what vouches for {peer}"),
                    format!("{:?}", since.map(Index::get)),
                    format!("{:?}", model.since.get(peer).copied().flatten()),
                );
            }
            commits(found, Pace::Ahead, core.commit(), model.commit);
        }
    }
}

/// Checks a commit index: the model's, or, at the pace `Ahead`, at least
/// the model's.
fn commits(found: &mut Vec<String>, pace: Pace, ours: Index, theirs: u64) {
    let fine = match pace {
        Pace::Even => ours.get() == theirs,
        Pace::Ahead => ours.get() >= theirs,
    };
    if !fine {
        found.push(format!("commit: code {ours}, model {theirs} ({pace:?})"));
    }
}

/// How long a prefix `a` and `b` share.
fn common(a: &[Entry], b: &[Entry]) -> usize {
    a.iter().zip(b).take_while(|(x, y)| x == y).count()
}

/// Why a run of the model and the code part.
#[derive(Debug, thiserror::Error)]
enum Fault {
    #[error(transparent)]
    Itf(#[from] oleaph_itf::Error),
    #[error("{0}")]
    Parted(String),
}

/// Every replica of the model in `step`, by name.
fn models(step: ItfStep<'_>) -> Result<BTreeMap<String, Model>> {
    step.var("replicas")?
        .map()?
        .map(|(name, replica)| Ok((name.text()?.to_owned(), Model::read(replica)?)))
        .collect()
}

/// What a run starts with: a core for each replica, the time they read,
/// and the voters a replica founds the shard with.
type Start = (BTreeMap<NodeId, Driven>, u64, BTreeSet<NodeId>);

/// A core for each replica of the run in `path`, brought to its first
/// state `first`.
fn start(path: &Path, first: ItfStep<'_>) -> Result<Start, Fault> {
    let models_first = models(first)?;
    let names: Vec<String> = models_first.keys().cloned().collect();
    let voters = initial(path, &names);
    let mut driven: BTreeMap<NodeId, Driven> = models_first
        .iter()
        .map(|(name, model)| {
            let me = id(name);
            let config = Config::new(me, Patience::new(150, 300), 50, me.get());
            // The leader of a run that starts with one founded the shard.
            let hard = if model.role == "Leader" {
                Hard::default()
            } else {
                Hard::default().kept(Keeping::Synced, model.recall)
            };
            let driven = Driven {
                core: Core::recover(config.clone(), hard, Base::default(), Vec::new()),
                config,
                hard,
                base: Base::default(),
                disk: Vec::new(),
                unsynced: Vec::new(),
                state: None,
                pace: Pace::Even,
            };
            (me, driven)
        })
        .collect();
    let mut now = 0_u64;
    let start = models(first)?;
    if start.values().any(|model| model.role == "Leader") {
        now = lead_first(&mut driven, voters.clone());
    }
    if start.values().any(|model| model.commit > 2) {
        leave_two(&mut driven);
    }
    for (name, model) in start {
        if let Some(difference) = driven.get_mut(&id(&name)).unwrap().differs(&model) {
            return Err(Fault::Parted(format!(
                "{}: the start: {name}: {difference}",
                path.display()
            )));
        }
    }
    Ok((driven, now, voters))
}

/// The code refused what the model did at step `at` of the run in `path`.
fn parted(path: &Path, at: usize, error: &dyn std::error::Error) -> Fault {
    Fault::Parted(format!(
        "{}: step {at}: the code refuses: {error}",
        path.display()
    ))
}

/// Replays a step of the model's leader `replica`: `action` at step `at`
/// of the run in `path`.
fn lead(
    replica: &mut Driven,
    action: &str,
    step: ItfStep<'_>,
    path: &Path,
    at: usize,
) -> Result<(), Fault> {
    let out = match action {
        "propose" => {
            let value = step.pick("v")?.text()?.as_bytes().to_vec();
            let (_, out) = replica.core.propose([value]).map_err(|not| {
                Fault::Parted(format!(
                    "{}: step {at}: the model's leader does not lead: {not:?}",
                    path.display()
                ))
            })?;
            out
        }
        "change" => {
            let new = nodes(step.pick("new")?)?;
            let learners = nodes(step.pick("learners")?)?;
            let (_, out) = replica.core.change(new, learners).map_err(|error| {
                Fault::Parted(format!(
                    "{}: step {at}: the code makes no change: {error}",
                    path.display()
                ))
            })?;
            out
        }
        "handOver" => {
            let to = id(step.pick("peer")?.text()?);
            replica
                .core
                .hand_over(to)
                .map_err(|error| parted(path, at, &error))?
        }
        // "leave" | "retire"
        _ => replica.core.settle(),
    };
    replica.carry(out);
    Ok(())
}

fn replay(path: &Path) -> Result<(), Fault> {
    let trace = Trace::read(path)?;
    let mut steps = trace.steps();
    let Some(first) = steps.next() else {
        return Err(Fault::Parted(format!("{}: no states", path.display())));
    };
    let (mut driven, mut now, voters) = start(path, first)?;
    for (at, step) in steps.enumerate() {
        let action = step.action()?;
        let replica = || -> Result<NodeId> { Ok(id(step.pick("r")?.text()?)) };
        match action {
            "timeout" => {
                now = now.saturating_add(1_000_000);
                driven
                    .get_mut(&replica()?)
                    .unwrap()
                    .handle(Event::Tick(Time::from_millis(now)));
            }
            "propose" | "change" | "leave" | "retire" | "handOver" => {
                let leader = driven.get_mut(&replica()?).unwrap();
                lead(leader, action, step, path, at)?;
            }
            "found" => {
                let founder = driven.get_mut(&replica()?).unwrap();
                let out = founder.core.found(voters.clone());
                founder.carry(out.map_err(|error| parted(path, at, &error))?);
            }
            "seed" => driven
                .get_mut(&replica()?)
                .unwrap()
                .seed(voters.clone(), Recall::Founding),
            "sprout" => driven
                .get_mut(&replica()?)
                .unwrap()
                .seed(voters.clone(), Recall::Whole),
            "relapse" | "damage" | "wipe" | "crash" | "crashApplied" => {
                let who = replica()?;
                let after = &models(step)?[&name(who)];
                driven.get_mut(&who).unwrap().stop(action, after);
            }
            "loosen" => driven.get_mut(&replica()?).unwrap().keep(Keeping::Loose),
            "tighten" => driven.get_mut(&replica()?).unwrap().keep(Keeping::Synced),
            "sync" => driven.get_mut(&replica()?).unwrap().sync(),
            "deliver" => {
                let (from, to, message) = message(step)?;
                let reader = driven.get_mut(&to).unwrap();
                reader.state = snapshot_state(step)?;
                reader.handle(Event::Received { from, message });
                reader.state = None;
            }
            "compact" => {
                // `progress` compacts all its replica knows committed,
                // without a choice to record: the model's new base is it.
                let who = replica()?;
                let upto = Index::new(models(step)?[&name(who)].base);
                let compacting = driven.get_mut(&who).unwrap();
                let out = compacting.core.compact(upto);
                compacting.carry(out.map_err(|error| parted(path, at, &error))?);
            }
            // The network carries the model's messages, so a leader's sends
            // and a follower's acknowledgements change no core; the states
            // compared below check what they rest on.
            // The code's clock is its own, which the replayer moves on only
            // when a model's replica stops waiting, past any deadline.
            "sendAppend" | "sendPiece" | "sendSnapshot" | "ack" | "ackUpTo" | "inquire"
            | "pass" => {}
            "advanceCommit" => {
                // `progress` commits as far as it may, without a choice
                // to record: what the model commits is its new commit.
                let who = replica()?;
                let n = models(step)?[&name(who)].commit;
                let commit = driven[&who].core.commit().get();
                if commit < n {
                    return Err(Fault::Parted(format!(
                        "{}: step {at}: the model commits {n}, the code only {commit}",
                        path.display()
                    )));
                }
            }
            other => {
                return Err(Fault::Parted(format!(
                    "{}: step {at}: an action {other}",
                    path.display()
                )));
            }
        }
        for (name, model) in models(step)? {
            if let Some(difference) = driven.get_mut(&id(&name)).unwrap().differs(&model) {
                return Err(Fault::Parted(format!(
                    "{}: step {at} ({action}): {name}: {difference}",
                    path.display()
                )));
            }
        }
    }
    Ok(())
}

/// Brings the code to where `m4`'s `ledInit` starts, by the steps of
/// `blankCommitted`: n1 and n2 stop waiting, n2 would vote for n1, n1
/// leads term 1 with n2's vote and commits its blank entry with n2.
/// Returns the time it read.
fn lead_first(driven: &mut BTreeMap<NodeId, Driven>, voters: BTreeSet<NodeId>) -> u64 {
    let (n1, n2) = (NodeId::new(1), NodeId::new(2));
    let term = Term::new(1);
    let now = 1_000_000;
    let founder = driven.get_mut(&n1).unwrap();
    let step = founder.core.found(voters).unwrap();
    founder.carry(step);
    let first = founder.core.entry(Index::new(1)).unwrap().clone();
    let last = Position::new(Index::new(1), Term::ZERO);
    let mut at = |to: NodeId, event: Event| driven.get_mut(&to).unwrap().handle(event);
    at(n1, Event::Tick(Time::from_millis(now)));
    at(n2, Event::Tick(Time::from_millis(now)));
    at(
        n2,
        Event::Received {
            from: n1,
            message: Message::PreVote(Ask::new(term, last, Plea::Found(None), Incarnation::new(0))),
        },
    );
    at(
        n1,
        Event::Received {
            from: n2,
            message: Message::PreVoted {
                term,
                verdict: Verdict::Granted(Disk::Kept),
                incarnation: Incarnation::new(0),
                asked: Incarnation::new(0),
            },
        },
    );
    at(
        n2,
        Event::Received {
            from: n1,
            message: Message::RequestVote(Ask::new(
                term,
                last,
                Plea::Found(Some(Incarnation::new(0))),
                Incarnation::new(0),
            )),
        },
    );
    at(
        n1,
        Event::Received {
            from: n2,
            message: Message::Vote {
                term,
                verdict: Verdict::Granted(Disk::Kept),
                testimony: Vec::new(),
                asked: Incarnation::new(0),
            },
        },
    );
    let entries = vec![first, Entry::new(term, Payload::Blank)];
    at(
        n2,
        Event::Received {
            from: n1,
            message: Message::Append(Append::new(term, Position::ORIGIN, entries, Index::ZERO)),
        },
    );
    for replica in [n1, n2] {
        driven.get_mut(&replica).unwrap().sync();
    }
    driven.get_mut(&n1).unwrap().handle(Event::Received {
        from: n2,
        message: Message::Ack {
            term,
            answer: Answer::Holds(Index::new(2)),
            stamp: Some(Time::from_millis(0)),
            incarnation: Incarnation::new(0),
            voice: Voice::Counts,
        },
    });
    now
}

/// Has n1 send `to` what follows `after` in its log, in the incarnation
/// it knows of, and hear that `to` has it on its disk.
fn replicate(
    driven: &mut BTreeMap<NodeId, Driven>,
    to: NodeId,
    after: u64,
    incarnation: Option<Incarnation>,
) {
    let n1 = NodeId::new(1);
    let core = &driven[&n1].core;
    let term = core.term();
    let prev = core.log.position(Index::new(after)).unwrap();
    let entries = core.log.after(prev.index()).to_vec();
    let append = Append::new(term, prev, entries, core.commit()).addressed(incarnation);
    let holds = append.last();
    let follower = driven.get_mut(&to).unwrap();
    follower.handle(Event::Received {
        from: n1,
        message: Message::Append(append),
    });
    follower.sync();
    driven.get_mut(&n1).unwrap().handle(Event::Received {
        from: to,
        message: Message::Ack {
            term,
            answer: Answer::Holds(holds),
            stamp: Some(Time::from_millis(0)),
            incarnation: Incarnation::new(0),
            voice: Voice::Counts,
        },
    });
}

/// Brings the code from where `ledInit` starts to where `leftInit` does,
/// by the steps of `twoCommitted`: n1, n3 and n4 commit the joint entry
/// of n1 and n4 as the voters, and n1 and n4 the entry of the two alone.
fn leave_two(driven: &mut BTreeMap<NodeId, Driven>) {
    let (n1, n3, n4) = (NodeId::new(1), NodeId::new(3), NodeId::new(4));
    let two = BTreeSet::from([n1, n4]);
    let change = |core: &mut Core| core.change(two, BTreeSet::new()).unwrap().1;
    driven.get_mut(&n1).unwrap().lead(change);
    replicate(driven, n3, 0, None);
    replicate(driven, n4, 0, None);
    driven.get_mut(&n1).unwrap().lead(Core::settle);
    replicate(driven, n4, 3, Some(Incarnation::new(0)));
}

#[test]
fn the_code_follows_the_models_runs() {
    let default = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../specs/raft/traces");
    let paths = oleaph_itf::traces("OLEAPH_CFT_TRACES", &default).expect("the traces");
    assert!(!paths.is_empty(), "no traces in {}", default.display());
    for path in paths {
        replay(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    }
}

#[test]
fn names_are_the_models() {
    assert_eq!(name(id("n3")), "n3", "a replica's name round trips");
}
