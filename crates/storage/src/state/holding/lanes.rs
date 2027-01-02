//! Commands applied in several threads, and to the same end as one after
//! another.
//!
//! The keys are parted into lanes, spans side by side, each with about as
//! many of the commands, and each lane applies those whose keys all lie in
//! it, in their order, in a thread of its own. Then the lanes are made one
//! again. How many there are and where they part shows in nothing the state
//! holds, so each replica may choose for itself.
//!
//! Three things keep the outcome the same:
//!
//! - A command's version is its place among them, whatever became of those
//!   before it, and what it forgets and marks goes by its version alone.
//! - A command that names keys of several lanes, or one that such a command
//!   before it names, waits: once the lanes are one again, those that waited
//!   apply in their order. None of them names a key that a command after it
//!   changed.
//! - A command whose outcome depends on more than the keys it names, or on
//!   which versions were made before it, applies alone, after all those before
//!   it and before those after.
//!
//! A call that ran before its turn ([`Tried`]) is known to read some keys and
//! to write others. So each lane looks at those of its own alone, and writes
//! them: the call takes part in several. As what it came to may no longer
//! stand, which shows only in its turn, all are then taken back, for whoever
//! gave them to apply in turn.

use std::borrow::Borrow;
use std::collections::BTreeSet;
use std::num::NonZeroUsize;
use std::ops::Bound;
use std::sync::Arc;

use crate::across::Deadline;
use crate::command::body::Chance;
use crate::command::call::Call;
use crate::command::install::Writers;
use crate::command::kept::Procedures;
use crate::command::kept::usage::charge::OBJECTS;
use crate::command::script::graphing::Graphless;
use crate::command::script::{Op, Script, Watch};
use crate::command::txn::{KeyRange, KvOp, ReadSet, WriteBatch};
use crate::command::{Command, OfKeys};
use crate::group::APPS;
use crate::outcome::Outcome;
use crate::span::{End, Span};
use crate::state::clock::Stamped;
use crate::state::holding::charges::Charges;
use crate::state::holding::trial::{Of, Tried};
use crate::state::medium::{Due, Lanes};
use crate::state::{KvStateOn, Noted};
use crate::version::Version;

/// The fewest commands worth a lane of their own, and the fewest keys to forget
/// versions of: with fewer, parting the keys and making them one again takes
/// as long as is won (`benches/lanes.rs`). Tests make do with less.
const FEW: usize = if cfg!(test) { 16 } else { 160 };

/// How many keys for each lane are looked at to part them.
const SAMPLED: usize = 64;

/// How many commands a call that ran before its turn takes as long as: what it
/// found is looked at again, and it writes several keys.
const CALL: usize = 8;

/// The keys of one lane, of those parted at some places.
#[derive(Debug, Clone, Copy)]
struct Share<'cuts> {
    cuts: &'cuts [Vec<u8>],
    lane: usize,
}

impl Share<'_> {
    /// All keys.
    const WHOLE: Self = Self { cuts: &[], lane: 0 };

    /// Whether `key` is one of them.
    fn holds(self, key: &[u8]) -> bool {
        lane_of(self.cuts, key) == self.lane
    }

    /// Whether it is where `of`, which a call found something of, lies: a
    /// stretch lies in one lane.
    fn reads(self, of: &Of<'_>) -> bool {
        match of {
            Of::Key(key) => self.holds(key),
            Of::Span(span) => self.holds(span.start()),
        }
    }

    /// Whether it is the one to tell what becomes of the call that was `tried`.
    fn is_home(self, tried: &Tried) -> bool {
        let lane = |key: &[u8]| lane_of(self.cuts, key);
        let wrote = tried.writes().first().map(|op| lane(op.key()));
        let read = || {
            let of = tried.reads().next()?;
            Some(match &of {
                Of::Key(key) => lane(key),
                Of::Span(span) => lane(span.start()),
            })
        };
        wrote.or_else(read).unwrap_or(0) == self.lane
    }
}

/// What is told of the changes commands make, by several threads each to its
/// own.
pub trait Notes: Default + Send {
    /// Takes note of `noted`.
    fn note(&mut self, noted: Noted<'_>);

    /// Takes in what `later` was told: of other keys, or after it was.
    fn join(&mut self, later: Self);
}

/// Both are told all.
impl<A: Notes, B: Notes> Notes for (A, B) {
    fn note(&mut self, noted: Noted<'_>) {
        self.0.note(noted);
        self.1.note(noted);
    }

