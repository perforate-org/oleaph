//! Keeping keys through a restart: a ground of every key in fields, and layers
//! over it, each of what changed since the one before.
//!
//! The ground is as the fields are that keys are gathered in, and holds those
//! too that are in memory: so a state that starts again goes on from it, with
//! only what the layers hold in memory, and reads the rest once it is asked
//! for. What the layers hold is little beside it: once it is more, it goes into
//! the ground.

use std::collections::{BTreeSet, VecDeque};
use std::io::{self, Write};
use std::num::NonZeroUsize;
use std::ops::{Bound, Range};
use std::sync::{Arc, OnceLock};

use oleaph_codec::{DecodeError, Reader};
use oleaph_cow::{CowMap, Mark};
use oleaph_field::{Bounds, FieldError, FieldId, Fields, Leaf, Merged, Merging, Naming, StripName};
use oleaph_hands::{most as most_hands, split};

use super::label::{key_of, keys, label, labels};
use crate::state::medium::PagedError;
use crate::state::medium::paged::{decode, encode};
use crate::state::medium::tallies::Tallies;
use crate::state::{Version, Versions};

/// How many times more keys the layers hold in all than are in memory beside
/// the fields, before those take their place over the fields.
const DEPTH: u64 = 2;

/// Which part of all keys the layers since the ground was made may hold before
/// it takes them in: a state that starts again reads them.
const YOUNG: u64 = 8;

/// Which part of a field of the ground is to have changed for it to be written
/// anew: what changed of others goes into a layer over them all, which is
/// written again each time.
const DENSE: u64 = 8;

/// How many layers of one [tier](Layer::tier) become one of the next, so
/// that they are few however little changes between two.
///
/// A key that changed is written again once for each tier it goes up: with
/// more layers to a tier there are fewer of those, but more files.
const FANOUT: usize = 8;

/// The tier of a layer that the others go over: it takes part in none of
/// theirs, however few there are.
const BASE: u32 = u32::MAX;

/// What keys held when it was written: a key without contents is gone, or
/// was. It is made of fields, whose leaves are what each key held.
#[derive(Debug, Clone)]
struct Layer {
    fields: Fields,
    keys: u64,
    /// 0 for one of what changed since the one before, or read back, and
    /// one more than theirs for one that took the place of others.
    tier: u32,
}

/// Takes the youngest of `layers` out that are to become one with the next,
/// and gives them with the tier of that.
fn youngest(layers: &mut Vec<Layer>) -> (Vec<Layer>, u32) {
    let (mut from, mut tier) = (layers.len(), 0_u32);
    let older = |end: usize, most| {
        let alike = alike(layers.get(..end)?, most)?;
        end.checked_sub(alike.get())
    };
    while let Some(left) = older(from, tier) {
        from = left;
        tier = tier.saturating_add(1);
    }
    (layers.split_off(from), tier)
}

/// How many of the youngest of `layers` are of `tier` or lower, if that is
/// enough to make them one with the next.
fn alike(layers: &[Layer], tier: u32) -> Option<NonZeroUsize> {
    let alike = layers.iter().rev().take_while(|layer| layer.tier <= tier);
    NonZeroUsize::new(alike.count()).filter(|alike| alike.saturating_add(1).get() >= FANOUT)
}

/// What the keys are kept in.
#[derive(Debug, Clone)]
struct Stack {
    /// Every key, but as it was.
    ground: Fields,
    /// What changed since, oldest first.
    layers: Vec<Layer>,
}

impl Stack {
    /// The fields it is made of.
    fn ids(&self) -> impl Iterator<Item = FieldId> {
        let layers = self.layers.iter().flat_map(|layer| layer.fields.ids());
        self.ground.ids().chain(layers)
    }

    /// The fields of every key, and those of each layer.
    fn files(&self) -> (Fields, Vec<Fields>) {
        let layers = self.layers.iter().map(|layer| layer.fields.clone());
        (self.ground.clone(), layers.collect())
    }

