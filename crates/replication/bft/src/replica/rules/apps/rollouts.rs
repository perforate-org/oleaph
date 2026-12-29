//! New versions of a shard's apps on their way to everybody, some people
//! first (`specs/rollout/ledgers.qnt`).
//!
//! A crash fault tolerant shard goes by what the meta shard records. A
//! Byzantine fault tolerant one takes no such word: a controller signs the
//! [`Plan`](oleaph_rollout::Plan) once and tells each shard of the space, and
//! each ledger decides for itself from then on. What no ledger can know, its
//! members say, each in a [`Report`] that it signs: whether the version fails
//! people, and how far the other shards are. The ledger acts on what one more
//! member than may lie says, so that an honest one is among them.
//!
//! - It takes the next step once the time of this one is over by its own clock
//!   and enough members found that every other shard has this step too, and
//!   that nothing speaks against the next.
//! - It stops the version once enough members say that it fails, or that
//!   another shard stopped it. The latter counts also after everybody got it
//!   here, and the shard then goes back to the version of before. So all come
//!   to the same, though each decides alone.
//!
//! The record of a rollout stays once it is over, until another begins: the
//! members of the other shards ask for it, and it says which turn was the
//! last.

use std::collections::{BTreeMap, BTreeSet};
use std::io;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_cohort::{Cohort, Share};
use oleaph_consensus::NodeId;
use oleaph_rollout::{Next, Pace, Phase, Rollout, Underway};
use oleaph_storage::{
    AppName, Candidate, Deadline, Editions, FieldedState, Install, Revision, Steer,
};

use super::super::Disallowed;
use crate::committee::{Committee, Domain, Endorsement, Vouchers};
use crate::rejection::Rejection;
use crate::wire::{put_count, put_node, read_count, read_node};

/// What a member's signature on a report is over, after the domain.
const REPORT: &[u8] = b"oleaph-rollout report";

/// What a member of a shard's committee finds of a version on its way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Finding {
    /// It may take the step after the one of this number: every other shard
    /// has that one, and nothing speaks against the next.
    Onward(u8),
    /// It fails more people than the version before.
    Failing,
    /// Another shard stopped it.
    Stopped,
}

const ONWARD: u8 = 0;
const FAILING: u8 = 1;
const ELSEWHERE: u8 = 2;

/// What a member of a shard's committee reports of a version of an app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    app: AppName,
    turn: u64,
    finding: Finding,
}

impl Report {
    /// That the member finds `finding` of the version of `app` of the number
    /// `turn`.
    #[must_use]
    pub const fn new(app: AppName, turn: u64, finding: Finding) -> Self {
        Self { app, turn, finding }
    }

    /// `bytes(app) | turn u64 | finding`, the last `0 | nth u8`, `1` or `2`.
    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        // An app's name is far shorter than a length counts.
        let _named = put_bytes(&mut out, self.app.as_str().as_bytes());
        out.extend_from_slice(&self.turn.to_le_bytes());
        match self.finding {
            Finding::Onward(nth) => out.extend([ONWARD, nth]),
            Finding::Failing => out.push(FAILING),
            Finding::Stopped => out.push(ELSEWHERE),
        }
        out
    }

    /// Reads what [`Report::encode`] wrote, all of `bytes`.
    fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let report = Self {
            app: named(&mut reader)?,
            turn: reader.read()?,
            finding: match reader.read::<u8>()? {
                ONWARD => Finding::Onward(reader.read()?),
                FAILING => Finding::Failing,
                ELSEWHERE => Finding::Stopped,
                other => return Err(DecodeError::Tag(other)),
            },
        };
        reader.finish()?;
        Ok(report)
    }

    /// What a member signs in `domain` to report `report`, as it encodes.
    pub(crate) fn statement(report: &[u8], domain: Domain) -> Vec<u8> {
        [domain.as_bytes().as_slice(), REPORT, report].concat()
    }

    /// Who made `report`, as it encodes, if `by` is the signature of a member of
    /// the committee of `vouchers` on it.
    pub(crate) fn made_by(
        report: &[u8],
        by: &Endorsement,
        vouchers: &Vouchers,
    ) -> Result<NodeId, Rejection> {
        let statement = Self::statement(report, vouchers.domain());
        let committee = vouchers.committee();
        committee.check(by.signer(), &statement, by.signature())?;
        Ok(by.signer())
    }
}

