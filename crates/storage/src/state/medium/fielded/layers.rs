//! Keeping keys through a restart: layers over their fields, each of what
//! changed since the one before.

use std::collections::{BTreeSet, VecDeque};
use std::io::{self, Write};
use std::num::NonZeroUsize;
use std::ops::Bound;
use std::sync::{Arc, OnceLock};

use oleaph_codec::{DecodeError, Reader};
use oleaph_cow::{CowMap, Mark};
use oleaph_field::{Bounds, FieldError, FieldId, Fields, Naming, StripName};

use super::label::{key_of, label, labels};
use crate::state::medium::PagedError;
use crate::state::medium::paged::{decode, encode};
use crate::state::medium::tallies::Tallies;
use crate::state::{Version, Versions};

/// How many times more keys the layers hold in all than are to be kept
/// beside the fields, before one layer of all those takes their place.
const DEPTH: u64 = 2;

/// How many layers of one [tier](Layer::tier) become one of the next, so
/// that they are few however little changes between two.
///
/// A key that changed is written again once for each tier it goes up: with
/// more layers to a tier there are fewer of those, but more files.
const FANOUT: usize = 8;

/// Into how many stretches the keys of layers are parted at most to read them
/// back: more than there are threads for, as some have more to read.
const STRETCHES: usize = 16;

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

/// The layers there are once one more is written: nothing until then.
type Coming = Arc<OnceLock<Vec<Layer>>>;

/// The layers there are to go by.
#[derive(Debug, Clone, Default)]
enum Held {
    /// None: the next is to hold every key in memory.
    #[default]
    None,
    /// Those there are once the one started last is written.
    Writing(Coming),
    /// These, oldest first.
    Layers(Vec<Layer>),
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
                Held::Writing(_) | Held::Layers(_) => Held::Writing(Coming::default()),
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

    /// Has the next layer hold every key in memory, in place of those
    /// before it.
    pub(super) fn end(&mut self) {
        self.fresh = CowMap::default();
        if let Held::Layers(held) = std::mem::take(&mut self.held) {
            self.left.extend(ids(&held).into_iter().flatten());
        }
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
        let held = Held::Writing(Coming::clone(&coming));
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
        match &self.held {
            Held::Writing(_) if shelved.turn == self.turn => {
                self.held = Held::Layers(shelved.layers.clone());
            }
            Held::Writing(_) if shelved.turn >= self.first => {}
            Held::Writing(_) | Held::Layers(_) | Held::None => {
                self.left.extend(shelved.shelf.layered());
            }
        }
        self.left.extend(&shelved.over);
    }

    /// Notes that it needs none of the files of `ids`, which are there for
    /// others.
    pub(super) fn leave(&mut self, ids: impl IntoIterator<Item = FieldId>) {
        self.left.extend(ids);
    }

    /// Takes the files of what is no longer needed, but by one of `kept` or a
    /// layer being written, out of the directory of `fields`.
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
        let needed: BTreeSet<_> = kept.chain(writing).collect();
        let left = std::mem::take(&mut self.left);
        let (still, gone): (_, BTreeSet<_>) = left.into_iter().partition(|id| needed.contains(id));
        self.left = still;
        fields.remove(&gone.into_iter().collect::<Vec<_>>())
    }

    /// Whether the next layer goes over none.
    const fn is_ended(&self) -> bool {
        matches!(self.held, Held::None)
    }

    /// The layers that `shelf` names over `fields`, and what the keys held
    /// that changed since those were gathered: they are read in several
    /// threads, a stretch of the keys in each.
    pub(super) fn open(
        fields: &Fields,
        shelf: &Shelf,
        newest: Version,
    ) -> Result<(Self, CowMap<Versions>), PagedError> {
        let mut layers: Vec<Layer> = Vec::with_capacity(shelf.layers.len());
        for (ids, keys) in &shelf.layers {
            layers.push(Layer {
                fields: fields.beside(&whole(ids), Naming::WHOLE)?,
                keys: *keys,
                tier: if layers.is_empty() { BASE } else { 0 },
            });
        }
        let read = |stretch: Bounds| {
            let mut held = CowMap::default();
            for layer in &layers {
                put(&mut held, &layer.fields, &stretch, newest)?;
            }
            if fields.is_empty() {
                held.retain(|_, versions: &mut Versions| versions.count() > 0);
            }
            Ok::<_, PagedError>(held)
        };
        let mut changed = CowMap::default();
        for held in oleaph_hands::split(stretches(&layers), oleaph_hands::most(), read)? {
            changed.join(held);
        }
        let opened = Self {
            held: Held::Layers(layers),
            ..Self::default()
        };
        Ok((opened, changed))
    }
}

/// Stretches of the labels of keys, in order, that weigh about the same in
/// `layers`: each is of some fields of the layer that has the most.
fn stretches(layers: &[Layer]) -> Vec<Bounds> {
    let fields = layers.iter().map(|layer| layer.fields.bounds().collect());
    let fields: Vec<Bounds> = fields.max_by_key(Vec::len).unwrap_or_default();
    let every = fields.len().div_ceil(STRETCHES).max(1);
    // The first takes what other layers have before it.
    let cuts = fields.iter().step_by(every).skip(1);
    let all = labels();
    let mut from = all.start().to_vec();
    let mut stretches = Vec::new();
    for cut in cuts.map(Bounds::start) {
        let start = std::mem::replace(&mut from, cut.to_vec());
        stretches.push(Bounds::new(start, Some(cut.to_vec())));
    }
    stretches.push(Bounds::new(from, all.end().map(<[u8]>::to_vec)));
    stretches
}

/// The names of the fields `ids`, all of each.
fn whole(ids: &[FieldId]) -> Vec<StripName> {
    ids.iter().copied().map(StripName::from).collect()
}