    /// How many keys the layers hold that are of `tier` at most.
    fn keys(&self, tier: u32) -> u64 {
        let layers = self.layers.iter().filter(|layer| layer.tier <= tier);
        layers.map(|layer| layer.keys).sum()
    }
}

/// What there is once one more layer is written: nothing until then.
type Coming = Arc<OnceLock<Stack>>;

/// The layers there are to go by.
#[derive(Debug, Clone, Default)]
enum Held {
    /// None: the next is to hold every key in memory.
    #[default]
    None,
    /// Those there are once the one started last is written.
    Writing {
        coming: Coming,
        /// Those there are so far, if any.
        last: Option<Stack>,
    },
    /// These.
    Layers(Stack),
}

/// What a [`Fielded`] knows of its layers.
#[derive(Debug, Clone, Default)]
pub(super) struct Layers {
    held: Held,
    /// How many layers were started.
    turn: u64,
    /// The turn of the first that those started since go over, each over the
    /// one before.
    first: u64,
    /// The layers started that were not added yet, by their turns, each with
    /// the fields it goes over: what is kept once it is written names those.
    started: VecDeque<(u64, Fields)>,
    /// The keys that changed since the last was started.
    fresh: CowMap<Mark>,
    /// The fields that are no longer of the state nor of its layers, whose
    /// files are still there: several layers may name one.
    left: BTreeSet<FieldId>,
}

impl Held {
    /// What there is to go by. One that was not written is of no use, and nor is
    /// what changed since: the next holds all that it did.
    fn stack(&self) -> Option<Stack> {
        match self {
            Self::Layers(stack) => Some(stack.clone()),
            Self::Writing { coming, .. } => coming.get().cloned(),
            Self::None => None,
        }
    }

    /// Those that are written, as far as it was [told](Layers::add).
    const fn last(&self) -> Option<&Stack> {
        match self {
            Self::Layers(stack) => Some(stack),
            Self::Writing { last, .. } => last.as_ref(),
            Self::None => None,
        }
    }
}

impl Layers {
    /// Notes that `key` changed.
    pub(super) fn write(&mut self, key: &[u8]) {
        // With none to go by, the next holds every key anyway.
        if matches!(self.held, Held::None) {
            return;
        }
        Mark::set(&mut self.fresh, key);
    }

    /// What notes the keys that change in each lane, parted before each of
    /// `cuts`, to [join](Self::join): it takes along the marks of those that
    /// did before.
    pub(super) fn part(&mut self, cuts: &[Vec<u8>]) -> Vec<Self> {
        let lane = |fresh| Self {
            held: match self.held {
                Held::None => Held::None,
                Held::Writing { .. } | Held::Layers(_) => Held::Writing {
                    coming: Coming::default(),
                    last: None,
                },
            },
            fresh,
            ..Self::default()
        };
        self.fresh.part(cuts).into_iter().map(lane).collect()
    }

    /// Takes in the keys that changed in the next of the lanes, in their
    /// order, as `lane` noted.
    pub(super) fn join(&mut self, lane: Self) {
        self.fresh.join(lane.fresh);
    }

    /// Notes that of the fields `before` only those of `fields` are left.
    pub(super) fn left(&mut self, before: Vec<FieldId>, fields: &Fields) {
        let now: BTreeSet<_> = fields.ids().collect();
        let gone = before.into_iter().filter(|id| !now.contains(id));
        self.left.extend(gone);
    }

    /// Has the next go over the fields, and hold every key in memory, in place
    /// of those before it.
    pub(super) fn end(&mut self) {
        self.fresh = CowMap::default();
        let last = std::mem::take(&mut self.held);
        self.left
            .extend(last.last().into_iter().flat_map(Stack::ids));
    }