/// The name of an app, off the front of `reader`.
fn named(reader: &mut Reader<'_>) -> Result<AppName, DecodeError> {
    let name = std::str::from_utf8(reader.bytes()?).map_err(|_| DecodeError::Invalid)?;
    name.parse().map_err(|_| DecodeError::Invalid)
}

/// Who found what of a version on its way.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Said {
    /// That it may go on from the step that it is at.
    onward: BTreeSet<NodeId>,
    /// That it fails.
    failing: BTreeSet<NodeId>,
    /// That another shard stopped it.
    stopped: BTreeSet<NodeId>,
}

impl Said {
    /// Whether an honest member of `committee` is among `these`.
    fn is_enough<'a>(committee: &Committee, these: impl IntoIterator<Item = &'a NodeId>) -> bool {
        let these: BTreeSet<&NodeId> = these.into_iter().collect();
        let of_them = committee.members().filter(|member| these.contains(member));
        of_them.count() > committee.faults()
    }

    /// Whether the version is to be stopped.
    fn stops(&self, committee: &Committee) -> bool {
        Self::is_enough(committee, self.failing.union(&self.stopped))
    }

    /// Whether the version may go on from the step that it is at.
    fn goes_on(&self, committee: &Committee) -> bool {
        Self::is_enough(committee, &self.onward)
    }

    /// Forgets who found that it may go on from a step, which it is past.
    fn forget_the_step(&mut self) {
        self.onward.clear();
    }

    /// Those that a finding of `finding` counts among.
    const fn of(&mut self, finding: Finding) -> &mut BTreeSet<NodeId> {
        match finding {
            Finding::Onward(_) => &mut self.onward,
            Finding::Failing => &mut self.failing,
            Finding::Stopped => &mut self.stopped,
        }
    }

    /// Appends `(count u32 | member u64*)` for each.
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        for these in [&self.onward, &self.failing, &self.stopped] {
            put_count(out, these.len())?;
            for member in these {
                put_node(out, *member)?;
            }
        }
        Ok(())
    }

    /// Reads what [`Said::encode`] wrote off the front of `reader`.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            onward: read_nodes(reader)?,
            failing: read_nodes(reader)?,
            stopped: read_nodes(reader)?,
        })
    }
}

/// Reads `count u32 | member u64*`, the members in order, each once.
fn read_nodes(reader: &mut Reader<'_>) -> Result<BTreeSet<NodeId>, DecodeError> {
    let mut nodes = BTreeSet::new();
    for _ in 0..read_count(reader)? {
        let node = read_node(reader)?;
        if nodes.last().is_some_and(|last| *last >= node) {
            return Err(DecodeError::Invalid);
        }
        let _new = nodes.insert(node);
    }
    Ok(nodes)
}

/// A rollout, and what the members found of it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Tracked {
    rollout: Rollout,
    said: Said,
}

impl Tracked {
    /// Takes the step after `nth` at `now`: the versions of the app, which
    /// were `editions`, from then on.
    ///
    /// # Errors
    ///
    /// When it is at another step, or on its way no more.
    fn go_on(
        &mut self,
        mut editions: Editions,
        nth: u8,
        now: Deadline,
    ) -> Result<Editions, Disallowed> {
        let next = self.rollout.go_on(nth, now);
        let next = next.map_err(|_stale| overtaken())?;
        // What they found of a step says nothing of the next. That it fails is
        // as true there, but not once everybody has it.
        self.said.forget_the_step();
        let share = match next {
            Next::Some(share) => share,
            Next::Everybody => {
                self.said = Said::default();
                Share::EVERYBODY
            }
        };
        let _wider = editions.widen(share);
        Ok(editions)
    }

    /// Stops it: the versions of the app, which were `editions`, from then on.
    /// One that everybody has makes room for the version of before, unless
    /// another was chosen since.
    fn stop(&mut self, mut editions: Editions) -> Editions {
        self.said = Said::default();
        match self.rollout.stop() {
            Phase::Underway(_) => {
                let _stopped = editions.stop();
            }
            Phase::Through if editions.live() == self.rollout.version() => {
                if let Some(before) = editions.before().first().copied() {
                    let _back = editions.switch(before);
                }
            }
            Phase::Through | Phase::Stopped => {}
        }
        editions
    }

