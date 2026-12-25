//! Keeping keys through a restart: layers over their fields, each of what
//! changed since the one before.

use std::collections::BTreeSet;
use std::io::{self, Write};
use std::num::NonZeroUsize;
use std::ops::Bound;

use oleaph_codec::{DecodeError, Reader};
use oleaph_field::{FieldError, FieldId, Fields, Naming};

use super::label::{key_of, label};
use crate::state::medium::PagedError;
use crate::state::medium::cow::{CowMap, HEAD, Pack, Parts, Weigh, Weight};
use crate::state::medium::paged::{decode, encode};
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

/// The layers there are to go by.
#[derive(Debug, Clone, Default)]
enum Held {
    /// None: the next is to hold every key in memory.
    #[default]
    None,
    /// Those of the layer being written, once it is added: it is the one
    /// started at this turn.
    Writing(u64),
    /// These, oldest first.
    Layers(Vec<Layer>),
}

/// That a key is of a set.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Mark;

impl Mark {
    /// Has `key` be of the set `marks`.
    fn set(marks: &mut CowMap<Self>, key: &[u8]) {
        marks.update(key, |_mark| {});
    }
}

impl Weigh for Mark {
    fn weight(&self, _key: &[u8]) -> Weight {
        Weight::new(1, 0)
    }
}

impl Pack for Mark {
    fn pack(&self) -> Option<Parts<'_>> {
        Some(([0; HEAD], &[]))
    }

    fn unpack(_nothing: Parts<'_>) -> Self {
        Self
    }

    fn weight_of(_nothing: Parts<'_>, key: &[u8]) -> Weight {
        Self.weight(key)
    }
}

/// What a [`Fielded`] knows of its layers.
#[derive(Debug, Clone, Default)]
pub(super) struct Layers {
    held: Held,
    /// How many layers were started.
    turn: u64,
    /// The keys that changed since the last was started.
    fresh: CowMap<Mark>,
    /// The fields that are no longer of the state nor of its layers, whose
    /// files are still there.
    left: Vec<FieldId>,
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
                Held::Writing(_) | Held::Layers(_) => Held::Writing(self.turn),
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
    /// which weigh `weight` in all, or `changed`.
    pub(super) fn next(
        &mut self,
        (fields, weight): (&Fields, Weight),
        changed: &CowMap<Versions>,
    ) -> Shelving {
        let fresh = std::mem::take(&mut self.fresh);
        self.turn = self.turn.saturating_add(1);
        let held = std::mem::replace(&mut self.held, Held::Writing(self.turn));
        let most = count(changed.len()).saturating_mul(DEPTH);
        let whole = |layers: &Vec<Layer>| {
            let keys = layers.iter().map(|layer| layer.keys).sum::<u64>();
            keys.saturating_add(count(fresh.len())) > most
        };
        let (under, (over, tier), taken) = match held {
            Held::Layers(mut held) if !whole(&held) => {
                let over = youngest(&mut held);
                (held, over, Taken::Keys(fresh))
            }
            Held::Layers(held) => (Vec::new(), (held, BASE), Taken::All),
            Held::None | Held::Writing(_) => (Vec::new(), (Vec::new(), BASE), Taken::All),
        };
        Shelving {
            turn: self.turn,
            fields: fields.clone(),
            weight,
            changed: changed.clone(),
            under,
            over,
            taken,
            tier,
        }
    }

    /// Adds the layer that was written, unless another was started or they
    /// [ended](Self::end) since.
    pub(super) fn add(&mut self, shelved: &Shelved) {
        if matches!(self.held, Held::Writing(turn) if turn == shelved.turn) {
            self.held = Held::Layers(shelved.layers.clone());
        } else {
            self.left.extend(shelved.shelf.layered());
        }
        self.left.extend(&shelved.over);
    }

    /// Notes that it needs none of the files of `ids`, which are there for
    /// others.
    pub(super) fn leave(&mut self, ids: impl IntoIterator<Item = FieldId>) {
        self.left.extend(ids);
    }

    /// Takes the files of what is no longer needed, but by one of `kept`,
    /// out of the directory of `fields`: none while a layer is being
    /// written, which may need others.
    pub(super) fn clear(&mut self, fields: &Fields, kept: &[&Shelf]) -> Result<(), FieldError> {
        if !matches!(self.held, Held::Layers(_)) {
            return Ok(());
        }
        let needed: BTreeSet<_> = kept.iter().flat_map(|shelf| shelf.ids()).collect();
        let left = std::mem::take(&mut self.left);
        let (still, gone): (Vec<_>, Vec<_>) = left.into_iter().partition(|id| needed.contains(id));
        self.left = still;
        fields.remove(&gone)
    }