    /// The next layer to write over the others, of keys that `fields` hold,
    /// or `changed`: `tallies` are those of all.
    pub(super) fn next(
        &mut self,
        (fields, tallies): (&Fields, &Tallies),
        changed: &CowMap<Versions>,
    ) -> Shelving {
        self.turn = self.turn.saturating_add(1);
        let coming = Coming::default();
        let held = Held::Writing {
            coming: Coming::clone(&coming),
            last: self.held.last().cloned(),
        };
        let before = std::mem::replace(&mut self.held, held);
        if matches!(before, Held::None) {
            self.first = self.turn;
        }
        self.started.push_back((self.turn, fields.clone()));
        Shelving {
            turn: self.turn,
            fields: fields.clone(),
            tallies: tallies.clone(),
            changed: changed.clone(),
            fresh: std::mem::take(&mut self.fresh),
            before,
            coming,
        }
    }

    /// Adds the layer that was written, unless they [ended](Self::end) since.
    /// If another was started, that goes over it: they are to be written, and
    /// added, in turn.
    pub(super) fn add(&mut self, shelved: &Shelved) {
        self.started.retain(|(turn, _)| *turn > shelved.turn);
        let stack = shelved.stack.clone();
        let before = match &mut self.held {
            Held::Writing { last, .. } if shelved.turn >= self.first => last.replace(stack),
            Held::Writing { .. } | Held::Layers(_) | Held::None => Some(stack),
        };
        self.left.extend(before.iter().flat_map(Stack::ids));
        if shelved.turn == self.turn {
            self.held = match std::mem::take(&mut self.held) {
                Held::Writing {
                    last: Some(last), ..
                } => Held::Layers(last),
                held @ (Held::Writing { .. } | Held::Layers(_) | Held::None) => held,
            };
        }
    }

    /// Notes that it needs none of the files of `ids`, which are there for
    /// others.
    pub(super) fn leave(&mut self, ids: impl IntoIterator<Item = FieldId>) {
        self.left.extend(ids);
    }

    /// Takes the files of what neither `fields`, its own, nor its layers need, nor
    /// one of `kept` or a layer being written, out of their directory.
    pub(super) fn clear(&mut self, fields: &Fields, kept: &[&Shelf]) -> Result<(), FieldError> {
        // Those started before the others [ended](Self::end) go over each
        // other's still.
        let mut started = self.started.iter();
        if started.next().is_some_and(|(turn, _)| *turn < self.first) || self.is_ended() {
            return Ok(());
        }
        // A layer goes over none that the one before it took the place of.
        let writing = self.started.iter().flat_map(|(_, over)| over.ids());
        let kept = kept.iter().flat_map(|shelf| shelf.ids());
        let own = self.held.last().into_iter().flat_map(Stack::ids);
        let own = own.chain(fields.ids());
        let needed: BTreeSet<_> = kept.chain(writing).chain(own).collect();
        let left = std::mem::take(&mut self.left);
        let (still, gone): (_, BTreeSet<_>) = left.into_iter().partition(|id| needed.contains(id));
        self.left = still;
        fields.remove(&gone.into_iter().collect::<Vec<_>>())
    }

    /// The fields of every key, and those of each layer over them, oldest first,
    /// as they were last written, if they were.
    pub(super) fn files(&self) -> Option<(Fields, Vec<Fields>)> {
        self.held.last().map(Stack::files)
    }

    /// Whether the next layer goes over none.
    const fn is_ended(&self) -> bool {
        matches!(self.held, Held::None)
    }

    /// The layers that `shelf` names over `fields`, and what the keys held
    /// that changed since those were gathered.
    pub(super) fn open(
        fields: &Fields,
        shelf: &Shelf,
        newest: Version,
    ) -> Result<(Self, CowMap<Versions>), PagedError> {
        let mut layers = Vec::with_capacity(shelf.layers.len());
        for (ids, keys) in &shelf.layers {
            layers.push(Layer {
                fields: fields.beside(&whole(ids), Naming::WHOLE)?,
                keys: *keys,
                tier: if layers.is_empty() { BASE } else { 0 },
            });
        }
        let changed = read(&layers, newest)?;
        let ground = fields.clone();
        let layers = Stack { ground, layers };
        let opened = Self {
            held: Held::Layers(layers),
            ..Self::default()
        };
        Ok((opened, changed))
    }
}