/// The fields each of `layers` is made of.
fn ids(layers: &[Layer]) -> Vec<Vec<FieldId>> {
    let fields = layers.iter().map(|layer| layer.fields.ids().collect());
    fields.collect()
}

/// `len` as a count of keys.
fn count(len: usize) -> u64 {
    u64::try_from(len).unwrap_or(u64::MAX)
}

/// Puts what the keys of `layer` held whose labels are within `stretch` into
/// `changed`.
fn put(
    changed: &mut CowMap<Versions>,
    layer: &Fields,
    stretch: &Bounds,
    newest: Version,
) -> Result<(), PagedError> {
    for leaf in layer.leaves(Bound::Included(stretch.start())) {
        let (label, content) = leaf?;
        if stretch.end().is_some_and(|end| label.as_slice() >= end) {
            break;
        }
        let key = key_of(&label).ok_or(FieldError::Order)?;
        let held = if content.is_empty() {
            Versions::default()
        } else {
            decode(&content, newest)?
        };
        changed.update(key, |versions| *versions = held);
    }
    Ok(())
}

/// Which keys a layer takes.
#[derive(Debug)]
enum Taken {
    /// Every one in memory.
    All,
    /// These, wherever they are, and those of the layers it takes the
    /// place of.
    Keys(CowMap<Mark>),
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

/// How a layer goes by those before it.
#[derive(Debug)]
struct Plan {
    /// The layers it goes over, and those it takes the place of.
    under: Vec<Layer>,
    over: Vec<Layer>,
    taken: Taken,
    tier: u32,
}

impl Plan {
    /// That of one of the keys `fresh`, over the layers `before`, where
    /// `changed` keys are in memory: as many as it is to hold without any
    /// before.
    fn new(before: Held, fresh: CowMap<Mark>, changed: usize) -> Self {
        let layers = match before {
            Held::Layers(layers) => layers,
            // One that was not written is of no use, and nor is what changed
            // since: this one holds all that it did.
            Held::Writing(coming) => coming.get().cloned().unwrap_or_default(),
            Held::None => Vec::new(),
        };
        let most = count(changed).saturating_mul(DEPTH);
        let keys = layers.iter().map(|layer| layer.keys).sum::<u64>();
        if layers.is_empty() || keys.saturating_add(count(fresh.len())) > most {
            return Self {
                under: Vec::new(),
                over: layers,
                taken: Taken::All,
                tier: BASE,
            };
        }
        let mut under = layers;
        let (over, tier) = youngest(&mut under);
        Self {
            under,
            over,
            taken: Taken::Keys(fresh),
            tier,
        }
    }
}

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
        let plan = Plan::new(self.before, self.fresh, self.changed.len());
        let mut layers = plan.under;
        let mut keys = 0_u64;
        let mut failed = None;
        let mut take = |leaf: Result<_, PagedError>| {
            keys = keys.saturating_add(1);
            leaf.map_err(|error| failed = Some(error)).ok()
        };
        let mut fields = self.fields.beside(&[], Naming::WHOLE)?;
        let merging = fields.merging(0..0);
        let merged = match plan.taken {
            Taken::All => {
                let all = self.changed.range(Bound::Unbounded, Bound::Unbounded);
                let leaves = all.map(|(key, versions)| leaf(key, &versions.whole()));
                merging.write(leaves.map_while(&mut take))
            }
            Taken::Keys(mut fresh) => {
                let over = plan.over.iter();
                for leaf in over.flat_map(|layer| layer.fields.leaves(Bound::Unbounded)) {
                    let (label, _) = leaf?;
                    let key = key_of(&label).ok_or(FieldError::Order)?;
                    Mark::set(&mut fresh, key);
                }
                let marks = fresh.range(Bound::Unbounded, Bound::Unbounded);
                let leaves = marks.map(|(key, _mark)| match self.changed.get(key) {
                    Some(versions) => leaf(key, &versions.whole()),
                    None => Ok((label(key), Some(kept(&self.fields, key)?))),
                });
                merging.write(leaves.map_while(&mut take))
            }
        }?;
        if let Some(error) = failed {
            return Err(error);
        }
        fields.install(&merged)?;
        let tier = plan.tier;
        layers.push(Layer { fields, keys, tier });
        let _first = self.coming.set(layers.clone());
        let named = Shelf {
            fields: self.fields.names().collect(),
            tallies: self.tallies,
            layers: ids(&layers)
                .into_iter()
                .zip(layers.iter().map(|layer| layer.keys))
                .collect(),
        };
        Ok(Shelved {
            turn: self.turn,
            fields: self.fields,
            shelf: named,
            layers,
            over: ids(&plan.over).into_iter().flatten().collect(),
        })
    }
}

/// What a layer holds of `key`, which holds `versions`.
fn leaf(key: &[u8], versions: &Versions) -> Result<(Vec<u8>, Option<Vec<u8>>), PagedError> {
    let content = if versions.count() == 0 {
        Vec::new()
    } else {
        encode(versions)?
    };
    Ok((label(key), Some(content)))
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
    /// The fields the layers go over.
    fields: Fields,
    layers: Vec<Layer>,
    /// The fields of the layers it took the place of.
    over: Vec<FieldId>,
}

impl Shelved {
    /// What the keys were kept as when it was started.
    #[must_use]
    pub const fn shelf(&self) -> &Shelf {
        &self.shelf
    }

    /// The fields of the keys as they were then, and those of the layers
    /// over them, oldest first.
    pub(super) fn files(&self) -> (Fields, Vec<Fields>) {
        let layers = self.layers.iter().map(|layer| layer.fields.clone());
        (self.fields.clone(), layers.collect())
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
    /// The fields the keys were gathered in, in the order of their keys.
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
