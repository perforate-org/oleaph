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
//!   here, and the shard then goes back to the version that the rollout set out
//!   from. So all come to the same, though each decides alone.
//! - A controller may put the next version on its way before this one is over,
//!   and names the version that it sets out from. A shard that went on with this
//!   one meanwhile takes everybody back to that first, or on to it.
//! - The app writes its data in the format of before all that while, which both
//!   versions read. It goes on to the newest that the version knows once enough
//!   members say that every other shard gave the version to everybody: no shard
//!   can stop it any more then.
//!
//! The record of a rollout stays once it is over, until another begins: the
//! members of the other shards ask for it, and it says which turn was the
//! last.

use std::collections::{BTreeMap, BTreeSet};
use std::io;

use oleaph_changes::{Change, Verdict};
use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_cohort::{Cohort, Share};
use oleaph_consensus::NodeId;
use oleaph_rollout::{Next, Pace, Phase, Rollout, Underway};
use oleaph_storage::{
    Abort, AppName, Candidate, Deadline, Digest, Edition, Editions, Install, Revision, Steer,
};

use super::super::super::Disallowed;
use super::{Done, Lineups};
use crate::committee::{Committee, Domain};
use crate::replica::rules::shared::Tenant;
use crate::wire::{put_count, put_node, read_count, read_node};

pub(crate) mod housed;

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
    /// Everybody has it here, and in every other shard too.
    Everywhere,
}

const ONWARD: u8 = 0;
const FAILING: u8 = 1;
const ELSEWHERE: u8 = 2;
const EVERYWHERE: u8 = 3;

const OF_SHARD: u8 = 0;
const OF_SPACE: u8 = 1;

/// What a member of a shard's committee reports of a version of an app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    space: Option<Tenant>,
    app: AppName,
    turn: u64,
    finding: Finding,
}

impl Report {
    /// That the member finds `finding` of the version of `app` of the number
    /// `turn`.
    #[must_use]
    pub const fn new(app: AppName, turn: u64, finding: Finding) -> Self {
        Self {
            space: None,
            app,
            turn,
            finding,
        }
    }

    /// The same, of an app of `space`, which shares the shard, if it is one's.
    #[must_use]
    pub fn of(self, space: Option<Tenant>) -> Self {
        Self { space, ..self }
    }

    /// The space whose app it is of, if spaces share the shard.
    pub(crate) const fn space(&self) -> Option<Tenant> {
        self.space
    }