    /// The layers that `shelf` names over `fields`, and what the keys held
    /// that changed since those were gathered.
    pub(super) fn open(
        fields: &Fields,
        shelf: &Shelf,
        newest: Version,
    ) -> Result<(Self, CowMap<Versions>), PagedError> {
        let mut layers = Vec::with_capacity(shelf.layers.len());
        let mut changed = CowMap::default();
        for (ids, keys) in &shelf.layers {
            let layer = fields.beside(ids, Naming::WHOLE)?;
            put(&mut changed, &layer, newest)?;
            layers.push(Layer {
                fields: layer,
                keys: *keys,
                tier: if layers.is_empty() { BASE } else { 0 },
            });
        }
        if fields.is_empty() {
            changed.retain(|_, versions: &mut Versions| versions.count() > 0);
        }
        let opened = Self {
            held: Held::Layers(layers),
            ..Self::default()
        };
        Ok((opened, changed))
    }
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

/// Puts what the keys of `layer` held into `changed`.
fn put(changed: &mut CowMap<Versions>, layer: &Fields, newest: Version) -> Result<(), PagedError> {
    for leaf in layer.leaves(Bound::Unbounded) {
        let (label, content) = leaf?;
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
    weight: Weight,
    changed: CowMap<Versions>,
    /// The layers it goes over, and those it takes the place of.
    under: Vec<Layer>,
    over: Vec<Layer>,
    taken: Taken,
    tier: u32,
}

impl Shelving {
    /// Writes the layer, and has it on the disk.
    ///
    /// # Errors
    ///
    /// When a file cannot be read or written: nothing is changed.
    pub fn write(self) -> Result<Shelved, PagedError> {
        let mut layers = self.under;
        let mut keys = 0_u64;
        let mut failed = None;
        let mut take = |leaf: Result<_, PagedError>| {
            keys = keys.saturating_add(1);
            leaf.map_err(|error| failed = Some(error)).ok()
        };
        let mut fields = self.fields.beside(&[], Naming::WHOLE)?;
        let merging = fields.merging(0..0);
        let merged = match self.taken {
            Taken::All => {
                let all = self.changed.range(Bound::Unbounded, Bound::Unbounded);
                let leaves = all.map(|(key, versions)| leaf(key, &versions.whole()));
                merging.write(leaves.map_while(&mut take))
            }
            Taken::Keys(mut fresh) => {
                let over = self.over.iter();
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
        let tier = self.tier;
        layers.push(Layer { fields, keys, tier });
        let named = Shelf {
            fields: self.fields.ids().collect(),
            weight: self.weight,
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
            over: ids(&self.over).into_iter().flatten().collect(),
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
    fields: Vec<FieldId>,
    weight: Weight,
    /// The fields of each layer, oldest first, with how many keys it holds.
    layers: Vec<(Vec<FieldId>, u64)>,
}

impl Shelf {
    /// The fields the keys were gathered in, in the order of their keys.
    pub(super) fn fields(&self) -> &[FieldId] {
        &self.fields
    }

    /// What all the keys weighed together, if some were gathered.
    pub(super) const fn weight(&self) -> Weight {
        self.weight
    }

    /// The fields of each of its layers, oldest first.
    pub(super) fn made_of(&self) -> impl Iterator<Item = &[FieldId]> {
        self.layers.iter().map(|(ids, _)| ids.as_slice())
    }

    /// How many keys each of its layers holds, oldest first.
    pub fn layers(&self) -> impl Iterator<Item = u64> {
        self.layers.iter().map(|(_, keys)| *keys)
    }

    /// Every field it names.
    pub(super) fn ids(&self) -> impl Iterator<Item = FieldId> {
        self.fields.iter().copied().chain(self.layered())
    }

    /// Every field its layers are made of.
    fn layered(&self) -> impl Iterator<Item = FieldId> {
        self.layers.iter().flat_map(|(ids, _)| ids).copied()
    }

    /// Writes it: `fields | weight [u64; 3] | layers u32 | (fields | keys
    /// u64)*`, each of `fields` a count, `u32`, and their numbers, `u32`.
    ///
    /// # Errors
    ///
    /// When `out` fails, or there are more than fit the counts.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        put_ids(out, &self.fields)?;
        for part in self.weight.parts() {
            out.write_all(&part.to_le_bytes())?;
        }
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
        let fields = read_ids(reader)?;
        let weight = Weight::from([reader.read()?, reader.read()?, reader.read()?]);
        let layers = reader.read::<u32>()?;
        let layers = (0..layers)
            .map(|_| Ok((read_ids(reader)?, reader.read()?)))
            .collect::<Result<_, DecodeError>>()?;
        Ok(Self {
            fields,
            weight,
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
    use super::{HEAD, Mark, Pack as _, Weigh as _, Weight};

    #[test]
    fn a_mark_takes_no_more_than_its_key() {
        assert_eq!(Mark.pack(), Some(([0; HEAD], [].as_slice())));
        assert_eq!(Mark::unpack(([0; HEAD], &[])), Mark);
        assert_eq!(Mark.weight(b"key"), Weight::new(1, 0), "one key");
        let parts = Mark.pack().unwrap();
        assert_eq!(Mark::weight_of(parts, b"key"), Weight::new(1, 0), "packed");
    }
}