    /// What the members of `committee` have the ledger do with it at `now`:
    /// the versions of the app, which are `editions`, from then on, if they
    /// change.
    fn act(
        &mut self,
        editions: &Editions,
        committee: &Committee,
        now: Deadline,
    ) -> Option<Editions> {
        let due = self.due(committee)?;
        if due > now {
            return None;
        }
        if self.said.stops(committee) {
            return Some(self.stop(editions.clone()));
        }
        let Phase::Underway(underway) = self.rollout.phase() else {
            return None;
        };
        let nth = underway.nth();
        self.go_on(editions.clone(), nth, now).ok()
    }

    /// From when on the ledger has something to do with it, by what the
    /// members of `committee` said: `None` while it has not.
    fn due(&self, committee: &Committee) -> Option<Deadline> {
        if self.said.stops(committee) {
            return Some(Deadline::ZERO);
        }
        let Phase::Underway(underway) = self.rollout.phase() else {
            return None;
        };
        underway.over().filter(|_| self.said.goes_on(committee))
    }

    /// Counts what `member` found.
    ///
    /// # Errors
    ///
    /// Why it does not count.
    fn hear(&mut self, member: NodeId, finding: Finding) -> Result<(), Disallowed> {
        let counts = match (self.rollout.phase(), finding) {
            (Phase::Underway(underway), Finding::Onward(nth)) => underway.nth() == nth,
            (Phase::Underway(_), Finding::Failing | Finding::Stopped)
            | (Phase::Through, Finding::Stopped) => true,
            (Phase::Through | Phase::Stopped, _) => false,
        };
        if !counts {
            return Err(overtaken());
        }
        if self.said.of(finding).insert(member) {
            Ok(())
        } else {
            Err(Disallowed::new("the member reported that already"))
        }
    }
}

/// What someone is told who names a version, or a step of it, that is past.
fn overtaken() -> Disallowed {
    Disallowed::new("that version is on its way no more, or at another step")
}

/// The versions of `app` that `kv` keeps.
fn editions<'kv>(kv: &'kv FieldedState, app: &AppName) -> Option<&'kv Editions> {
    kv.apps()
        .find(|(name, _)| *name == app)
        .map(|(_, editions)| editions)
}

/// The install by which `app`, which is set up, has `editions` from then on. A
/// shard that keeps the bodies is at no revision of any record.
fn has(app: AppName, editions: Editions) -> Install {
    let revision = Revision::default();
    Install::Setup {
        revision,
        app,
        editions,
    }
}

/// The last rollout of each app of a shard that had one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Rollouts(BTreeMap<AppName, Tracked>);

impl Rollouts {
    /// None.
    pub(super) const fn new() -> Self {
        Self(BTreeMap::new())
    }

    /// The last one of `app`.
    pub(crate) fn of(&self, app: &AppName) -> Option<&Rollout> {
        self.0.get(app).map(|tracked| &tracked.rollout)
    }