/// The names of the fields `ids`, all of each.
fn whole(ids: &[FieldId]) -> Vec<StripName> {
    ids.iter().copied().map(StripName::from).collect()
}

/// `len` as a count of keys.
fn count(len: usize) -> u64 {
    u64::try_from(len).unwrap_or(u64::MAX)
}

/// What the keys hold that are in `layers`, oldest first. It reads them in as
/// many threads as there are for it.
fn read(layers: &[Layer], newest: Version) -> Result<CowMap<Versions>, PagedError> {
    let most = layers.iter().max_by_key(|layer| layer.keys);
    let stretches = most.map(|layer| layer.fields.bounds().collect());
    let stretches: Vec<Bounds> = stretches.unwrap_or_default();
    let all = split(stretches, most_hands(), |bounds| {
        let mut held = CowMap::default();
        for layer in layers {
            put(&mut held, &layer.fields, &bounds, newest)?;
        }
        Ok::<_, PagedError>(held)
    })?;
    let joined = |mut held: CowMap<_>, next| {
        held.join(next);
        held
    };
    Ok(all.into_iter().fold(CowMap::default(), joined))
}

/// Puts what the keys within `bounds` hold in `layer` into `held`.
fn put(
    held: &mut CowMap<Versions>,
    layer: &Fields,
    bounds: &Bounds,
    newest: Version,
) -> Result<(), PagedError> {
    let is_past = |label: &[u8]| bounds.end().is_some_and(|end| label >= end);
    for leaf in layer.leaves(Bound::Included(bounds.start())) {
        let (label, content) = leaf?;
        if is_past(&label) {
            break;
        }
        let key = key_of(&label).ok_or(FieldError::Order)?;
        let holds = if content.is_empty() {
            Versions::default()
        } else {
            decode(&content, newest)?
        };
        held.update(key, |versions| *versions = holds);
    }
    Ok(())
}

/// A layer to write: see [`Housing::shelving`](super::Housing::shelving).
#[derive(Debug)]
pub struct Shelving {
    turn: u64,
    fields: Fields,
    tallies: Tallies,
    changed: CowMap<Versions>,
    /// The keys that changed since the layer before was started.
    fresh: CowMap<Mark>,
    /// The layers before.
    before: Held,
    /// Where it tells the next which there are with it.
    coming: Coming,
}

/// How the keys are kept next.
#[derive(Debug)]
enum Plan {
    /// Those that changed go into a layer over the others.
    Over {
        under: Stack,
        /// The layers it takes the place of.
        over: Vec<Layer>,
        tier: u32,
    },
    /// The ground takes what changed since it was made.
    Into {
        ground: Fields,
        /// The layers it takes in.
        over: Vec<Layer>,
    },
    /// The fields, and every key in memory, become the ground.
    Anew,
}

impl Plan {
    /// That of what `before` was, where `fresh` keys changed since, `changed`
    /// are in memory beside the fields, and there are `all`.
    fn new(before: Option<Stack>, fresh: u64, changed: u64, all: u64) -> Self {
        let Some(before) = before else {
            return Self::Anew;
        };
        if before.keys(BASE).saturating_add(fresh) > changed.saturating_mul(DEPTH) {
            return Self::Anew;
        }
        let young = before.keys(BASE.saturating_sub(1)).saturating_add(fresh);
        if young > all.div_ceil(YOUNG) {
            return Self::Into {
                ground: before.ground,
                over: before.layers,
            };
        }
        let mut under = before;
        let (over, tier) = youngest(&mut under.layers);
        Self::Over { under, over, tier }
    }
}

/// The leaves of keys, or what failed as one was read.
type Leaves<'l> = Box<dyn Iterator<Item = Result<Leaf, PagedError>> + 'l>;