    fn join(&mut self, later: Self) {
        self.0.join(later.0);
        self.1.join(later.1);
    }
}

/// What is to apply at a version of its own.
#[derive(Debug)]
#[non_exhaustive]
#[expect(
    clippy::large_enum_variant,
    reason = "most are commands, and each in a box would be allocated"
)]
pub enum Coming {
    /// This command.
    Command(Command),
    /// The call that was tried, which comes to the same in its turn, as far as
    /// is known.
    Tried(Arc<Tried>),
}

/// What applying a [share](Share) of a call that was tried came to.
enum Shared {
    /// The call may come to something else by now: what was changed is to be
    /// taken back.
    Strays,
    /// What another thread tells became of it.
    Applied,
    /// This became of it, if the others applied theirs.
    Became(Outcome),
}

/// One of those, with its version and its place among those given.
type Placed = (usize, Version, Coming);

/// What became of several, and which versions they made.
type Came = Vec<(usize, Version, Outcome)>;

/// Where a command applies.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Place {
    /// In these lanes, among the others.
    Lanes(Lie),
    /// On the keys of them all, after the lanes.
    After,
}

/// The lanes, by their numbers, that hold something.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Lie {
    first: Option<usize>,
    /// Those after it: most lie in one, for which nothing is allocated.
    others: BTreeSet<usize>,
}

impl Lie {
    /// Adds `lane`.
    fn add(&mut self, lane: usize) {
        if *self.first.get_or_insert(lane) != lane {
            let _new = self.others.insert(lane);
        }
    }

    /// Whether there are several.
    fn is_wide(&self) -> bool {
        !self.others.is_empty()
    }
}

/// What a lane came to.
struct Ran<M, N> {
    keys: M,
    due: Due,
    /// The last version it made, if it made one.
    made: Option<Version>,
    outcomes: Came,
    notes: N,
    procedures: Procedures,
    charges: Charges,
}

/// The keys named by some commands, as by those that wait for the lanes.
#[derive(Debug)]
struct Named<K> {
    points: BTreeSet<K>,
    spans: Vec<Span>,
}

impl<K> Default for Named<K> {
    fn default() -> Self {
        Self {
            points: BTreeSet::new(),
            spans: Vec::new(),
        }
    }
}

impl<M: Lanes> KvStateOn<M> {
    /// Applies `commands`, each at its version, which grow from above the
    /// state's, and at `moment`, in up to `hands` threads: to the same end as
    /// [`KvState::apply_owing`](crate::state::KvState::apply_owing) of each in turn.
    /// It gives the outcome of each, and tells `notes` of the changes: of one
    /// key in the order they were made.
    ///
    /// # Errors
    ///
    /// When the medium fails: see [`KvStateOn`].
    pub fn apply_apart<N: Notes>(
        &mut self,
        moment: Deadline,
        commands: Vec<(Version, Command)>,
        hands: NonZeroUsize,
        notes: &mut N,
    ) -> Result<Vec<Outcome>, M::Error> {
        let commands = commands.into_iter();
        let coming = commands.map(|(version, command)| (version, Coming::Command(command)));
        let applied = self.apply_coming((moment, coming.collect()), hands, notes)?;
        // No command strays.
        Ok(applied.unwrap_or_default())
    }

    /// Applies what is `coming` as [`KvStateOn::apply_apart`] does commands,
    /// of which some calls were [tried](KvStateOn::apply_tried): `None` when
    /// one of those may come to something else in its turn. Then nothing
    /// changed, and they are to apply one after another.
    ///
    /// # Errors
    ///
    /// When the medium fails: see [`KvStateOn`].
    pub fn apply_tried_apart<N: Notes>(
        &mut self,
        moment: Deadline,
        coming: Vec<(Version, Coming)>,
        hands: NonZeroUsize,
        notes: &mut N,
    ) -> Result<Option<Vec<Outcome>>, M::Error>
    where
        Self: Clone,
    {
        let is_known = |one: &Coming| matches!(one, Coming::Tried(_));
        if !coming.iter().any(|(_, one)| is_known(one)) {
            return self.apply_coming((moment, coming), hands, notes);
        }
        let (before, mut told) = (self.clone(), N::default());
        let applied = self.apply_coming((moment, coming), hands, &mut told)?;
        if applied.is_some() {
            notes.join(told);
        } else {
            *self = before;
        }
        Ok(applied)
    }