    /// `(0 | 1 space u64) | bytes(app) | turn u64 | finding`, the last
    /// `0 | nth u8`, `1`, `2` or `3`.
    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match self.space {
            None => out.push(OF_SHARD),
            Some(space) => {
                out.push(OF_SPACE);
                out.extend_from_slice(&space.get().to_le_bytes());
            }
        }
        // An app's name is far shorter than a length counts.
        let _named = put_bytes(&mut out, self.app.as_str().as_bytes());
        out.extend_from_slice(&self.turn.to_le_bytes());
        match self.finding {
            Finding::Onward(nth) => out.extend([ONWARD, nth]),
            Finding::Failing => out.push(FAILING),
            Finding::Stopped => out.push(ELSEWHERE),
            Finding::Everywhere => out.push(EVERYWHERE),
        }
        out
    }

    /// Reads what [`Report::encode`] wrote, all of `bytes`.
    pub(crate) fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let report = Self {
            space: match reader.read::<u8>()? {
                OF_SHARD => None,
                OF_SPACE => Some(Tenant::new(reader.read()?)),
                other => return Err(DecodeError::Tag(other)),
            },
            app: named(&mut reader)?,
            turn: reader.read()?,
            finding: match reader.read::<u8>()? {
                ONWARD => Finding::Onward(reader.read()?),
                FAILING => Finding::Failing,
                ELSEWHERE => Finding::Stopped,
                EVERYWHERE => Finding::Everywhere,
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
    /// That everybody has it in every shard.
    everywhere: BTreeSet<NodeId>,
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

    /// Why it is to be stopped, as most of those say who have it stopped.
    fn why_it_stops(&self) -> Verdict {
        if self.failing.len() >= self.stopped.len() {
            Verdict::Failing
        } else {
            Verdict::Elsewhere
        }
    }

    /// Whether the version may go on from the step that it is at.
    fn goes_on(&self, committee: &Committee) -> bool {
        Self::is_enough(committee, &self.onward)
    }

    /// Whether everybody has the version in every shard.
    fn is_everywhere(&self, committee: &Committee) -> bool {
        Self::is_enough(committee, &self.everywhere)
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
            Finding::Everywhere => &mut self.everywhere,
        }
    }

    /// Appends `(count u32 | member u64*)` for each.
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        for these in [&self.onward, &self.failing, &self.stopped, &self.everywhere] {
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
            everywhere: read_nodes(reader)?,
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

/// Whether another shard may still have a version go back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outlook {
    /// As far as this shard knows.
    Open,
    /// No: every shard gave it to everybody.
    Settled,
}

const OPEN: u8 = 0;
const SETTLED: u8 = 1;

impl Outlook {
    const fn tag(self) -> u8 {
        match self {
            Self::Open => OPEN,
            Self::Settled => SETTLED,
        }
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read()? {
            OPEN => Ok(Self::Open),
            SETTLED => Ok(Self::Settled),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// What a shard does with an app for what its members said of a version.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Deed {
    /// The app has these versions from then on, by the step if one was taken.
    Has(Editions, Option<Box<(Done, Verdict)>>),
    /// The app writes its data in the newest format that its version of this
    /// digest knows.
    Writes(Digest),
}

/// What a shard does with a version on its way for what its members said of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Act {
    app: AppName,
    deed: Deed,
}

impl Act {
    /// The app.
    pub(crate) const fn app(&self) -> &AppName {
        &self.app
    }

    /// The step that a version of the app takes, and what the members found, if
    /// it takes one.
    pub(crate) fn step(&self) -> Option<(Done, Verdict)> {
        match &self.deed {
            Deed::Has(_, step) => step.as_deref().cloned(),
            Deed::Writes(_) => None,
        }
    }

    /// The install that does it.
    pub(crate) fn into_install(self) -> Install {
        let Self { app, deed } = self;
        match deed {
            Deed::Has(editions, _) => has(app, editions),
            Deed::Writes(with) => Install::Format { app, with },
        }
    }
}

/// A rollout, and what the members found of it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Tracked {
    rollout: Rollout,
    said: Said,
    outlook: Outlook,
}

impl Tracked {
    /// `rollout`, which sets out.
    fn new(rollout: Rollout) -> Self {
        Self {
            rollout,
            said: Said::default(),
            outlook: Outlook::Open,
        }
    }

    /// Takes the step after `nth` at `now`: the versions of the app, which
    /// were `editions`, from then on, and the step.
    ///
    /// # Errors
    ///
    /// When it is at another step, or on its way no more.
    fn go_on(
        &mut self,
        mut editions: Editions,
        nth: u8,
        now: Deadline,
    ) -> Result<(Editions, Done), Disallowed> {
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
        Ok((editions, (Change::Shared(share), self.rollout.version())))
    }

    /// Stops it: the versions of the app, which were `editions`, from then on,
    /// and that some or all got it, if they did. One that everybody has makes room for the version that it set out from,
    /// unless another was chosen since.
    fn stop(&mut self, mut editions: Editions) -> (Editions, Option<Done>) {
        self.said = Said::default();
        let version = self.rollout.version();
        let is_stopped = match self.rollout.stop() {
            Phase::Underway(_) => editions.stop(),
            Phase::Through if editions.live() == version => editions.switch(self.rollout.base()),
            Phase::Through | Phase::Stopped => false,
        };
        let step = is_stopped.then_some((Change::Stopped, version));
        (editions, step)
    }

    /// Whether a shard that gives everybody the version `live` may give them
    /// `base` instead, for the next one to set out from: this one is not over in
    /// every shard, and `base` is where it ends, or began. Not where a controller
    /// chose `live` since.
    fn turns_to(&self, live: Digest, base: Digest) -> bool {
        match (self.rollout.phase(), self.outlook) {
            (Phase::Underway(_), _) => base == self.rollout.version(),
            (Phase::Through, Outlook::Open) => {
                (live, base) == (self.rollout.version(), self.rollout.base())
            }
            (Phase::Through, Outlook::Settled) | (Phase::Stopped, _) => false,
        }
    }

    /// What the members of `committee` have the ledger do with it at `now`,
    /// where the versions of the app are `editions`, if anything.
    fn act(&mut self, editions: &Editions, committee: &Committee, now: Deadline) -> Option<Deed> {
        let due = self.due(committee)?;
        if due > now {
            return None;
        }
        if self.said.stops(committee) {
            let why = self.said.why_it_stops();
            let (stopped, step) = self.stop(editions.clone());
            return Some(Deed::Has(stopped, step.map(|step| Box::new((step, why)))));
        }
        let Phase::Underway(underway) = self.rollout.phase() else {
            self.outlook = Outlook::Settled;
            self.said = Said::default();
            // Another that a controller chose since goes on as that says.
            let version = self.rollout.version();
            return (editions.live() == version).then_some(Deed::Writes(version));
        };
        let nth = underway.nth();
        let (wider, step) = self.go_on(editions.clone(), nth, now).ok()?;
        Some(Deed::Has(wider, Some(Box::new((step, Verdict::Onward)))))
    }

    /// From when on the ledger has something to do with it, by what the
    /// members of `committee` said: `None` while it has not.
    fn due(&self, committee: &Committee) -> Option<Deadline> {
        if self.said.stops(committee) {
            return Some(Deadline::ZERO);
        }
        match self.rollout.phase() {
            Phase::Underway(underway) => underway.over().filter(|_| self.said.goes_on(committee)),
            Phase::Through => self.said.is_everywhere(committee).then_some(Deadline::ZERO),
            Phase::Stopped => None,
        }
    }

    /// Counts what `member` found.
    ///
    /// # Errors
    ///
    /// Why it does not count.
    fn hear(&mut self, member: NodeId, finding: Finding) -> Result<(), Disallowed> {
        let counts = match (self.rollout.phase(), finding) {
            (Phase::Underway(underway), Finding::Onward(nth)) => underway.nth() == nth,
            (Phase::Underway(_), Finding::Failing | Finding::Stopped) => true,
            (Phase::Through, Finding::Stopped | Finding::Everywhere) => {
                self.outlook == Outlook::Open
            }
            (Phase::Underway(_), Finding::Everywhere) | (Phase::Through | Phase::Stopped, _) => {
                false
            }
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

/// What someone is told whose version cannot run beside the one that the
/// others get, for `why`.
fn ill_fitting(why: Abort) -> Disallowed {
    if let Abort::Parting(format) = why {
        return Disallowed::new(format_args!(
            "this version cannot write format {format}, which the version that runs reads: nobody \
             can get it before everybody does"
        ));
    }
    Disallowed::new(why)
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
    pub(crate) const fn new() -> Self {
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

    /// Whether `member` made `report`, by the heights the ledger applied, or
    /// enough others did that say that the version is everywhere.
    pub(crate) fn knows(&self, member: NodeId, report: &Report) -> bool {
        self.0.get(&report.app).is_some_and(|tracked| {
            let mut said = tracked.said.clone();
            let is_known =
                report.finding == Finding::Everywhere && tracked.outlook == Outlook::Settled;
            let is_said = is_known || said.of(report.finding).contains(&member);
            tracked.rollout.turn() == report.turn && is_said
        })
    }

    /// What the shard applies for `steer`, which a controller says at `now` of
    /// `app` on `kv`: an install of the versions it has from then on, and the
    /// steps that versions of it take. One that changes none of them comes to the
    /// versions it has.
    ///
    /// # Errors
    ///
    /// Why nothing comes of it. Nothing changed then.
    pub(crate) fn steer(
        &mut self,
        apps: Lineups<'_>,
        (app, steer): (AppName, Steer),
        now: Deadline,
    ) -> Result<(Install, Vec<Done>), Disallowed> {
        let mut editions = apps
            .of(&app)
            .cloned()
            .ok_or_else(|| Disallowed::new(format_args!("no app {app} is installed")))?;
        let (editions, steps) = match steer {
            Steer::Begin {
                turn,
                digest,
                base,
                plan,
            } => {
                if self.of(&app).is_some_and(|last| last.turn() >= turn) {
                    return Err(Disallowed::new(
                        "the app had a version of that turn, or later",
                    ));
                }
                if !editions.roles().any(|(_, kept)| kept == digest) {
                    return Err(Disallowed::new("the app keeps no such version"));
                }
                let back = self.sets_out_from(apps, (&app, base), &mut editions)?;
                let underway =
                    Underway::new(plan, now).ok_or_else(|| Disallowed::new("a plan has steps"))?;
                let share = underway.step().share();
                let cohort = Cohort::new(turn, share);
                apps.fits_beside(&app, digest).map_err(ill_fitting)?;
                if !editions.begin(Candidate::new(digest, cohort)) {
                    return Err(Disallowed::new("everybody has that version already"));
                }
                let rollout = Rollout::new(turn, (digest, base), underway);
                let _last = self.0.insert(app.clone(), Tracked::new(rollout));
                let begun = (Change::Shared(share), digest);
                (editions, back.into_iter().chain([begun]).collect())
            }
            Steer::Next { turn, nth } => {
                let (editions, step) = self.at(&app, turn)?.go_on(editions, nth, now)?;
                (editions, vec![step])
            }
            Steer::Hold(turn) => (editions, self.pace(&app, turn, Pace::Held)?),
            Steer::Resume(turn) => (editions, self.pace(&app, turn, Pace::Going)?),
            Steer::Stop(turn) => {
                let tracked = self.at(&app, turn)?;
                if !matches!(tracked.rollout.phase(), Phase::Underway(_)) {
                    return Err(overtaken());
                }
                let (editions, step) = tracked.stop(editions);
                (editions, step.into_iter().collect())
            }
            other => {
                return Err(Disallowed::new(format_args!(
                    "nothing is known to come of {other:?}"
                )));
            }
        };
        Ok((has(app, editions), steps))
    }

    /// Has everybody get the version `base` of `app` of `apps`, whose versions were
    /// `editions`, for the next one to set out from: this shard went on with the
    /// one before, and the others did not, or the other way round. Tells that it
    /// switched to `base`, if everybody had another.
    ///
    /// # Errors
    ///
    /// When everybody has another version for another reason, or `base` does not
    /// read what the app keeps.
    fn sets_out_from(
        &self,
        apps: Lineups<'_>,
        (app, base): (&AppName, Digest),
        editions: &mut Editions,
    ) -> Result<Option<Done>, Disallowed> {
        let live = editions.live();
        if live == base {
            return Ok(None);
        }
        let last = self.0.get(app).filter(|last| last.turns_to(live, base));
        if last.is_none() {
            return Err(Disallowed::new(format_args!(
                "everybody has version {} here, and not {}: choose one for everybody first",
                Edition::of(live),
                Edition::of(base)
            )));
        }
        apps.fits_beside(app, base).map_err(Disallowed::new)?;
        if editions.switch(base) {
            Ok(Some((Change::Switched, base)))
        } else {
            Err(Disallowed::new("the app keeps no such version"))
        }
    }

    /// The one of `app`, if its turn is `turn`.
    fn at(&mut self, app: &AppName, turn: u64) -> Result<&mut Tracked, Disallowed> {
        let tracked = self.0.get_mut(app);
        tracked
            .filter(|tracked| tracked.rollout.turn() == turn)
            .ok_or_else(overtaken)
    }

    /// Has the one of `app` go on by itself, or not: the step, unless it did
    /// already.
    fn pace(&mut self, app: &AppName, turn: u64, pace: Pace) -> Result<Vec<Done>, Disallowed> {
        let rollout = &mut self.at(app, turn)?.rollout;
        let before = match rollout.phase() {
            Phase::Underway(underway) => underway.pace(),
            Phase::Through | Phase::Stopped => return Err(overtaken()),
        };
        rollout.pace(pace).map_err(|_stale| overtaken())?;
        let change = match pace {
            Pace::Held => Change::Held,
            Pace::Going => Change::Resumed,
        };
        let step = (before != pace).then(|| (change, rollout.version()));
        Ok(step.into_iter().collect())
    }

    /// Counts `report`, which `member` signed.
    ///
    /// # Errors
    ///
    /// Why it does not count. Nothing changed then.
    pub(crate) fn hear(&mut self, member: NodeId, report: &Report) -> Result<(), Disallowed> {
        self.at(&report.app, report.turn)?
            .hear(member, report.finding)
    }

    /// The same at `now`, where a member is heard that finds that a version may
    /// go on only once its step is over: whatever comes of what is heard can come
    /// at once.
    ///
    /// # Errors
    ///
    /// As [`Rollouts::hear`], and when the step is not over yet.
    pub(crate) fn hear_at(
        &mut self,
        (member, report): (NodeId, &Report),
        now: Deadline,
    ) -> Result<(), Disallowed> {
        let phase = self.of(&report.app).map(Rollout::phase);
        if let (Some(Phase::Underway(underway)), Finding::Onward(nth)) = (phase, report.finding)
            && underway.nth() == nth
            && underway.over().is_none_or(|over| over > now)
        {
            return Err(Disallowed::new("the step is not over yet"));
        }
        self.hear(member, report)
    }

    /// What the shard applies at `now` for what the members of `committee`
    /// said of `apps`.
    pub(crate) fn act(
        &mut self,
        apps: Lineups<'_>,
        committee: &Committee,
        now: Deadline,
    ) -> Vec<Act> {
        let acted = self.0.iter_mut().filter_map(|(app, tracked)| {
            let deed = tracked.act(apps.of(app)?, committee, now)?;
            let app = app.clone();
            Some(Act { app, deed })
        });
        acted.collect()
    }

    /// The first moment that [`Rollouts::act`] comes to something.
    pub(crate) fn due(&self, committee: &Committee) -> Option<Deadline> {
        self.0
            .values()
            .filter_map(|tracked| tracked.due(committee))
            .min()
    }

    /// Ends each that a controller ended by another version for everybody, as
    /// `apps` have it, and forgets those of apps that are there no more.
    pub(crate) fn installed(&mut self, apps: Lineups<'_>) {
        self.0.retain(|app, tracked| {
            let Some(editions) = apps.of(app) else {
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

    /// Appends `count u32 | (bytes(app) | rollout | said | outlook)*`, the last
    /// `1` once the version is everywhere and `0` before.
    ///
    /// # Errors
    ///
    /// When there are more than a `u32` counts.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_count(out, self.0.len())?;
        for (app, tracked) in &self.0 {
            put_bytes(out, app.as_str().as_bytes())?;
            tracked.rollout.encode(out);
            tracked.said.encode(out)?;
            out.push(tracked.outlook.tag());
        }
        Ok(())
    }

    /// Reads what [`Rollouts::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it does not decode, or the apps are out of order.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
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
                outlook: Outlook::decode(reader)?,
            };
            let _none = rollouts.insert(app, tracked);
        }
        Ok(Self(rollouts))
    }
}

#[cfg(test)]
mod tests;