/// About how many bytes the keys labelled `first` to `last` take: those in
/// `fields`, and those `changed` since.
pub(super) fn extent(
    fields: Option<&Fields>,
    changed: &CowMap<Versions>,
    (first, last): (&[u8], &[u8]),
) -> u64 {
    let (from, to) = (key_of(first), key_of(last));
    let from = from.map_or(Bound::Unbounded, Bound::Included);
    let to = to.map_or(Bound::Unbounded, Bound::Included);
    let changed = changed.weigh(from, to).bytes();
    changed.saturating_add(fields.map_or(0, |fields| fields.extent(first, last)))
}

impl Shelving {
    /// What [`Housing::extent`](super::Housing::extent) says of the keys it
    /// writes: of those there were as it was set apart, however they change
    /// meanwhile.
    #[must_use]
    pub fn extent(&self, first: &[u8], last: &[u8]) -> u64 {
        extent(Some(&self.fields), &self.changed, (first, last))
    }

    /// Writes the layer, and has it on the disk: after the one set apart
    /// before it, if that is to be written, which it goes over then.
    ///
    /// # Errors
    ///
    /// When a file cannot be read or written: nothing is changed.
    pub fn write(self) -> Result<Shelved, PagedError> {
        let before = self.before.stack();
        let (fresh, changed) = (count(self.fresh.len()), count(self.changed.len()));
        let stack = match Plan::new(before, fresh, changed, self.tallies.weight().keys()) {
            Plan::Over { under, over, tier } => {
                let taken = with(self.fresh.clone(), &over)?;
                let layer = self.layer(self.marked(&taken, &labels()), tier)?;
                let mut stack = under;
                stack.layers.push(layer);
                stack
            }
            Plan::Into { ground, over } => {
                let taken = with(self.fresh.clone(), &over)?;
                self.grounded(ground, |bounds| self.marked(&taken, bounds))?
            }
            Plan::Anew => self.grounded(self.fields.clone(), |bounds| self.every(bounds))?,
        };
        let _first = self.coming.set(stack.clone());
        let named = Shelf {
            fields: stack.ground.names().collect(),
            tallies: self.tallies,
            layers: stack
                .layers
                .iter()
                .map(|layer| (layer.fields.ids().collect(), layer.keys))
                .collect(),
        };
        Ok(Shelved {
            turn: self.turn,
            shelf: named,
            stack,
        })
    }

    /// What every key in memory holds whose label is within `bounds`.
    fn every(&self, bounds: &Bounds) -> Leaves<'_> {
        let (start, end) = keys(bounds);
        let all = self.changed.range(start, end);
        Box::new(all.map(|(key, versions)| leaf(key, &versions.whole())))
    }

    /// What the keys of `marks` hold whose labels are within `bounds`.
    fn marked<'l>(&'l self, marks: &'l CowMap<Mark>, bounds: &Bounds) -> Leaves<'l> {
        let (start, end) = keys(bounds);
        let marks = marks.range(start, end);
        Box::new(marks.map(|(key, _mark)| match self.changed.get(key) {
            Some(versions) => leaf(key, &versions.whole()),
            None => Ok((label(key), kept(&self.fields, key)?)),
        }))
    }

    /// Writes a layer of `leaves`, of `tier`.
    fn layer(
        &self,
        leaves: impl Iterator<Item = Result<Leaf, PagedError>>,
        tier: u32,
    ) -> Result<Layer, PagedError> {
        let mut keys = 0_u64;
        let mut fields = self.fields.beside(&[], Naming::WHOLE)?;
        let counted = leaves.inspect(|_| keys = keys.saturating_add(1));
        write(&mut fields, 0..0, counted.map(|leaf| leaf.map(held)))?;
        Ok(Layer { fields, keys, tier })
    }

    /// `ground` with what changed in it, which `taken` gives within some
    /// bounds: written anew where that is much, and in a layer over it where it
    /// is little.
    fn grounded<'l>(
        &'l self,
        mut ground: Fields,
        taken: impl Fn(&Bounds) -> Leaves<'l>,
    ) -> Result<Stack, PagedError> {
        let gone = |leaf: Result<Leaf, PagedError>| {
            leaf.map(|(label, content)| (label, (!content.is_empty()).then_some(content)))
        };
        let mut layers = Vec::new();
        if ground.is_empty() {
            write(&mut ground, 0..0, taken(&labels()).map(gone))?;
            return Ok(Stack { ground, layers });
        }
        let was = ground.clone();
        let mut sparse = Vec::new();
        for (at, bounds) in was.bounds().enumerate() {
            let size = |leaf: &Result<Leaf, PagedError>| {
                let len = leaf
                    .as_ref()
                    .map(|(key, held)| key.len().saturating_add(held.len()));
                count(len.unwrap_or_default())
            };
            let changed: u64 = taken(&bounds).map(|leaf| size(&leaf)).sum();
            if changed == 0 {
                continue;
            }
            if is_little(changed, was.size(at)) {
                sparse.push(bounds);
                continue;
            }
            let merging = was.merging(at..at.saturating_add(1));
            ground.install(&written(merging, taken(&bounds).map(gone))?)?;
        }
        if !sparse.is_empty() {
            let leaves = sparse.iter().flat_map(&taken);
            layers.push(self.layer(leaves, BASE)?);
        }
        Ok(Stack { ground, layers })
    }
}