    /// Applies what is `coming` at a moment: `None` once a call that was
    /// tried strayed.
    fn apply_coming<N: Notes>(
        &mut self,
        (moment, coming): (Deadline, Vec<(Version, Coming)>),
        hands: NonZeroUsize,
        notes: &mut N,
    ) -> Result<Option<Vec<Outcome>>, M::Error> {
        let mut outcomes = Vec::with_capacity(coming.len());
        let mut left = coming.into_iter();
        while !left.as_slice().is_empty() {
            let (apart, weight) = self.apart(moment, left.as_slice());
            let lanes = hands.get().min(weight.checked_div(FEW).unwrap_or(0));
            let some = if lanes > 1 {
                let some = left.by_ref().take(apart).collect();
                self.apply_in_lanes(moment, some, lanes, notes)?
            } else {
                // With the one that is to apply alone, if there is one.
                let some = left.by_ref().take(apart.saturating_add(1)).collect();
                self.apply_in_turn(moment, some, notes)?
            };
            let Some(mut some) = some else {
                return Ok(None);
            };
            outcomes.append(&mut some);
        }
        Ok(Some(outcomes))
    }

    /// Applies what is `coming`, one after another.
    fn apply_in_turn<N: Notes>(
        &mut self,
        moment: Deadline,
        coming: Vec<(Version, Coming)>,
        notes: &mut N,
    ) -> Result<Option<Vec<Outcome>>, M::Error> {
        let mut outcomes = Vec::with_capacity(coming.len());
        for (version, one) in coming {
            match self.apply_one((version, moment), (one, Share::WHOLE), notes)? {
                Shared::Became(outcome) => outcomes.push(outcome),
                Shared::Strays | Shared::Applied => return Ok(None),
            }
        }
        Ok(Some(outcomes))
    }