    /// Every one.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&AppName, &Rollout)> {
        self.0.iter().map(|(app, tracked)| (app, &tracked.rollout))
    }

    /// Whether `member` made `report`, by the heights the ledger applied.
    pub(crate) fn knows(&self, member: NodeId, report: &Report) -> bool {
        self.0.get(&report.app).is_some_and(|tracked| {
            let mut said = tracked.said.clone();
            tracked.rollout.turn() == report.turn && said.of(report.finding).contains(&member)
        })
    }

    /// What the shard applies for `steer`, which a controller says at `now` of
    /// `app` on `kv`: an install of the versions it has from then on. One that
    /// changes none of them comes to the versions it has.
    ///
    /// # Errors
    ///
    /// Why nothing comes of it. Nothing changed then.
    pub(super) fn steer(
        &mut self,
        kv: &FieldedState,
        (app, steer): (AppName, Steer),
        now: Deadline,
    ) -> Result<Install, Disallowed> {
        let mut editions = editions(kv, &app)
            .cloned()
            .ok_or_else(|| Disallowed::new(format_args!("no app {app} is installed")))?;
        let editions = match steer {
            Steer::Begin { turn, digest, plan } => {
                if self.of(&app).is_some_and(|last| last.turn() >= turn) {
                    return Err(Disallowed::new(
                        "the app had a version of that turn, or later",
                    ));
                }
                if !editions.roles().any(|(_, kept)| kept == digest) {
                    return Err(Disallowed::new("the app keeps no such version"));
                }
                let underway =
                    Underway::new(plan, now).ok_or_else(|| Disallowed::new("a plan has steps"))?;
                let cohort = Cohort::new(turn, underway.step().share());
                if !editions.begin(Candidate::new(digest, cohort)) {
                    return Err(Disallowed::new("everybody has that version already"));
                }
                let rollout = Rollout::new(turn, digest, underway);
                let said = Said::default();
                let _last = self.0.insert(app.clone(), Tracked { rollout, said });
                editions
            }
            Steer::Next { turn, nth } => self.at(&app, turn)?.go_on(editions, nth, now)?,
            Steer::Hold(turn) => self.pace(&app, turn, Pace::Held).map(|()| editions)?,
            Steer::Resume(turn) => self.pace(&app, turn, Pace::Going).map(|()| editions)?,
            Steer::Stop(turn) => {
                let tracked = self.at(&app, turn)?;
                if !matches!(tracked.rollout.phase(), Phase::Underway(_)) {
                    return Err(overtaken());
                }
                tracked.stop(editions)
            }
            other => {
                return Err(Disallowed::new(format_args!(
                    "nothing is known to come of {other:?}"
                )));
            }
        };
        Ok(has(app, editions))
    }

    /// The one of `app`, if its turn is `turn`.
    fn at(&mut self, app: &AppName, turn: u64) -> Result<&mut Tracked, Disallowed> {
        let tracked = self.0.get_mut(app);
        tracked
            .filter(|tracked| tracked.rollout.turn() == turn)
            .ok_or_else(overtaken)
    }

    /// Has the one of `app` go on by itself, or not.
    fn pace(&mut self, app: &AppName, turn: u64, pace: Pace) -> Result<(), Disallowed> {
        let paced = self.at(app, turn)?.rollout.pace(pace);
        paced.map_err(|_stale| overtaken())
    }

    /// Counts `report`, a [`Report`] as it encodes, which `member` signed.
    ///
    /// # Errors
    ///
    /// Why it does not count. Nothing changed then.
    pub(super) fn hear(&mut self, member: NodeId, report: &[u8]) -> Result<(), Disallowed> {
        let report = Report::decode(report).map_err(|_| Disallowed::new("not a report"))?;
        self.at(&report.app, report.turn)?
            .hear(member, report.finding)
    }

    /// What the shard applies at `now` for what the members of `committee`
    /// said of the apps of `kv`.
    pub(super) fn act(
        &mut self,
        kv: &FieldedState,
        committee: &Committee,
        now: Deadline,
    ) -> Vec<Install> {
        let acted = self.0.iter_mut().filter_map(|(app, tracked)| {
            let editions = tracked.act(editions(kv, app)?, committee, now)?;
            Some(has(app.clone(), editions))
        });
        acted.collect()
    }

    /// The first moment that [`Rollouts::act`] comes to something.
    pub(super) fn due(&self, committee: &Committee) -> Option<Deadline> {
        self.0
            .values()
            .filter_map(|tracked| tracked.due(committee))
            .min()
    }

    /// Ends each that a controller ended by another version for everybody, as
    /// `kv` has it, and forgets those of apps that are there no more.
    pub(super) fn installed(&mut self, kv: &FieldedState) {
        self.0.retain(|app, tracked| {
            let Some(editions) = editions(kv, app) else {
                return false;
            };
            let turn = editions.candidate().map(|had| had.cohort().turn());
            let is_there = turn == Some(tracked.rollout.turn());
            if matches!(tracked.rollout.phase(), Phase::Underway(_)) && !is_there {
                let _was = tracked.rollout.stop();
                tracked.said = Said::default();
            }
            true
        });
    }

    /// Appends `count u32 | (bytes(app) | rollout | said)*`.
    ///
    /// # Errors
    ///
    /// When there are more than a `u32` counts.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_count(out, self.0.len())?;
        for (app, tracked) in &self.0 {
            put_bytes(out, app.as_str().as_bytes())?;
            tracked.rollout.encode(out);
            tracked.said.encode(out)?;
        }
        Ok(())
    }

    /// Reads what [`Rollouts::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it does not decode, or the apps are out of order.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut rollouts = BTreeMap::new();
        for _ in 0..read_count(reader)? {
            let app = named(reader)?;
            if rollouts
                .last_key_value()
                .is_some_and(|(last, _)| *last >= app)
            {
                return Err(DecodeError::Invalid);
            }
            let tracked = Tracked {
                rollout: Rollout::decode(reader)?,
                said: Said::decode(reader)?,
            };
            let _none = rollouts.insert(app, tracked);
        }
        Ok(Self(rollouts))
    }
}

#[cfg(test)]
mod tests;