/// Whether the `changed` bytes of a field of `size` are too few for it to be
/// written anew.
const fn is_little(changed: u64, size: u64) -> bool {
    changed.saturating_mul(DENSE) < size
}

/// `marks` and the keys that `layers` hold.
fn with(mut marks: CowMap<Mark>, layers: &[Layer]) -> Result<CowMap<Mark>, PagedError> {
    let each = layers.iter();
    for leaf in each.flat_map(|layer| layer.fields.digests(Bound::Unbounded)) {
        let (label, _) = leaf?;
        let key = key_of(&label).ok_or(FieldError::Order)?;
        Mark::set(&mut marks, key);
    }
    Ok(marks)
}

/// A leaf that a layer holds: also of a key that is gone.
fn held((label, content): Leaf) -> Change {
    (label, Some(content))
}

/// Writes `changes` into the fields `which` of `fields`.
fn write(
    fields: &mut Fields,
    which: Range<usize>,
    changes: impl Iterator<Item = Result<Change, PagedError>>,
) -> Result<(), PagedError> {
    let merged = written(fields.merging(which), changes)?;
    Ok(fields.install(&merged)?)
}

/// What `merging` writes of `changes`, unless one could not be read.
fn written(
    merging: Merging,
    changes: impl Iterator<Item = Result<Change, PagedError>>,
) -> Result<Merged, PagedError> {
    let mut failed = None;
    let changes = changes.map_while(|change| change.map_err(|error| failed = Some(error)).ok());
    let merged = merging.write(changes)?;
    failed.map_or(Ok(merged), Err)
}

/// A label with what its key holds now, or none for one that is gone.
type Change = (Vec<u8>, Option<Vec<u8>>);

/// What a layer holds of `key`, which holds `versions`.
fn leaf(key: &[u8], versions: &Versions) -> Result<Leaf, PagedError> {
    let content = if versions.count() == 0 {
        Vec::new()
    } else {
        encode(versions)?
    };
    Ok((label(key), content))
}

/// What a layer holds of `key`, which `fields` hold if any does.
fn kept(fields: &Fields, key: &[u8]) -> Result<Vec<u8>, PagedError> {
    Ok(fields.get(&label(key))?.unwrap_or_default())
}

/// A layer written: see [`Housing::shelved`](super::Housing::shelved).
#[derive(Debug)]
pub struct Shelved {
    turn: u64,
    shelf: Shelf,
    stack: Stack,
}

impl Shelved {
    /// What the keys were kept as when it was started.
    #[must_use]
    pub const fn shelf(&self) -> &Shelf {
        &self.shelf
    }