    /// Applies `share` of `one` at a version and a moment.
    fn apply_one<N: Notes>(
        &mut self,
        stamp: (Version, Deadline),
        (one, share): (Coming, Share<'_>),
        notes: &mut N,
    ) -> Result<Shared, M::Error> {
        let mut tell = |change: Noted<'_>| notes.note(change);
        match one {
            Coming::Command(command) => {
                let applied = self.apply_owing(stamp, command, tell);
                applied.map(Shared::Became)
            }
            Coming::Tried(tried) => self.apply_share(stamp, (&tried, share), &mut tell),
        }
    }

    /// Applies `share` of the call that was `tried` at `version`, and at
    /// `moment`, to the end that [`KvStateOn::apply_tried`] comes to, without
    /// running it: looks whether the keys of the share hold what it found, and
    /// writes those of them that it did.
    fn apply_share(
        &mut self,
        (version, moment): (Version, Deadline),
        (tried, share): (&Tried, Share<'_>),
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Result<Shared, M::Error> {
        let stamped = self.clock.stamp(moment);
        if !tried.stands_on(&mut &*self, |of| share.reads(of))? {
            return Ok(Shared::Strays);
        }
        let became = if share.is_home(tried) {
            let now = self.clock.now();
            let Ok(kept) = self.procedures.resolve(tried.call(), now) else {
                return Ok(Shared::Strays);
            };
            // It drew of what it is to, or it would not apply beside others.
            let kept = kept.drawing_from(tried.chance());
            let Some((call, ran)) = tried.ran_with(&kept, now) else {
                return Ok(Shared::Strays);
            };
            let Ok(taken) = self.admit_ran(version, (call, &kept, ran), &Graphless, noted)? else {
                // Others may write theirs.
                return Ok(Shared::Strays);
            };
            Some(taken.outcome)
        } else {
            None
        };
        let own = tried.writes().iter().filter(|op| share.holds(op.key()));
        let own: WriteBatch = own.cloned().collect();
        if !own.is_empty() || (stamped == Stamped::Ahead && self.version != version) {
            let _made: Outcome = self.write(version, own, noted)?;
        }
        Ok(became.map_or(Shared::Applied, |outcome| {
            Shared::Became(outcome.within(self.version))
        }))
    }

    /// Whether `call`, which was `tried`, may apply
    /// [beside](KvStateOn::apply_tried_apart) others like it, whatever those
    /// before it do, if calls are to draw of `chance` in their turn. One of an
    /// app that is not to spend more would likely come to nothing in its turn.
    #[must_use]
    pub fn may_apart(&self, call: &Call, (tried, chance): (&Tried, Chance)) -> bool {
        let is_curbed = |app| self.procedures.curbs_app(app);
        tried.is_of_keys(call, chance) && !call.app_name().is_some_and(is_curbed)
    }

    /// Forgets versions as [`KvState::forget_owed`](crate::state::KvState::forget_owed)
    /// does, in up to `hands` threads.
    ///
    /// # Errors
    ///
    /// When the medium fails: see [`KvStateOn`].
    pub fn forget_apart<N: Notes>(
        &mut self,
        hands: NonZeroUsize,
        notes: &mut N,
    ) -> Result<(), M::Error> {
        let forgetting = self.forgetting();
        let reached = if hands.get() > 1 {
            self.due.learn(&self.keys)?;
            self.due.take(forgetting, FEW.saturating_mul(2))
        } else {
            Vec::new()
        };
        if reached.is_empty() {
            return self.forget_owed(|change| notes.note(change));
        }
        let lanes = hands.get().min(reached.len().div_ceil(FEW));
        let cuts = cuts(sampled(&reached, lanes).map(Vec::as_slice), lanes);
        let mut parts = self.part(&cuts);
        for key in reached {
            if let Some(lane) = parts.get_mut(lane_of(&cuts, &key)) {
                lane.due.put(key, forgetting);
            }
        }
        let ran = oleaph_hands::split(parts, hands, |mut state| {
            let mut told = N::default();
            state.forget_owed(|change| told.note(change))?;
            Ok(Ran {
                keys: state.keys,
                due: state.due,
                made: None,
                outcomes: Vec::new(),
                notes: told,
                procedures: state.procedures,
                charges: state.charges,
            })
        })?;
        let _outcomes = self.unite(ran, notes)?;
        Ok(())
    }

    /// How many of the first of `coming` may apply in lanes at `moment`, and
    /// how many commands they take as long as: none when the first is to
    /// apply alone.
    fn apart(&self, moment: Deadline, coming: &[(Version, Coming)]) -> (usize, usize) {
        // The first to move the clock on makes a version whatever becomes of
        // it.
        if !self.clock.is_settled(moment) || self.writers() != Writers::Anyone {
            return (0, 0);
        }
        // How far back a command reads and forgets goes by the bytes those
        // before it wrote over.
        if self.lookback.limit().is_some() {
            return (0, 0);
        }
        let last = coming.last().map_or(self.version, |(last, _)| *last);
        let oldest = self.lookback.horizon(last);
        // One readable, or not, whichever versions those before it make.
        let readable = |at| oldest <= at && at <= self.version;
        let weight = |one: &Coming| match one {
            Coming::Command(command) => {
                let command = apart(command)?;
                command.read_at().is_none_or(readable).then_some(1)
            }
            Coming::Tried(_) => Some(CALL),
        };
        let weights = coming.iter().map_while(|(_, one)| weight(one));
        weights.fold((0, 0), |(count, all): (usize, usize), one| {
            (count.saturating_add(1), all.saturating_add(one))
        })
    }

    /// Applies what is `coming` as [`KvStateOn::apply_coming`] does, all of
    /// which may, in `lanes` threads.
    fn apply_in_lanes<N: Notes>(
        &mut self,
        moment: Deadline,
        coming: Vec<(Version, Coming)>,
        lanes: usize,
        notes: &mut N,
    ) -> Result<Option<Vec<Outcome>>, M::Error> {
        let cuts = {
            let leads = sampled(&coming, lanes).flat_map(|(_, one)| one.leads());
            cuts(leads, lanes)
        };
        let (of_lanes, mut waiting) = allotted(coming, &cuts);
        let hands = NonZeroUsize::new(lanes).unwrap_or(NonZeroUsize::MIN);
        let mut newest = self.version;
        let parts = self.part(&cuts).into_iter().zip(of_lanes).enumerate();
        let ran = oleaph_hands::split(parts.collect(), hands, |(lane, (state, own))| {
            let share = Share { cuts: &cuts, lane };
            state.run_lane(moment, (own, share))
        })?;
        let Some(ran) = ran.into_iter().collect() else {
            return Ok(None);
        };
        let mut outcomes = self.unite(ran, notes)?;
        if !waiting.is_empty() {
            let whole = self.part(&[]).into_iter();
            let after =
                whole.map(|state| state.run_lane(moment, (waiting.split_off(0), Share::WHOLE)));
            let Some(after) = after.collect::<Result<Option<_>, _>>()? else {
                return Ok(None);
            };
            outcomes.append(&mut self.unite(after, notes)?);
        }
        // Those of each lane are in order.
        outcomes.sort_by_key(|(at, ..)| *at);
        // One that made no version names the last that one before it made.
        let named = outcomes.into_iter().map(|(_, made, outcome)| {
            newest = newest.max(made);
            outcome.within(newest)
        });
        Ok(Some(named.collect()))
    }

    /// Applies `share` of what is `coming` to this, a lane: `None` once one
    /// strays.
    fn run_lane<N: Notes>(
        mut self,
        moment: Deadline,
        (coming, share): (Vec<Placed>, Share<'_>),
    ) -> Result<Option<Ran<M, N>>, M::Error> {
        let mut notes = N::default();
        let mut made = None;
        let mut outcomes = Vec::with_capacity(coming.len());
        for (at, version, one) in coming {
            // What the commands before it made of its keys is not after this,
            // whichever lane made it.
            self.version = Version::new(version.get().saturating_sub(1));
            let became = self.apply_one((version, moment), (one, share), &mut notes)?;
            let own = (self.version == version).then_some(version);
            made = own.or(made);
            match became {
                Shared::Strays => return Ok(None),
                Shared::Applied => {}
                Shared::Became(outcome) => {
                    outcomes.push((at, own.unwrap_or(Version::ZERO), outcome));
                }
            }
        }
        Ok(Some(Ran {
            keys: self.keys,
            due: self.due,
            made,
            outcomes,
            notes,
            procedures: self.procedures,
            charges: self.charges,
        }))
    }

    /// Moves its keys into lanes, parted before each of `cuts`: states that
    /// apply commands on their keys as it does, but hold nothing else of it.
    fn part(&mut self, cuts: &[Vec<u8>]) -> Vec<Self> {
        let counted = self.charges.part(cuts);
        let lanes = self.keys.part(cuts).into_iter().zip(counted);
        lanes
            .map(|(keys, charges)| Self {
                keys,
                version: self.version,
                lookback: self.lookback.clone(),
                clock: self.clock.clone(),
                locks: self.locks.aside(),
                procedures: self.procedures.aside(),
                transit: self.transit.aside(),
                held: self.held,
                due: Due::none(),
                charges,
                chance: Chance::Call,
            })
            .collect()
    }

    /// Takes back the keys of the lanes that `ran`, and gives what became of
    /// their commands.
    ///
    /// # Errors
    ///
    /// When the medium cannot read a key.
    fn unite<N: Notes>(&mut self, ran: Vec<Ran<M, N>>, notes: &mut N) -> Result<Came, M::Error> {
        let mut outcomes = Vec::new();
        let mut keys = Vec::with_capacity(ran.len());
        let mut spent = Vec::with_capacity(ran.len());
        let mut charges = Vec::with_capacity(ran.len());
        let mut made = None;
        for mut lane in ran {
            keys.push(lane.keys);
            charges.push(lane.charges);
            self.due.join(&lane.due);
            outcomes.append(&mut lane.outcomes);
            notes.join(lane.notes);
            made = made.max(lane.made);
            spent.push(lane.procedures);
        }
        self.procedures.unite(spent);
        self.keys.unite(keys)?;
        if let Some(made) = made {
            // Those that waited may all be before what a lane made.
            self.version = self.version.max(made);
            let horizon = self.forgetting().horizon();
            let forgot = |marked| notes.note(Noted::Moment(marked));
            let _same = self.clock.mark(self.version, horizon, forgot);
        }
        self.charges.unite(charges, (&self.keys, self.version))?;
        Ok(outcomes)
    }
}

impl<K: Borrow<[u8]> + Ord> Named<K> {
    /// Whether `one`, which names `spans`, names a key that one of these
    /// does.
    fn meets(&self, one: &Coming, spans: &[Span]) -> bool {
        one.points().any(|point| self.holds(point)) || spans.iter().any(|span| self.reaches(span))
    }

    /// Whether one of these names `point`.
    fn holds(&self, point: &[u8]) -> bool {
        self.points.contains::<[u8]>(point) || self.spans.iter().any(|span| span.contains(point))
    }

    /// Whether one of these names a key of `span`.
    fn reaches(&self, span: &Span) -> bool {
        let bounds = (Bound::Included(span.start()), span.end().bound());
        self.points.range::<[u8], _>(bounds).next().is_some()
            || self.spans.iter().any(|other| other.overlaps(span))
    }
}

/// What each lane applies of what is `coming`, with lanes parted at `cuts`, and
/// what waits for them.
fn allotted(coming: Vec<(Version, Coming)>, cuts: &[Vec<u8>]) -> (Vec<Vec<Placed>>, Vec<Placed>) {
    let places = places(&coming, cuts);
    let mut waiting = Vec::new();
    let mut of_lanes: Vec<Vec<Placed>> = Vec::new();
    of_lanes.resize_with(cuts.len().saturating_add(1), Vec::new);
    for ((at, place), (version, one)) in places.into_iter().enumerate().zip(coming) {
        let own = match place {
            Place::Lanes(own) => own,
            Place::After => Lie::default(),
        };
        for lane in &own.others {
            let share = of_lanes.get_mut(*lane).zip(one.share());
            if let Some((queue, share)) = share {
                queue.push((at, version, share));
            }
        }
        let first = own.first.and_then(|lane| of_lanes.get_mut(lane));
        first.unwrap_or(&mut waiting).push((at, version, one));
    }
    (of_lanes, waiting)
}

/// Where each of `coming` applies, with lanes parted at `cuts`.
fn places(coming: &[(Version, Coming)], cuts: &[Vec<u8>]) -> Vec<Place> {
    let mut waiting = Named::<&[u8]>::default();
    let mut placed = Vec::with_capacity(coming.len());
    for (_, one) in coming {
        let spans = one.spans();
        let place = match lanes_for(one, &spans, cuts) {
            Some(lanes) if !waiting.meets(one, &spans) => Place::Lanes(lanes),
            _ => {
                waiting.points.extend(one.points());
                waiting.spans.extend(spans);
                Place::After
            }
        };
        placed.push(place);
    }
    placed
}

/// The lanes in which `one`, which names `spans`, applies: a command in the one
/// that holds every key it names, if one does, and a call that was tried in each
/// that holds some, if each of the stretches it read lies in one. The first for
/// one that names none.
fn lanes_for(one: &Coming, spans: &[Span], cuts: &[Vec<u8>]) -> Option<Lie> {
    let mut lanes = Lie::default();
    for point in one.points() {
        lanes.add(lane_of(cuts, point));
    }
    for span in spans {
        let (from, to) = lanes_of(cuts, span);
        if from != to {
            return None;
        }
        lanes.add(from);
    }
    let _first: &mut _ = lanes.first.get_or_insert(0);
    (!lanes.is_wide() || matches!(one, Coming::Tried(_))).then_some(lanes)
}

/// The first and the last lane that hold keys of `span`, with lanes parted at
/// `cuts`.
fn lanes_of(cuts: &[Vec<u8>], span: &Span) -> (usize, usize) {
    let to = match span.end() {
        End::Before(end) => cuts.partition_point(|cut| cut < end),
        End::Unbounded => cuts.len(),
    };
    (lane_of(cuts, span.start()), to)
}

/// The lane that holds `key`, with lanes parted at `cuts`.
fn lane_of(cuts: &[Vec<u8>], key: &[u8]) -> usize {
    cuts.partition_point(|cut| cut.as_slice() <= key)
}

/// Some of `all`, enough to part `lanes` lanes by.
fn sampled<T>(all: &[T], lanes: usize) -> impl Iterator<Item = &T> {
    let step = all.len().checked_div(lanes.saturating_mul(SAMPLED));
    all.iter().step_by(step.unwrap_or(0).max(1))
}

/// Where to part `lanes` lanes, or fewer, so that about as many of `keys` lie
/// in each.
fn cuts<'k>(keys: impl Iterator<Item = &'k [u8]>, lanes: usize) -> Vec<Vec<u8>> {
    let mut keys: Vec<_> = keys.collect();
    keys.sort_unstable();
    let shares = (1..lanes).filter_map(|lane| lane.saturating_mul(keys.len()).checked_div(lanes));
    let mut cuts: Vec<_> = shares.filter_map(|at| keys.get(at).copied()).collect();
    cuts.dedup();
    // Nothing would lie before the first.
    cuts.retain(|cut| keys.first().is_some_and(|first| first < cut));
    cuts.into_iter().map(<[u8]>::to_vec).collect()
}

/// `command`, if what becomes of it depends on nothing but the keys it names
/// and the version it read them at, and it changes nothing else: not what an
/// app is charged for.
fn apart(command: &Command) -> Option<OfKeys<'_>> {
    let is_charged = |key: &[u8]| key.starts_with(APPS) || key.starts_with(OBJECTS);
    let spans_charged =
        |span: &Span| is_charged(span.start()) || span.contains(APPS) || span.contains(OBJECTS);
    let of_keys = command.of_keys()?;
    let charged = of_keys.points().any(is_charged) || of_keys.spans().iter().any(spans_charged);
    (!charged).then_some(of_keys)
}

impl Coming {
    /// The command that it is, unless it was tried.
    #[must_use]
    pub const fn command(&self) -> Option<&Command> {
        match self {
            Self::Command(command) => Some(command),
            Self::Tried(_) => None,
        }
    }

    /// The keys it names one by one.
    fn points(&self) -> impl Iterator<Item = &[u8]> {
        let (command, tried) = match self {
            Self::Command(command) => (command.of_keys(), None),
            Self::Tried(tried) => (None, Some(tried)),
        };
        let wrote = tried.into_iter().flat_map(|tried| tried.writes());
        let wrote = wrote.map(KvOp::key);
        let read = tried.into_iter().flat_map(|tried| tried.reads());
        let read = read.filter_map(|of| match of {
            Of::Key(key) => Some(key),
            Of::Span(_) => None,
        });
        let named = command.into_iter().flat_map(OfKeys::points);
        named.chain(wrote).chain(read)
    }

    /// The keys that tell in which lanes it lies.
    fn leads(&self) -> impl Iterator<Item = &[u8]> {
        let (one, all) = match self {
            Self::Command(_) => (self.points().min(), None),
            Self::Tried(_) => (None, Some(self.points())),
        };
        one.into_iter().chain(all.into_iter().flatten())
    }

    /// It, for another lane to apply its share of, if it applies in several.
    fn share(&self) -> Option<Self> {
        match self {
            Self::Command(_) => None,
            Self::Tried(tried) => Some(Self::Tried(Arc::clone(tried))),
        }
    }

    /// The spans whose every key it names.
    fn spans(&self) -> Vec<Span> {
        match self {
            Self::Command(command) => command.of_keys().map_or_else(Vec::new, OfKeys::spans),
            Self::Tried(tried) => {
                let spans = tried.reads().filter_map(|of| match of {
                    Of::Key(_) => None,
                    Of::Span(span) => Some(span),
                });
                spans.collect()
            }
        }
    }
}

impl<'c> OfKeys<'c> {
    /// The version it read keys at, if it goes by one.
    fn read_at(self) -> Option<Version> {
        match self {
            Self::Writes(_) => None,
            Self::Txn(transaction) => Some(transaction.read_at()),
            Self::Script(script) => script.watch().map(Watch::at),
        }
    }

    /// The keys it names one by one.
    fn points(self) -> impl Iterator<Item = &'c [u8]> {
        let (batch, reads, script) = match self {
            Self::Writes(batch) => (Some(batch), None, None),
            Self::Txn(transaction) => (Some(transaction.writes()), Some(transaction.reads()), None),
            Self::Script(script) => (None, None, Some(script)),
        };
        let written = batch.into_iter().flat_map(WriteBatch::ops).map(KvOp::key);
        let read = reads.into_iter().flat_map(ReadSet::keys);
        let run = script.into_iter().flat_map(Script::keys);
        written.chain(read.map(Vec::as_slice)).chain(run)
    }

    /// The spans whose every key it names.
    fn spans(self) -> Vec<Span> {
        let of = |range: &KeyRange| Span::between(range.start(), range.end());
        match self {
            Self::Writes(_) => Vec::new(),
            Self::Txn(transaction) => transaction.reads().ranges().iter().filter_map(of).collect(),
            Self::Script(script) => {
                let members = script.ops().iter().flat_map(Op::clears);
                members.filter_map(|members| of(&members.range())).collect()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::ops::Bound::{self, Excluded, Included, Unbounded};

    use super::{Coming, Lie, Place, apart, cuts, lanes_for, places, sampled};
    use crate::command::Command;
    use crate::command::txn::{KeyRange, ReadSet, Transaction, WriteBatch};
    use crate::version::Version;

    fn put(keys: &[&str]) -> Command {
        let none = WriteBatch::new();
        Command::Kv(keys.iter().fold(none, |batch, key| batch.put(*key, "1")))
    }

    /// One that reads what lies between `start` and `end`.
    fn scan(start: Bound<&[u8]>, end: Bound<&[u8]>) -> Command {
        let reads = ReadSet::new(BTreeSet::default(), vec![KeyRange::new(start, end)]);
        Command::Txn(Transaction::new(Version::ZERO, reads, WriteBatch::new()))
    }

    fn parted() -> [Vec<u8>; 2] {
        [b"h".to_vec(), b"p".to_vec()]
    }

    #[test]
    fn a_command_is_of_the_lane_that_holds_all_it_names() {
        let lane = |command: Command| {
            let one = Coming::Command(command);
            lanes_for(&one, &one.spans(), &parted())?.first
        };
        assert_eq!(lane(put(&[])), Some(0));
        assert_eq!(lane(put(&["a", "g"])), Some(0));
        assert_eq!(lane(put(&["h"])), Some(1));
        assert_eq!(lane(put(&["z"])), Some(2));
        assert_eq!(lane(put(&["a", "h"])), None);
        assert_eq!(lane(scan(Included(b"a"), Excluded(b"h"))), Some(0));
        assert_eq!(lane(scan(Included(b"a"), Included(b"h"))), None);
        assert_eq!(lane(scan(Included(b"h"), Excluded(b"p"))), Some(1));
        assert_eq!(lane(scan(Included(b"h"), Unbounded)), None);
        assert_eq!(lane(scan(Included(b"p"), Unbounded)), Some(2));
    }

    #[test]
    fn what_names_a_key_of_one_that_waits_waits() {
        let commands = [
            put(&["b"]),
            put(&["a", "z"]),
            put(&["a"]),
            put(&["b"]),
            scan(Included(b"x"), Unbounded),
            put(&["y"]),
            scan(Included(b"q"), Excluded(b"x")),
        ];
        let commands = commands.map(|command| (Version::ZERO, Coming::Command(command)));
        let lane = |lane| {
            let mut lanes = Lie::default();
            lanes.add(lane);
            Place::Lanes(lanes)
        };
        let after = || Place::After;
        assert_eq!(
            places(&commands, &parted()),
            [
                lane(0),
                after(),
                after(),
                lane(0),
                after(),
                after(),
                lane(2)
            ]
        );
    }

    #[test]
    fn what_an_app_is_charged_for_is_not_apart() {
        let is_apart = |command: Command| apart(&command).is_some();
        assert!(is_apart(put(&["a"])));
        assert!(!is_apart(put(&["a", "app/shop/a"])));
        assert!(!is_apart(put(&["objects/a"])));
        assert!(!is_apart(scan(Included(b"n"), Excluded(b"p"))));
        assert!(!is_apart(scan(
            Included(b"objects/a"),
            Included(b"objects/b")
        )));
        assert!(!is_apart(scan(Included(b"a"), Excluded(b"b"))));
        assert!(is_apart(scan(Included(b"x"), Unbounded)));
        assert!(!is_apart(scan(Unbounded, Unbounded)));
        assert!(!is_apart(scan(
            Included(b"app/shop/"),
            Included(b"app/shop/b")
        )));
    }

    #[test]
    fn lanes_part_where_as_many_keys_lie_in_each() {
        let keys: Vec<[u8; 1]> = (0..100_u8).rev().map(|key| [key]).collect();
        let of = |lanes| cuts(keys.iter().map(<[u8; 1]>::as_slice), lanes);
        assert_eq!(of(4), [[25], [50], [75]]);
        assert!(of(1).is_empty());
        let same = [b"a".as_slice(), b"a", b"a", b"b"];
        assert_eq!(cuts(same.into_iter(), 4), [b"b"], "none before the first");
        assert_eq!(sampled(&keys, 2).count(), 100, "each of a few");
        let many = [0; 1000];
        assert_eq!(sampled(&many, 2).count(), 143, "one in seven of many");
    }
}