    /// The fields of every key, and those of the layers over them, oldest
    /// first.
    pub(super) fn files(&self) -> (Fields, Vec<Fields>) {
        self.stack.files()
    }
}

/// What keys are kept as in their directory: which files, and in which
/// order. A state is opened from it with
/// [`Fielded::open`](super::Fielded::open).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Shelf {
    fields: Vec<StripName>,
    tallies: Tallies,
    /// The fields of each layer, oldest first, with how many keys it holds.
    layers: Vec<(Vec<FieldId>, u64)>,
}

impl Shelf {
    /// The fields of every key, in the order of their keys.
    pub(super) fn fields(&self) -> &[StripName] {
        &self.fields
    }

    /// What all the keys weighed.
    pub(super) const fn tallies(&self) -> &Tallies {
        &self.tallies
    }

    /// The fields of each of its layers, oldest first.
    pub(super) fn made_of(&self) -> impl Iterator<Item = Vec<StripName>> {
        self.layers.iter().map(|(ids, _)| whole(ids))
    }

    /// How many keys each of its layers holds, oldest first.
    pub fn layers(&self) -> impl Iterator<Item = u64> {
        self.layers.iter().map(|(_, keys)| *keys)
    }

    /// Every field it names.
    pub(super) fn ids(&self) -> impl Iterator<Item = FieldId> {
        self.fields
            .iter()
            .map(StripName::field)
            .chain(self.layered())
    }

    /// Every field its layers are made of.
    fn layered(&self) -> impl Iterator<Item = FieldId> {
        self.layers.iter().flat_map(|(ids, _)| ids).copied()
    }

    /// Writes it: `fields u32 | strip* | tallies | layers u32 | (fields u32 |
    /// number u32* | keys u64)*`.
    ///
    /// # Errors
    ///
    /// When `out` fails, or there are more than fit the counts.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        let fields = u32::try_from(self.fields.len()).map_err(io::Error::other)?;
        out.write_all(&fields.to_le_bytes())?;
        let mut names = Vec::new();
        let mut each = self.fields.iter();
        each.try_for_each(|strip| strip.encode(&mut names))?;
        out.write_all(&names)?;
        self.tallies.encode(out)?;
        let layers = u32::try_from(self.layers.len()).map_err(io::Error::other)?;
        out.write_all(&layers.to_le_bytes())?;
        self.layers.iter().try_for_each(|(ids, keys)| {
            put_ids(out, ids)?;
            out.write_all(&keys.to_le_bytes())
        })
    }

    /// Reads what [`Shelf::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let fields = reader.read::<u32>()?;
        let fields = (0..fields)
            .map(|_| StripName::decode(reader))
            .collect::<Result<_, DecodeError>>()?;
        let tallies = Tallies::decode(reader)?;
        let layers = reader.read::<u32>()?;
        let layers = (0..layers)
            .map(|_| Ok((read_ids(reader)?, reader.read()?)))
            .collect::<Result<_, DecodeError>>()?;
        Ok(Self {
            fields,
            tallies,
            layers,
        })
    }
}

fn put_ids(out: &mut dyn Write, ids: &[FieldId]) -> io::Result<()> {
    let count = u32::try_from(ids.len()).map_err(io::Error::other)?;
    out.write_all(&count.to_le_bytes())?;
    ids.iter()
        .try_for_each(|id| out.write_all(&id.get().to_le_bytes()))
}

fn read_ids(reader: &mut Reader<'_>) -> Result<Vec<FieldId>, DecodeError> {
    let count = reader.read::<u32>()?;
    (0..count)
        .map(|_| reader.read().map(FieldId::new))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{DENSE, is_little};

    #[test]
    fn a_field_is_written_anew_once_an_eighth_of_it_changed() {
        assert_eq!(DENSE, 8);
        assert!(is_little(99, 800));
        assert!(!is_little(100, 800));
    }
}
