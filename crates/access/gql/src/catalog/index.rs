//! Indexes: which vertices or edges of a label have which values under some
//! properties.
//!
//! The entries of an index are keys of the space, in the order of their
//! values, wherever that is: not beside the vertices they tell of, so that
//! one look finds all that have a value. They change in the transaction
//! that changes the vertex. An edge is changed where the vertex is that it
//! leaves: what is said of a vertex here holds of that one.
//!
//! Nobody is told when the catalog says of an index that it is to be kept,
//! or no more. Each partition keeps a mark beside its vertices instead, the
//! [`Mark`] of the newest [`Indexes`] that anyone changed them by, which a
//! transaction that changes one reads and raises. `specs/indexes` has the
//! rules, and checks that an index is trusted only while it is whole.

pub(crate) mod by;
mod called;
pub(crate) mod contents;
pub(crate) mod entry;
pub(crate) mod farness;
pub(crate) mod fence;
mod id;
pub(crate) mod part;
pub(crate) mod readable;
pub(crate) mod scoring;

use lara_graph::{EdgeLabel, NodeLabel};
use leaph_gql::Value;
use oleaph_codec::{DecodeError, Reader, put_count};
use oleaph_data::{PropertyId, Reading, Record};
use oleaph_graph::{GlobalVertexId, Vgp};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use self::by::By;
use self::called::Called;
pub use self::contents::Contents;
use self::contents::terms;
use self::entry::{Layout, Place, Seen, Stretch, Upkeep};
use self::fence::Fences;
pub use self::id::IndexId;
use self::part::{Extent, Part, Reckons, Unordered};
use self::readable::Readable;
use super::mark::Mark;
use super::name::Name;
use super::permit::visible::Visible;
use crate::catalog::layout::Numbered;
use crate::catalog::source::Clause;

/// How many vertices an index lets have one value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[expect(clippy::exhaustive_enums, reason = "there is no other")]
pub enum Sharing {
    /// As many as there are.
    Many,
    /// One, unless something of the value is a NULL.
    One,
    /// One, whatever is a NULL: to it, NULL is a value as any other.
    Alone,
}

/// What an index finds what carries its label by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[expect(clippy::exhaustive_enums, reason = "there is no other")]
pub enum Finds {
    /// By their values, each of which so many may have.
    Values(Sharing),
    /// By how well what it reads under its property goes with something: these
    /// are vertices, and it is one property.
    Read(Reading),
    /// By what is in the arrays and documents that they have.
    Contents(Contents),
}

impl Finds {
    /// Whether a statement that drops an index calls one that finds things so as
    /// it calls one that finds them as `other`.
    pub(super) const fn is_called_as(self, other: Self) -> bool {
        match (self, other) {
            (Self::Values(Sharing::Many), Self::Values(Sharing::Many))
            | (Self::Values(Sharing::One), Self::Values(Sharing::One))
            | (Self::Values(Sharing::Alone), Self::Values(Sharing::Alone))
            | (Self::Contents(_), Self::Contents(_)) => true,
            (Self::Read(one), Self::Read(other)) => {
                matches!(one, Reading::Words) == matches!(other, Reading::Words)
            }
            (Self::Values(_) | Self::Contents(_) | Self::Read(_), _) => false,
        }
    }
}

impl From<Sharing> for Finds {
    fn from(sharing: Sharing) -> Self {
        Self::Values(sharing)
    }
}

impl From<Reading> for Finds {
    fn from(reading: Reading) -> Self {
        Self::Read(reading)
    }
}

/// An index that tells how well vertices go with something.
#[derive(Debug, Clone)]
pub(crate) struct Nearing {
    /// Its number.
    pub index: IndexId,
    /// The label of those that it is of.
    pub label: NodeLabel,
    /// What it reads of them.
    pub reading: Reading,
    /// What else it has of each that whoever asks sees of all: these alone may
    /// say which it is to tell of.
    pub beside: Arc<[PropertyId]>,
}

/// What a query may look for in an index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sought {
    /// Whatever it has in order.
    Any,
    /// What has one value under each of its properties: how long it takes to
    /// look through more would tell how many there are of what is hidden.
    One,
    /// Whatever it has in order: it has nothing but what is seen, for it is made
    /// of the parts of others where that lies ([`fence`]).
    Seen,
}

/// Whom an index is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[expect(clippy::exhaustive_enums, reason = "there is no third")]
pub enum Purpose {
    /// Whoever made it by its name.
    Asked,
    /// The rows that name others by a [`Reference`](crate::Reference), to be
    /// found when one of those changes. Nobody is told of it, and what it is
    /// called is in nobody's way.
    Referring,
}

/// How far an index has come, the first first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[expect(clippy::exhaustive_enums, reason = "the spec has no other")]
pub enum Phase {
    /// Writers keep it, and what was there before is being added.
    Building,
    /// Queries read it as well.
    Ready,
    /// Queries read it no more. Writers keep it still, for the readers that
    /// do not know better.
    Leaving,
    /// Writers do not keep it either, and its entries go.
    Gone,
}

impl Phase {
    /// Whether an index stays, or will come to: it is not on its way out.
    fn is_staying(self) -> bool {
        self < Self::Leaving
    }

    /// Whether whoever changes a vertex changes its entry.
    const fn is_kept(self) -> bool {
        match self {
            Self::Building | Self::Ready | Self::Leaving => true,
            Self::Gone => false,
        }
    }

    /// Whether an index goes from here to `next`.
    const fn leads_to(self, next: Self) -> bool {
        matches!(
            (self, next),
            (Self::Building, Self::Ready | Self::Leaving)
                | (Self::Ready, Self::Leaving)
                | (Self::Leaving, Self::Gone)
        )
    }

    const fn tag(self) -> u8 {
        match self {
            Self::Building => 0,
            Self::Ready => 1,
            Self::Leaving => 2,
            Self::Gone => 3,
        }
    }

    const fn of(tag: u8) -> Option<Self> {
        match tag {
            0 => Some(Self::Building),
            1 => Some(Self::Ready),
            2 => Some(Self::Leaving),
            3 => Some(Self::Gone),
            _ => None,
        }
    }
}

/// Which end of an edge a vertex is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[expect(clippy::exhaustive_enums, reason = "an edge has two")]
pub enum End {
    /// The one it leaves.
    From,
    /// The one it comes to.
    To,
}

/// What carries the label of an index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[expect(clippy::exhaustive_enums, reason = "a graph has nothing else")]
pub enum Carriers {
    /// Vertices.
    Nodes(NodeLabel),
    /// Edges, whichever way a query goes along them.
    Edges(EdgeLabel),
    /// The edges of each vertex that is this end of them, by themselves.
    EdgesAt(End, EdgeLabel),
}

impl Carriers {
    /// The label of the edges, unless they are vertices.
    pub(crate) const fn edges(self) -> Option<EdgeLabel> {
        match self {
            Self::Nodes(_) => None,
            Self::Edges(label) | Self::EdgesAt(_, label) => Some(label),
        }
    }

    pub(super) const fn number(self) -> u16 {
        match self {
            Self::Nodes(label) => label.id(),
            Self::Edges(label) | Self::EdgesAt(_, label) => label.id(),
        }
    }

    const fn tag(self) -> u8 {
        match self {
            Self::Nodes(_) => 0,
            Self::Edges(_) => 1,
            Self::EdgesAt(End::From, _) => 2,
            Self::EdgesAt(End::To, _) => 3,
        }
    }

    const fn of(tag: u8, number: u16) -> Option<Self> {
        match tag {
            0 => Some(Self::Nodes(NodeLabel::new(number))),
            1 => Some(Self::Edges(EdgeLabel::new(number))),
            2 => Some(Self::EdgesAt(End::From, EdgeLabel::new(number))),
            3 => Some(Self::EdgesAt(End::To, EdgeLabel::new(number))),
            _ => None,
        }
    }
}

impl From<NodeLabel> for Carriers {
    fn from(label: NodeLabel) -> Self {
        Self::Nodes(label)
    }
}

impl From<EdgeLabel> for Carriers {
    fn from(label: EdgeLabel) -> Self {
        Self::Edges(label)
    }
}

/// An index of the vertices or the edges that carry a label by what they have
/// under some properties, or by what comes of those. One that has nothing under
/// the first is not in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Index {
    called: Called,
    /// What else it is called, by whoever asked for one of the same: it is kept
    /// once.
    others: Vec<Called>,
    of: Carriers,
    /// Only those that this is true of.
    only: Option<Clause>,
    finds: Finds,
    sought: Sought,
    purpose: Purpose,
    phase: Phase,
    /// The mark of the [`Indexes`] that first had it at its phase.
    since: Mark,
}

/// One value for each that an index goes by, `None` for NULL.
type Kept<'r> = Vec<Option<Cow<'r, [u8]>>>;

impl Index {
    /// One of the vertices with `label` that only someone has who sees some of
    /// them, `by` some properties, which is there `since` a mark.
    fn fenced((label, by): (NodeLabel, By), since: Mark) -> Self {
        Self {
            called: Called::new(IndexId::new(0), Name::numbered(0), by.into()),
            others: Vec::new(),
            of: label.into(),
            only: None,
            finds: Sharing::Many.into(),
            sought: Sought::Seen,
            purpose: Purpose::Referring,
            phase: Phase::Ready,
            since,
        }
    }

    /// What it is called, before anything else.
    #[must_use]
    pub const fn name(&self) -> &Name {
        self.called.name()
    }

    /// All that it is called.
    fn names(&self) -> impl Iterator<Item = &Called> {
        std::iter::once(&self.called).chain(&self.others)
    }

    /// It once for each name, as if it had no other, with the number that tells
    /// that one from all others.
    fn each(&self) -> impl Iterator<Item = (IndexId, Self)> {
        self.names()
            .map(|called| (called.number(), self.alone(called)))
    }

    /// It, `called` that alone.
    fn alone(&self, called: &Called) -> Self {
        Self {
            called: called.clone(),
            others: Vec::new(),
            ..self.clone()
        }
    }

    /// It, once it goes by `name` no more; `None` where it goes by nothing
    /// else, or not by that.
    fn without(&self, name: &Name) -> Option<Self> {
        let mut left = self.names().filter(|called| called.name() != name).cloned();
        let called = left.next()?;
        let others: Vec<_> = left.collect();
        (others.len() < self.others.len()).then(|| Self {
            called,
            others,
            ..self.clone()
        })
    }

    /// What it is of.
    #[must_use]
    pub const fn carriers(&self) -> Carriers {
        self.of
    }

    /// By whose values it has them in order.
    #[must_use]
    pub const fn by(&self) -> &By<Part> {
        self.called.by()
    }

    /// What `told` says of what is true of all that it has, where that is not all
    /// that carries its label.
    #[must_use]
    pub fn among<T>(&self, told: impl FnOnce(&Clause) -> T) -> Option<T> {
        self.only.as_ref().map(told)
    }

    /// The properties that it goes by, where it is of all that has something
    /// under the first of them; `None` where something is computed for it.
    #[must_use]
    pub fn plain(&self) -> Option<By> {
        if self.only.is_some() {
            return None;
        }
        self.by().by(Part::property)
    }

    /// Whether what has the same under all of `by` lies together in it, and
    /// whatever has something there is.
    pub(super) fn leads(&self, by: &By) -> bool {
        let is_whole = self.only.is_none() && matches!(self.finds, Finds::Values(_));
        is_whole && self.by().leads(&by.clone().into())
    }

    /// Whether what it has of something is up to `property`.
    pub(crate) fn has(&self, property: PropertyId) -> bool {
        self.properties().contains(&property)
    }

    /// The properties that what it has of something is up to.
    pub(crate) fn properties(&self) -> BTreeSet<PropertyId> {
        let by = self.by().parts().flat_map(Part::properties);
        let only = self.only.iter().flat_map(Clause::properties);
        let beside = match self.finds {
            Finds::Values(_) | Finds::Contents(_) => &[],
            Finds::Read(_) => self.by().beside(),
        };
        by.chain(only).chain(beside.iter().copied()).collect()
    }

    /// Whether it was declared to say something of `property`.
    pub(super) fn tells_of(&self, property: PropertyId) -> bool {
        self.has(property) || self.by().beside().contains(&property)
    }

    /// What is computed for it.
    pub(crate) fn clauses(&self) -> impl Iterator<Item = &Clause> {
        let computed = self.by().parts().filter_map(Part::clause);
        computed.chain(&self.only)
    }

    /// It, where `restate` says each clause again that it goes by; `None` where
    /// that says nothing of one.
    fn restated(&self, restate: impl Fn(&Clause) -> Option<Clause>) -> Option<Self> {
        let again = |called: &Called| {
            let by = called.by().by(|part| match part {
                Part::Property(property) => Some(Part::Property(*property)),
                Part::Computed(clause) => restate(clause).map(Part::Computed),
            });
            Some(Called::new(called.number(), called.name().clone(), by?))
        };
        let only = self.only.as_ref().map(&restate);
        Some(Self {
            called: again(&self.called)?,
            others: self.others.iter().map(again).collect::<Option<_>>()?,
            only: only.map_or(Some(None), |only| only.map(Some))?,
            ..self.clone()
        })
    }

    /// How many may have one value.
    #[must_use]
    pub const fn sharing(&self) -> Sharing {
        match self.finds {
            Finds::Values(sharing) => sharing,
            Finds::Read(_) | Finds::Contents(_) => Sharing::Many,
        }
    }

    /// What it finds them by.
    #[must_use]
    pub const fn finds(&self) -> Finds {
        self.finds
    }

    /// Whether it can find what it is of by what it says.
    fn is_sound(&self) -> bool {
        match self.finds {
            Finds::Values(_) => true,
            Finds::Contents(_) => !matches!(self.of, Carriers::EdgesAt(..)),
            Finds::Read(_) => matches!(self.of, Carriers::Nodes(_)) && self.text().is_some(),
        }
    }

    /// Whom it is for.
    #[must_use]
    pub const fn purpose(&self) -> Purpose {
        self.purpose
    }

    /// How far it has come.
    #[must_use]
    pub const fn phase(&self) -> Phase {
        self.phase
    }

    /// The mark of the catalog in which it came that far.
    pub(crate) const fn since(&self) -> Mark {
        self.since
    }

    /// Whether whoever last changed a partition marked `mark` knew how far
    /// it has come. The next phase begins once that is so of them all.
    fn is_known_by(&self, mark: Mark) -> bool {
        self.since <= mark
    }

    /// The vertex that its entry at `key`, which keeps `value`, tells of.
    #[must_use]
    pub fn vertex(&self, key: &[u8], value: &[u8]) -> Option<GlobalVertexId> {
        entry::vertex(key, value)
    }

    /// The edge that its entry at `key`, which keeps `value`, tells of.
    #[must_use]
    pub fn edge(&self, key: &[u8], value: &[u8]) -> Option<Numbered> {
        let label = self.of.edges()?;
        match self.layout() {
            Layout::Whole(_) | Layout::Words => entry::edge(label, key, value),
            Layout::At(end) => entry::near(label, end, (key, value)),
        }
    }

    /// Where the entries lie that it has as number `id`, each stretch with a
    /// partition whose shard holds what it begins with: those that lie beside
    /// vertices, for `partitions`.
    pub(super) fn stretches(&self, id: IndexId, partitions: &[Vgp]) -> Vec<(Vgp, Stretch)> {
        entry::stretches(id, self.layout(), partitions)
    }

    /// Appends `called | carriers u8 | label u16 | use u8 | reading? | purpose u8 |
    /// phase u8 | since u64 | is partial u8 | clause? | count u32 | called * count`.
    fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        self.called.encode(out)?;
        out.push(self.of.tag());
        out.extend_from_slice(&self.of.number().to_le_bytes());
        out.push(self.use_tag());
        if let Finds::Read(reading) = self.finds {
            out.extend_from_slice(&reading.to_bytes());
        }
        out.push(match self.purpose {
            Purpose::Asked => 0,
            Purpose::Referring => 1,
        });
        out.push(self.phase.tag());
        out.extend_from_slice(&self.since.encode());
        out.push(u8::from(self.only.is_some()));
        if let Some(only) = &self.only {
            only.encode(out)?;
        }
        put_count(out, self.others.len())?;
        self.others.iter().try_for_each(|other| other.encode(out))
    }

    /// Reads what [`Self::encode`] wrote.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let called = Called::decode(reader)?;
        let of = Carriers::of(reader.read()?, reader.read()?).ok_or(DecodeError::Invalid)?;
        let (finds, sought) = match reader.read()? {
            Self::READ => {
                let reading = Reading::from_bytes(reader.read()?).ok_or(DecodeError::Invalid)?;
                (Finds::Read(reading), Sought::Any)
            }
            tag => Self::use_of(tag).ok_or(DecodeError::Invalid)?,
        };
        let mut index = Self {
            called,
            others: Vec::new(),
            of,
            only: None,
            finds,
            sought,
            purpose: match reader.read::<u8>()? {
                0 => Purpose::Asked,
                1 => Purpose::Referring,
                _ => return Err(DecodeError::Invalid),
            },
            phase: Phase::of(reader.read()?).ok_or(DecodeError::Invalid)?,
            since: Mark::read(reader)?,
        };
        index.only = match reader.read::<u8>()? {
            0 => None,
            1 => Some(Clause::decode(reader)?),
            _ => return Err(DecodeError::Invalid),
        };
        for _ in 0..reader.read::<u32>()? {
            let other = Called::decode(reader)?;
            if index.purpose != Purpose::Asked || !other.by().is_like(index.by()) {
                return Err(DecodeError::Invalid);
            }
            index.others.push(other);
        }
        index
            .is_sound()
            .then_some(index)
            .ok_or(DecodeError::Invalid)
    }

    /// The label of the vertices that are all it tells of, where some of them
    /// may be hidden from whoever looks into it.
    pub(crate) fn secret(&self) -> Option<NodeLabel> {
        match self.carriers() {
            Carriers::Nodes(label) if self.sought != Sought::Any => Some(label),
            Carriers::Nodes(_) | Carriers::Edges(_) | Carriers::EdgesAt(..) => None,
        }
    }

    /// The number of that of one that reads something, which comes after it.
    const READ: u8 = 3;

    /// The number of what it can be used for.
    const fn use_tag(&self) -> u8 {
        match (self.finds, self.sought) {
            (Finds::Values(Sharing::Many), Sought::Any | Sought::One) => 0,
            (Finds::Values(Sharing::One), Sought::Any) => 1,
            (Finds::Values(Sharing::One), Sought::One) => 2,
            (Finds::Read(_), _) => Self::READ,
            (Finds::Values(_), Sought::Seen) => 4,
            (Finds::Values(Sharing::Alone), Sought::Any) => 5,
            (Finds::Values(Sharing::Alone), Sought::One) => 6,
            (Finds::Contents(Contents::Keyed), _) => 7,
            (Finds::Contents(Contents::Valued), _) => 8,
        }
    }

    /// What `tag` says it can be used for, where that says all.
    const fn use_of(tag: u8) -> Option<(Finds, Sought)> {
        match tag {
            0 => Some((Finds::Values(Sharing::Many), Sought::Any)),
            1 => Some((Finds::Values(Sharing::One), Sought::Any)),
            2 => Some((Finds::Values(Sharing::One), Sought::One)),
            4 => Some((Finds::Values(Sharing::Many), Sought::Seen)),
            5 => Some((Finds::Values(Sharing::Alone), Sought::Any)),
            6 => Some((Finds::Values(Sharing::Alone), Sought::One)),
            7 => Some((Finds::Contents(Contents::Keyed), Sought::Any)),
            8 => Some((Finds::Contents(Contents::Valued), Sought::Any)),
            _ => None,
        }
    }

    /// It, as whoever sees what is `visible` may look into it; `None` where
    /// they may not. Its entries tell of what has its label: where some of
    /// that is hidden, only a look for the one that may have a value tells of
    /// no other. Those of edges would tell of the ones whose ends are hidden.
    /// One of words is asked of the texts that are seen, whichever these are.
    fn seen(&self, visible: &Visible) -> Option<Self> {
        let Carriers::Nodes(label) = self.carriers() else {
            return None;
        };
        let showing =
            |called: &Called| called.showing(|property| visible.nodes_may_show(label, property));
        let seen = || Self {
            called: showing(&self.called),
            others: self.others.iter().map(showing).collect(),
            ..self.clone()
        };
        if let (Finds::Read(_), Some(text)) = (self.finds, self.text()) {
            let has_some = visible.has_nodes(label) && visible.nodes_may_show(label, text);
            let mut beside = self.by().beside().iter();
            // What is hidden of some would tell by what is found that it is there.
            let sought = if beside.all(|property| visible.nodes_show(label, *property)) {
                Sought::Any
            } else {
                Sought::One
            };
            return has_some.then(|| Self { sought, ..seen() });
        }
        let mut read = self.properties().into_iter();
        let is_read = read.all(|property| visible.nodes_show(label, property));
        let sought = match self.sharing() {
            _ if visible.always_has_nodes(label) => self.sought,
            Sharing::One | Sharing::Alone => Sought::One,
            Sharing::Many => return None,
        };
        is_read.then(|| Self { sought, ..seen() })
    }

    /// It as one that tells how well vertices go with something, where its number is
    /// `id`, if queries read it for that.
    pub(crate) fn nearing(&self, id: IndexId) -> Option<Nearing> {
        let (Finds::Read(reading), Carriers::Nodes(label)) = (self.finds, self.of) else {
            return None;
        };
        let is_so = self.phase == Phase::Ready;
        let beside = match self.sought {
            Sought::Any => self.by().beside(),
            Sought::One | Sought::Seen => &[],
        };
        is_so.then(|| Nearing {
            index: id,
            label,
            reading,
            beside: beside.into(),
        })
    }

    /// How its entries lie.
    const fn layout(&self) -> Layout {
        match self.of {
            _ if matches!(self.finds, Finds::Read(_)) => Layout::Words,
            Carriers::Nodes(_) | Carriers::Edges(_) => Layout::Whole(self.sharing()),
            Carriers::EdgesAt(end, _) => Layout::At(end),
        }
    }

    /// The one property whose words it is of, where it can be of words.
    pub(crate) fn text(&self) -> Option<PropertyId> {
        self.plain()?.alone()
    }

    /// What is `seen`, if that is of its label.
    fn carried<'r>(&self, seen: Seen<'r>) -> Option<Seen<'r>> {
        let carries = match seen {
            Seen::Node(labels, _) => {
                let carries = |label| self.of == Carriers::Nodes(label);
                labels.iter().copied().any(carries)
            }
            Seen::Edge(label, _) => self.of.edges() == Some(label),
        };
        carries.then_some(seen)
    }

    /// What it has of `record`: one value for each that it goes by, where that is
    /// one of those that it has.
    fn kept<'r, R: Reckons + ?Sized>(
        &self,
        record: &'r Record,
        reckons: &R,
    ) -> Result<Option<Kept<'r>>, R::Error> {
        if let Some(only) = &self.only
            && reckons.value(only, record)? != Value::Bool(true)
        {
            return Ok(None);
        }
        let kept = self.by().parts().map(|part| part.kept(record, reckons));
        kept.collect::<Result<_, _>>().map(Some)
    }

    /// Where it has what is `seen`, which is of its label, as number `id`, each place
    /// once.
    fn places<R: Reckons + ?Sized>(
        &self,
        id: IndexId,
        seen: Seen<'_>,
        reckons: &R,
    ) -> Result<Vec<Place>, R::Error> {
        let record = seen.record();
        if let (Finds::Read(reading), Some(text)) = (self.finds, self.text()) {
            let beside = self.by().beside().iter();
            let beside = Beside {
                labels: seen.labels(),
                values: beside
                    .filter_map(|under| Some((*under, record.get(*under)?)))
                    .collect(),
            };
            let place = Place::of_text((id, reading), (text, record.get(text)), &beside);
            return Ok(place.into_iter().collect());
        }
        let Some(kept) = self.kept(record, reckons)? else {
            return Ok(Vec::new());
        };
        if let Finds::Contents(contents) = self.finds {
            let parts = (0..).zip(&kept);
            let parts = parts.filter_map(|(part, it)| Some((part, it.as_ref()?)));
            let mut places = Vec::new();
            for (part, bytes) in parts {
                let value = Value::from_binary_bytes(bytes).map_err(|_| Unordered)?;
                let terms = terms(part, &value, contents)?.into_iter();
                places.extend(terms.map(|term| Place::of_term(id, &term)));
            }
            return Ok(places);
        }
        Ok(Place::of(id, self.layout(), &kept)?.into_iter().collect())
    }

    /// Whether it has the same of each of these, as they say the same of all that
    /// this is up to.
    fn is_same_of(&self, [one, other]: [Seen<'_>; 2]) -> bool {
        let is_labelled = !matches!(self.finds, Finds::Read(_)) || one.labels() == other.labels();
        let [one, other] = [one, other].map(Seen::record);
        let mut read = self.properties().into_iter();
        is_labelled && read.all(|property| one.get(property) == other.get(property))
    }
}

/// What an index of words has of a vertex besides that there is a text.
#[derive(Debug, PartialEq)]
struct Beside<'r> {
    labels: &'r [NodeLabel],
    values: Vec<(PropertyId, &'r [u8])>,
}

/// Why the indexes do not change. They are as they were.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unindexed {
    /// Another index has the name.
    #[error("there is an index called {0}")]
    Named(Name),
    /// The program that numbers the label itself puts it on vertices and
    /// edges without a word to any index.
    #[error("the label {0} is one that a program numbered: what has it is not indexed")]
    Foreign(u16),
    /// It is to read texts or vectors, and of something else than one property
    /// of vertices.
    #[error("the index {0} reads texts or vectors, which are those of one property of vertices")]
    Wordless(Name),
    /// There is no such index.
    #[error("there is no index {0}")]
    Missing(IndexId),
    /// No index has that name.
    #[error("there is no index called {0}")]
    Unknown(Name),
    /// It has not come that far, or further already.
    #[error("the index {0} is not at the phase before that")]
    Untimely(Name),
    /// Every number there is to give is given.
    #[error("every number of an index is taken")]
    Full,
}

/// An index that is being built: only then is it given the entries of what
/// was there before it.
#[derive(Debug, Clone, Copy)]
pub struct Building<'c> {
    id: IndexId,
    index: &'c Index,
    mark: Mark,
}

impl Building<'_> {
    /// Where the index has what is `seen`, each place once.
    pub(crate) fn places<R: Reckons + ?Sized>(
        self,
        seen: Seen<'_>,
        reckons: &R,
    ) -> Result<Vec<Place>, R::Error> {
        let carried = self.index.carried(seen);
        let places = carried.map(|own| self.index.places(self.id, own, reckons));
        Ok(places.transpose()?.unwrap_or_default())
    }

    /// The mark of a partition that is changed by the index's catalog.
    pub(crate) const fn mark(self) -> Mark {
        self.mark
    }
}

/// The indexes of a graph, those on their way in and out among them.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Indexes {
    /// One for each change that made them.
    mark: Mark,
    /// The number of the next.
    next: u32,
    held: BTreeMap<IndexId, Index>,
}

impl Indexes {
    /// The mark of a partition whose vertices are changed by these.
    #[must_use]
    pub const fn mark(&self) -> Mark {
        self.mark
    }

    /// These, by a mark of their own: something else changed that whoever
    /// writes has to know of.
    pub(super) fn renewed(&self) -> Self {
        Self {
            mark: self.mark.next(),
            ..self.clone()
        }
    }

    /// Those that tell of nothing but what is `visible`, by the same mark.
    pub(super) fn seen(&self, visible: &Visible) -> Self {
        let held = self.iter();
        let held = held.filter_map(|(id, index)| Some((id, index.seen(visible)?)));
        Self {
            mark: self.mark,
            next: self.next,
            held: held.collect(),
        }
    }

    /// Whether one of them is not there for all that it was made for.
    pub(super) fn hide(&self) -> bool {
        let mut held = self.held.values();
        held.any(|index| index.sought != Sought::Any)
    }

    /// These, which whoever sees what is `visible` has of `whole`, with those that
    /// only they have, of the vertices of which they see only some; and of what
    /// each of these is made.
    pub(super) fn fenced(mut self, whole: &Self, visible: &Visible) -> (Self, Fences) {
        let mut fences = Fences::new();
        let labels = visible.node_labels();
        let some = labels.filter(|label| !visible.always_has_nodes(*label));
        let made = some.flat_map(|label| {
            let indexes: Vec<_> = whole.readable(label.into()).collect();
            fence::made(&indexes, visible, label)
        });
        for (index, made_of) in made {
            // None is numbered as one that there is.
            let id = IndexId::new(self.next);
            let Some(next) = self.next.checked_add(1) else {
                break;
            };
            self.next = next;
            let _none = self.held.insert(id, index);
            let _new = fences.insert(id, made_of);
        }
        (self, fences)
    }

    /// The index among whose entries all of `stretch` lies, and its number.
    pub(crate) fn of(&self, stretch: &Stretch) -> Option<(IndexId, &Index)> {
        let has = |(id, index): &(IndexId, &Index)| entry::has(*id, index.layout(), stretch);
        self.iter().find(has)
    }

    /// Each index, by its number.
    pub fn iter(&self) -> impl Iterator<Item = (IndexId, &Index)> {
        self.held.iter().map(|(id, index)| (*id, index))
    }

    /// Index `id`.
    #[must_use]
    pub fn get(&self, id: IndexId) -> Option<&Index> {
        self.held.get(&id)
    }

    /// The index that someone made as `name`.
    #[must_use]
    pub fn named(&self, name: &Name) -> Option<(IndexId, &Index)> {
        self.asked(name).map(|(id, index, _)| (id, index))
    }

    /// The same, and what it has by that name.
    fn asked(&self, name: &Name) -> Option<(IndexId, &Index, &Called)> {
        let asked = self.iter();
        let mut asked = asked.filter(|(_, index)| index.purpose == Purpose::Asked);
        asked.find_map(|(id, index)| {
            let called = index.names().find(|called| called.name() == name)?;
            Some((id, index, called))
        })
    }

    /// What tells the index `name` from all others that someone asked for.
    pub(super) fn told(&self, name: &Name) -> Option<IndexId> {
        self.asked(name).map(|(.., called)| called.number())
    }

    /// Each that someone asked for, once for each name, with what tells it from
    /// all others.
    pub(super) fn each(&self) -> impl Iterator<Item = (IndexId, Index)> {
        let asked = self.held.values();
        let asked = asked.filter(|index| index.purpose == Purpose::Asked);
        asked.flat_map(Index::each)
    }

    /// These, once index `id` goes by `name` no more; `None` where it goes by
    /// nothing else, and is to go with that.
    pub(super) fn unnamed(&self, id: IndexId, name: &Name) -> Option<Self> {
        let left = self.get(id)?.without(name)?;
        let mut unnamed = self.clone();
        let _before = unnamed.held.insert(id, left);
        Some(unnamed)
    }

    /// These, where the one that someone made as `name` goes by `now` instead;
    /// `None` when there is none.
    pub(super) fn recalled(&self, name: &Name, now: &Name) -> Option<Self> {
        let (id, _) = self.named(name)?;
        let mut next = self.clone();
        let index = next.held.get_mut(&id)?;
        let mut names = std::iter::once(&mut index.called).chain(&mut index.others);
        let called = names.find(|called| called.name() == name)?;
        *called = Called::new(called.number(), now.clone(), called.by().clone());
        Some(next)
    }

    /// Whether what one of those of what `is_of` it has is up to `property`.
    pub(crate) fn are_by(&self, is_of: impl Fn(Carriers) -> bool, property: PropertyId) -> bool {
        let mut indexes = self.iter();
        indexes.any(|(_, index)| is_of(index.carriers()) && index.has(property))
    }

    /// These, by the same mark, where those of what `is_of` it go by what `under`
    /// makes of the properties that they went by.
    pub(super) fn moved(
        &self,
        is_of: impl Fn(Carriers) -> bool,
        under: impl Fn(PropertyId) -> PropertyId,
    ) -> Self {
        let mut next = self.clone();
        for index in next.held.values_mut().filter(|index| is_of(index.of)) {
            for called in std::iter::once(&mut index.called).chain(&mut index.others) {
                let by = By::over(called.by(), |part| match part {
                    Part::Property(property) => Part::Property(under(*property)),
                    Part::Computed(clause) => Part::Computed(clause.clone()),
                });
                let by = by.besides(&under);
                *called = Called::new(called.number(), called.name().clone(), by);
            }
        }
        next
    }

    /// These, by the same mark, by what `restate` says for each clause of what
    /// each is of.
    ///
    /// # Errors
    ///
    /// What one is of, and what it is called, that it says nothing for.
    pub(super) fn restated(
        &self,
        restate: impl Fn(Carriers, &Clause) -> Option<Clause>,
    ) -> Result<Self, (Carriers, Name)> {
        let mut next = self.clone();
        for index in next.held.values_mut() {
            let restated = index.restated(|clause| restate(index.of, clause));
            *index = restated.ok_or_else(|| (index.of, index.name().clone()))?;
        }
        Ok(next)
    }

    /// The indexes that are not on their way out.
    fn staying(&self) -> impl Iterator<Item = (IndexId, &Index)> {
        self.iter().filter(|(_, index)| index.phase.is_staying())
    }

    /// The index of `of` that has the same `extent`, both as in `like`, which `finds` it so and is not on its way out: there is one at most.
    fn alike(&self, like: (Carriers, &Extent), finds: Finds) -> Option<(IndexId, &Index)> {
        let is_same = |index: &Index| {
            let is_as = like.1.is(index.by(), index.only.as_ref());
            index.of == like.0 && is_as && index.finds == finds
        };
        self.staying().find(|(_, index)| is_same(index))
    }

    /// The indexes of `of` that are not on their way out, by which what has the
    /// same under all of `by` lies together.
    pub(super) fn serving(&self, of: Carriers, by: &By) -> impl Iterator<Item = (IndexId, &Index)> {
        let staying = self.staying();
        staying.filter(move |(_, index)| index.of == of && index.leads(by))
    }

    /// These, with index `id` made as `name` for `purpose`.
    pub(super) fn given(&self, id: IndexId, name: &Name, purpose: Purpose) -> Self {
        let mut given = self.clone();
        if let Some(index) = given.held.get_mut(&id) {
            index.called = Called::new(index.called.number(), name.clone(), index.by().clone());
            index.others.clear();
            index.purpose = purpose;
        }
        given
    }

    /// The indexes that tell what is in the arrays and documents of `carriers`, if
    /// queries read them.
    pub(crate) fn opened(&self, carriers: Carriers) -> impl Iterator<Item = Readable> {
        let ready = self.iter().filter(move |(_, index)| {
            let is_so = matches!(index.finds, Finds::Contents(_));
            is_so && index.phase == Phase::Ready && index.of == carriers
        });
        ready.map(|(id, index)| Readable::new(id, index.clone(), self.mark))
    }

    /// The indexes that tell which of `carriers` have which values, if queries
    /// read them. One that would tell of what is hidden, by how long a look into
    /// it takes, is none of them where another finds the same without.
    pub(crate) fn readable(&self, carriers: Carriers) -> impl Iterator<Item = Readable> {
        let of_values = self.iter();
        let of_values = of_values.filter(|(_, index)| matches!(index.finds, Finds::Values(_)));
        let ready =
            of_values.filter(move |(_, index)| index.phase == Phase::Ready && index.of == carriers);
        let is_better = |(_, other): (IndexId, &Index), index: &Index| {
            other.sought == Sought::Seen && other.of == index.of && other.by().leads(index.by())
        };
        let best = ready.filter(move |(_, index)| {
            index.sought != Sought::One || !self.iter().any(|other| is_better(other, index))
        });
        best.map(|(id, index)| Readable::new(id, index.clone(), self.mark))
    }

    /// The indexes of the words that vertices have under `property`, each with the
    /// label of those that it is of, if queries read them.
    pub(crate) fn worded(
        &self,
        property: PropertyId,
    ) -> impl Iterator<Item = (NodeLabel, IndexId)> {
        self.iter().filter_map(move |(id, index)| {
            let is_so = index.finds == Finds::Read(Reading::Words)
                && index.phase == Phase::Ready
                && index.text() == Some(property);
            if let Carriers::Nodes(label) = index.of {
                is_so.then_some((label, id))
            } else {
                None
            }
        })
    }

    /// The index of what the texts mean that the vertices with `label` have under
    /// `property`, if there is one that queries read.
    pub(crate) fn meant(&self, label: NodeLabel, property: PropertyId) -> Option<IndexId> {
        self.iter().find_map(|(id, index)| {
            let is_so = index.finds == Finds::Read(Reading::Meaning)
                && index.phase == Phase::Ready
                && index.of == Carriers::Nodes(label)
                && index.text() == Some(property);
            is_so.then_some(id)
        })
    }

    /// Whether whoever changes an edge of `edges`, or a vertex where that is
    /// none, is to know all of it, to keep the entries of some index.
    pub(crate) fn are_of(&self, edges: Option<EdgeLabel>) -> bool {
        self.kept().any(|of| of.edges() == edges)
    }

    /// What those are of that writers keep.
    fn kept(&self) -> impl Iterator<Item = Carriers> {
        let kept = self.held.values().filter(|index| index.phase.is_kept());
        kept.map(|index| index.of)
    }

    /// How the entries of something change that was `before` and is `after`;
    /// `None` where it is not there.
    ///
    /// # Errors
    ///
    /// When it is to have a value that an index cannot tell of, or `reckons` does
    /// not know what is computed of it.
    pub(crate) fn upkeep<R: Reckons + ?Sized>(
        &self,
        [before, after]: [Option<Seen<'_>>; 2],
        reckons: &R,
    ) -> Result<Upkeep, R::Error> {
        const NONE: &BTreeSet<IndexId> = &BTreeSet::new();
        self.upkeep_but(NONE, [before, after], reckons)
    }

    /// As [`Self::upkeep`], where the indexes in `fresh` had no entry of
    /// anything before.
    pub(crate) fn upkeep_but<R: Reckons + ?Sized>(
        &self,
        fresh: &BTreeSet<IndexId>,
        [before, after]: [Option<Seen<'_>>; 2],
        reckons: &R,
    ) -> Result<Upkeep, R::Error> {
        let mut upkeep = Upkeep::default();
        for (id, index) in self.iter().filter(|(_, index)| index.phase.is_kept()) {
            let had = before.filter(|_| !fresh.contains(&id));
            let [was, is] = [had, after].map(|seen| seen.and_then(|seen| index.carried(seen)));
            let is_same = match (was, is) {
                (Some(was), Some(is)) => index.is_same_of([was, is]),
                (None, None) => true,
                (Some(_), None) | (None, Some(_)) => false,
            };
            if is_same {
                continue;
            }
            let places = |seen| index.places(id, seen, reckons);
            // A value that no index can tell of has no entry to lose.
            let was = was.and_then(|was| places(was).ok()).unwrap_or_default();
            let is = is.map(places).transpose()?.unwrap_or_default();
            if matches!(index.finds, Finds::Read(_)) && !was.is_empty() && !is.is_empty() {
                // It has another text now, or something else besides: what reads
                // the texts hears so by the entry, which is put again.
                upkeep.gained.extend(is);
            } else if was != is {
                // 1 and 1.0 are kept as different bytes, and are one value.
                let [was, is] = [was, is].map(BTreeSet::from_iter);
                upkeep.lost.extend(was.difference(&is).cloned());
                upkeep.gained.extend(is.difference(&was).cloned());
            }
        }
        Ok(upkeep)
    }

    /// Index `id` as it is being built; `None` when it is whole.
    pub(crate) fn building(&self, id: IndexId) -> Result<Option<Building<'_>>, Unindexed> {
        let index = self.get(id).ok_or(Unindexed::Missing(id))?;
        let mark = self.mark();
        match index.phase {
            Phase::Building => Ok(Some(Building { id, index, mark })),
            Phase::Ready => Ok(None),
            Phase::Leaving | Phase::Gone => Err(Unindexed::Untimely(index.name().clone())),
        }
    }

    /// These and an index `name` for `purpose` of what `of` says, of that `extent`,
    /// which is to be built: they alone, when it is being built
    /// already. One that is of the same goes by that name as well, and one that
    /// is there for a reference by that alone.
    pub(crate) fn with(
        &self,
        (name, purpose): (&Name, Purpose),
        (of, extent): (Carriers, impl Into<Extent>),
        finds: impl Into<Finds>,
    ) -> Result<(Self, IndexId), Unindexed> {
        let (extent, finds) = (extent.into(), finds.into());
        let there = self.alike((of, &extent), finds);
        let (by, only) = extent.parts();
        let named = self.asked(name).filter(|_| purpose == Purpose::Asked);
        if let Some((id, named, called)) = named {
            let is_begun = named.phase == Phase::Building && *called.by() == by;
            return if is_begun && there.is_some_and(|(there, _)| there == id) {
                Ok((self.clone(), id))
            } else {
                Err(Unindexed::Named(name.clone()))
            };
        }
        if let Some((id, _)) = there.filter(|_| purpose == Purpose::Referring) {
            return Ok((self.clone(), id));
        }
        let mut with = self.clone();
        with.next = self.next.checked_add(1).ok_or(Unindexed::Full)?;
        let id = IndexId::new(self.next);
        let called = Called::new(id, name.clone(), by);
        if let Some((there, index)) = there {
            let mut index = index.clone();
            match index.purpose {
                Purpose::Asked => index.others.push(called),
                Purpose::Referring => {
                    index.called = called;
                    index.purpose = purpose;
                }
            }
            let _before = with.held.insert(there, index);
            return Ok((with, there));
        }
        with.mark = self.mark.next();
        let index = Index {
            called,
            others: Vec::new(),
            of,
            only,
            finds,
            sought: Sought::Any,
            purpose,
            phase: Phase::Building,
            since: with.mark,
        };
        if !index.is_sound() {
            return Err(Unindexed::Wordless(name.clone()));
        }
        let _none = with.held.insert(id, index);
        Ok((with, id))
    }

    /// These with index `id` at `phase`, the next of its own.
    pub(crate) fn advanced(&self, id: IndexId, phase: Phase) -> Result<Self, Unindexed> {
        let mut next = self.clone();
        let index = next.held.get_mut(&id).ok_or(Unindexed::Missing(id))?;
        if !index.phase.leads_to(phase) {
            return Err(Unindexed::Untimely(index.name().clone()));
        }
        next.mark = self.mark.next();
        index.phase = phase;
        index.since = next.mark;
        Ok(next)
    }

    /// These, once each that `goes` is on its way out.
    pub(crate) fn left(&self, goes: impl Fn(&Index) -> bool) -> Self {
        let going = self.iter().filter(|(_, index)| goes(index));
        going.fold(self.clone(), |indexes, (id, _)| indexes.leaving(id))
    }

    /// These, once index `id` is on its way out.
    pub(super) fn leaving(&self, id: IndexId) -> Self {
        let leaving = self.advanced(id, Phase::Leaving);
        leaving.unwrap_or_else(|_| self.clone())
    }

    /// These, with one of what `now` says in the place of each that is of something
    /// else then, which is gone but for its entries: nothing is left that has the
    /// one, and nothing is there that has the other. Or what one is of that is only
    /// being built.
    ///
    /// # Errors
    ///
    /// [`Unindexed::Full`].
    pub(super) fn remade(
        &self,
        now: impl Fn(Carriers) -> Option<Carriers>,
    ) -> Result<Result<Self, Carriers>, Unindexed> {
        let mut next = self.clone();
        for (id, index) in self.staying() {
            let Some(of) = now(index.of) else {
                continue;
            };
            if index.phase != Phase::Ready {
                return Ok(Err(index.of));
            }
            let gone = next.leaving(id).advanced(id, Phase::Gone)?;
            next = gone.given(id, index.name(), Purpose::Referring);
            let other = IndexId::new(next.next);
            next.next = next.next.checked_add(1).ok_or(Unindexed::Full)?;
            let since = next.mark;
            let index = index.clone();
            let _none = next.held.insert(other, Index { of, since, ..index });
        }
        Ok(Ok(next))
    }

    /// These without index `id`, which is gone and has no entry left. By the same
    /// mark: nobody read or kept it by these either, so that whoever is at
    /// something by them goes on.
    pub(crate) fn without(&self, id: IndexId) -> Result<Self, Unindexed> {
        let mut next = self.clone();
        let index = next.held.remove(&id).ok_or(Unindexed::Missing(id))?;
        if index.phase != Phase::Gone {
            return Err(Unindexed::Untimely(index.name().clone()));
        }
        Ok(next)
    }

    /// Appends `mark u64 | next u32 | count u32 | (id u32 | index) * count`,
    /// the numbers ascending.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        out.extend_from_slice(&self.mark.encode());
        out.extend_from_slice(&self.next.to_le_bytes());
        put_count(out, self.held.len())?;
        for (id, index) in self.iter() {
            out.extend_from_slice(&id.get().to_le_bytes());
            index.encode(out)?;
        }
        Ok(())
    }

    /// Whether no name of `index` is another's, and nor is what tells it.
    fn admit(&self, index: &Index) -> bool {
        let others = self.each().map(|(_, other)| other.called);
        let mut taken: Vec<_> = others.collect();
        index.names().all(|called| {
            let is_free =
                |other: &Called| called.number() != other.number() && called.name() != other.name();
            let is_new = index.purpose == Purpose::Referring || taken.iter().all(is_free);
            taken.push(called.clone());
            is_new && called.number().get() < self.next
        })
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut indexes = Self {
            mark: Mark::read(reader)?,
            next: reader.read()?,
            held: BTreeMap::new(),
        };
        for _ in 0..reader.read::<u32>()? {
            let id = IndexId::decode(reader)?;
            let index = Index::decode(reader)?;
            let last = indexes.held.last_key_value();
            let ascends = last.is_none_or(|(last, _)| *last < id);
            let was = id.get() < indexes.next && index.since <= indexes.mark;
            if !ascends || !was || !indexes.admit(&index) {
                return Err(DecodeError::Invalid);
            }
            let _none = indexes.held.insert(id, index);
        }
        Ok(indexes)
    }
}

#[cfg(test)]
mod tests {
    use lara_graph::{EdgeLabel, NodeLabel};
    use leaph_gql::Value;
    use oleaph_codec::{DecodeError, Reader};
    use oleaph_data::{Likeness, PropertyId, Reading, Record, Shape};
    use proptest::collection::vec;
    use proptest::prelude::*;

    use super::part::tests::Nothing;
    use super::{
        Called, Carriers, Finds, Index, IndexId, Indexes, Name, Phase, Purpose, Seen, Sharing,
        Sought, Unindexed,
    };
    use crate::Contents;
    use crate::catalog::index::by::{By, Direction, Sorted};

    const LABEL: NodeLabel = NodeLabel::new(0x8000);
    const OF: (Carriers, PropertyId) = (Carriers::Nodes(LABEL), PropertyId::new(0x8001));

    const fn asked(name: &Name) -> (&Name, Purpose) {
        (name, Purpose::Asked)
    }

    fn name(text: &str) -> Name {
        Name::new(text).unwrap()
    }

    fn encoded(indexes: &Indexes) -> Vec<u8> {
        let mut out = Vec::new();
        indexes.encode(&mut out).unwrap();
        out
    }

    fn decoded(bytes: &[u8]) -> Result<Indexes, DecodeError> {
        let mut reader = Reader::new(bytes);
        let indexes = Indexes::decode(&mut reader)?;
        reader.finish()?;
        Ok(indexes)
    }

    /// The indexes with one, and those of each phase it comes to.
    fn life() -> (IndexId, [Indexes; 5]) {
        let (building, id) = Indexes::default()
            .with(asked(&name("i")), OF, Sharing::Many)
            .unwrap();
        let ready = building.advanced(id, Phase::Ready).unwrap();
        let leaving = ready.advanced(id, Phase::Leaving).unwrap();
        let gone = leaving.advanced(id, Phase::Gone).unwrap();
        let last = gone.without(id).unwrap();
        (id, [building, ready, leaving, gone, last])
    }

    #[test]
    fn an_index_of_a_reference_is_read_as_whoever_asks_for_it_says() {
        let its = name("r");
        let (made, id) = Indexes::default()
            .with((&its, Purpose::Referring), OF, Sharing::Many)
            .unwrap();
        let down = Sorted {
            direction: Direction::Descending,
            ..OF.1.into()
        };
        let down = By::new([down]).unwrap();
        let of = (OF.0, down.clone());
        let given = made.with(asked(&name("i")), of, Sharing::Many).unwrap();
        assert_eq!(given.1, id);
        let index = given.0.get(id).unwrap();
        assert_eq!((index.name(), index.purpose()), asked(&name("i")));
        assert_eq!(*index.by(), down);
    }

    #[test]
    fn an_index_goes_through_its_phases_in_turn() {
        let (id, life) = life();
        let untimely = Err(Unindexed::Untimely(name("i")));
        let phases = [Phase::Building, Phase::Ready, Phase::Leaving, Phase::Gone];
        for (at, phase) in life.iter().zip(phases) {
            assert_eq!(at.get(id).unwrap().phase(), phase);
            let to = phases.map(|next| at.advanced(id, next).is_ok());
            let expected = match phase {
                Phase::Building => [false, true, true, false],
                Phase::Ready => [false, false, true, false],
                Phase::Leaving => [false, false, false, true],
                Phase::Gone => [false; 4],
            };
            assert_eq!(to, expected, "from {phase:?}");
            assert_eq!(at.without(id).is_ok(), phase == Phase::Gone);
            assert_eq!(at.advanced(id, phase), untimely, "it is there");
            assert_eq!(phase.is_kept(), phase != Phase::Gone);
            assert_eq!(at.are_of(None), phase != Phase::Gone);
            assert!(!at.are_of(Some(EdgeLabel::new(LABEL.id()))));
        }
        let [.., last] = &life;
        assert_eq!(last.iter().count(), 0);
        let missing = Err(Unindexed::Missing(id));
        assert_eq!(last.advanced(id, Phase::Ready), missing);
        assert_eq!(last.without(id), missing);
        let (again, other) = last.with(asked(&name("i")), OF, Sharing::One).unwrap();
        assert_ne!(other, id, "a number is given once");
        assert_eq!(again.named(&name("i")).unwrap().0, other);
        assert_eq!([id, other].map(|id| id.to_string()), ["0", "1"]);
    }

    #[test]
    fn a_vertex_that_is_new_to_an_index_gains_its_place_there() {
        let (id, [building, .., gone, last]) = life();
        let value = Value::Int64(5).to_binary_bytes().unwrap();
        let record = Record::of([(OF.1, value)]).unwrap();
        let seen = Seen::Node(&[LABEL], &record);
        let place = |node| {
            building
                .building(id)
                .unwrap()
                .unwrap()
                .places(node, &Nothing)
        };
        let there = place(seen).unwrap();
        let upkeep = |by: &Indexes| by.upkeep([None, Some(seen)], &Nothing).unwrap();
        assert_eq!(upkeep(&building).gained, there);
        assert!(upkeep(&gone).is_empty());
        let elsewhere = place(Seen::Node(&[], &record));
        assert_eq!(elsewhere.unwrap(), [], "without the label");
        assert_eq!(last.building(id).unwrap_err(), Unindexed::Missing(id));
    }

    #[test]
    fn an_index_of_edges_has_no_vertices_and_those_of_its_label_alone() {
        let label = EdgeLabel::new(LABEL.id());
        let (edges, id) = Indexes::default()
            .with(asked(&name("i")), (label.into(), OF.1), Sharing::Many)
            .unwrap();
        let value = Value::Int64(5).to_binary_bytes().unwrap();
        let record = Record::of([(OF.1, value)]).unwrap();
        let has = |seen| {
            edges
                .building(id)
                .unwrap()
                .unwrap()
                .places(seen, &Nothing)
                .unwrap()
                .len()
                == 1
        };
        assert!(has(Seen::Edge(label, &record)));
        assert!(!has(Seen::Edge(EdgeLabel::new(0x8002), &record)));
        assert!(!has(Seen::Node(&[LABEL], &record)));
        assert!(!edges.are_of(None));
        assert!(edges.are_of(Some(label)));
        assert!(!edges.are_of(Some(EdgeLabel::new(0x8002))));
        let (vertices, [building, ..]) = life();
        assert_eq!(
            building
                .building(vertices)
                .unwrap()
                .unwrap()
                .places(Seen::Edge(label, &record), &Nothing),
            Ok(Vec::new())
        );
        assert_eq!(decoded(&encoded(&edges)), Ok(edges.clone()));
        let (both, _) = edges.with(asked(&name("j")), OF, Sharing::Many).unwrap();
        assert!(both.are_of(None), "a number of each kind");
    }

    #[test]
    fn what_changes_in_nothing_that_an_index_reads_is_not_reckoned() {
        let (by, _) = Indexes::default()
            .with(asked(&name("i")), OF, Sharing::Many)
            .unwrap();
        // No index has a place for it, so whoever looks at it is refused.
        let endless = Value::Float64(f64::INFINITY).to_binary_bytes().unwrap();
        let [same, other] = [1, 2].map(|more| {
            let more = Value::Int64(more).to_binary_bytes().unwrap();
            Record::of([(OF.1, endless.clone()), (PropertyId::new(1), more)]).unwrap()
        });
        let seen = |record| Some(Seen::Node(&[LABEL], record));
        let upkeep = |before, after| by.upkeep([before, after], &Nothing);
        assert!(upkeep(None, seen(&other)).is_err());
        assert!(upkeep(seen(&same), seen(&other)).unwrap().is_empty());
    }

    #[test]
    fn no_two_indexes_are_called_or_are_the_same() {
        let (_, [building, ready, leaving, ..]) = life();
        let other = (OF.0, PropertyId::new(1));
        let named = Err(Unindexed::Named(name("i")));
        assert_eq!(
            building.with(asked(&name("i")), other, Sharing::Many),
            named
        );
        let kept = |at: &Indexes, sharing| {
            let (with, _) = at.with(asked(&name("j")), OF, sharing).unwrap();
            with.iter().count()
        };
        for at in [&building, &ready] {
            assert_eq!(kept(at, Sharing::Many), 1);
            assert_eq!(kept(at, Sharing::One), 2, "it tells more");
        }
        assert_eq!(kept(&leaving, Sharing::Many), 2);
        assert!(ready.with(asked(&name("j")), other, Sharing::One).is_ok());
        let full = Indexes {
            next: u32::MAX,
            ..Indexes::default()
        };
        assert_eq!(
            full.with(asked(&name("i")), OF, Sharing::One),
            Err(Unindexed::Full)
        );
    }

    #[test]
    fn an_index_of_words_is_no_index_of_values() {
        let called = name("w");
        let words = |of: Carriers, by: By| {
            let (_, [_, ready, ..]) = life();
            ready.with(asked(&called), (of, by), Finds::Read(Reading::Words))
        };
        let by = || By::from(OF.1);
        let (both, id) = words(OF.0, by()).unwrap();
        let both = both.advanced(id, Phase::Ready).unwrap();
        let index = both.get(id).unwrap();
        assert_eq!(index.finds(), Finds::Read(Reading::Words));
        assert_eq!(index.sharing(), Sharing::Many);
        assert_eq!(both.readable(OF.0).count(), 1, "the other");
        assert_eq!(both.serving(OF.0, &by()).count(), 1);
        assert_eq!(both.iter().count(), 2);
        let (again, same) = both
            .with(asked(&name("x")), OF, Finds::Read(Reading::Words))
            .unwrap();
        assert_eq!((same, again.iter().count()), (id, 2), "it is kept once");
        let more = [OF.1, PropertyId::new(1)].map(Sorted::from);
        let several = words(OF.0, By::new(more).unwrap());
        let edges = words(Carriers::Edges(EdgeLabel::new(LABEL.id())), by());
        let wordless = Err(Unindexed::Wordless(called.clone()));
        assert_eq!([several, edges], [wordless.clone(), wordless]);
        let mut unsound = both;
        unsound.held.get_mut(&id).unwrap().of = Carriers::Edges(EdgeLabel::new(LABEL.id()));
        assert_eq!(decoded(&encoded(&unsound)), Err(DecodeError::Invalid));
    }

    #[test]
    fn an_index_is_kept_once_by_all_its_names() {
        let [i, j, k] = ["i", "j", "k"].map(name);
        let (id, [building, ready, ..]) = life();
        let down = Sorted {
            direction: Direction::Descending,
            ..OF.1.into()
        };
        let down = By::new([down]).unwrap();
        let of = (OF.0, down.clone());
        let (two, same) = ready.with(asked(&j), of.clone(), Sharing::Many).unwrap();
        assert_eq!((same, two.mark()), (id, ready.mark()));
        let each = |at: &Indexes| {
            let each = at.each();
            let each = each.map(|(told, index)| {
                assert_eq!(at.told(index.name()), Some(told));
                (told.get(), index.name().to_string(), index.by().clone())
            });
            each.collect::<Vec<_>>()
        };
        let first = (0, "i".to_owned(), By::from(OF.1));
        let second = (1, "j".to_owned(), down);
        assert_eq!(each(&two), [first.clone(), second.clone()]);
        assert_eq!(two.named(&j), two.named(&i));
        let taken = Err(Unindexed::Named(j.clone()));
        assert_eq!(two.with(asked(&j), of.clone(), Sharing::Many), taken);
        assert_eq!(decoded(&encoded(&two)), Ok(two.clone()));

        assert_eq!(each(&two.unnamed(id, &i).unwrap()), [second]);
        assert_eq!(each(&two.unnamed(id, &j).unwrap()), [first]);
        assert_eq!(two.unnamed(id, &k), None);
        assert_eq!(ready.unnamed(id, &i), None);
        let nobody = two.given(id, &k, Purpose::Referring);
        assert_eq!(each(&nobody), []);
        assert_eq!(nobody.get(id).unwrap().name(), &k);
        assert_eq!(nobody.with(asked(&i), OF, Sharing::Many).unwrap().1, id);
        assert_eq!(decoded(&encoded(&nobody)), Ok(nobody));

        // Whoever goes on with one that someone left half built.
        let (begun, _) = building.with(asked(&j), of.clone(), Sharing::Many).unwrap();
        let again = begun.with(asked(&j), of, Sharing::Many);
        assert_eq!(again, Ok((begun.clone(), id)));
        let other = begun.with(asked(&j), OF, Sharing::Many);
        assert_eq!(other, Err(Unindexed::Named(j)), "it is read otherwise");
    }

    #[test]
    fn names_that_an_index_cannot_have_do_not_decode() {
        let (id, [_, ready, ..]) = life();
        let (two, _) = ready.with(asked(&name("j")), OF, Sharing::Many).unwrap();
        let broken = |change: &dyn Fn(&mut Index)| {
            let mut broken = two.clone();
            change(broken.held.get_mut(&id).unwrap());
            decoded(&encoded(&broken)).is_ok()
        };
        let called = |number, text, property| {
            let by = PropertyId::new(property).into();
            Called::new(IndexId::new(number), name(text), by)
        };
        let of = OF.1.get();
        assert!(broken(&|index| index.others = vec![called(1, "k", of)]));
        for other in [
            called(1, "i", of),
            called(0, "k", of),
            called(2, "k", of),
            called(1, "k", 1),
        ] {
            assert!(
                !broken(&|index| index.others = vec![other.clone()]),
                "{other:?}"
            );
        }
        assert!(!broken(&|index| index.purpose = Purpose::Referring));
    }

    #[test]
    fn a_statement_drops_an_index_as_it_calls_it() {
        let shape = Shape::new(3, Likeness::Dot).unwrap();
        let vector = Finds::Read(Reading::Vector(shape));
        let [words, meaning] = [Reading::Words, Reading::Meaning].map(Finds::Read);
        let [many, one] = [Sharing::Many, Sharing::One].map(Finds::Values);
        assert!(vector.is_called_as(meaning) && words.is_called_as(words));
        assert!(!vector.is_called_as(words) && !words.is_called_as(meaning));
        assert!(one.is_called_as(one) && !many.is_called_as(one) && !many.is_called_as(words));
        let [keyed, valued] = [Contents::Keyed, Contents::Valued].map(Finds::Contents);
        assert!(keyed.is_called_as(valued) && !keyed.is_called_as(many));
    }

    /// Something to do to some indexes: to have another, or one go on.
    fn change() -> impl Strategy<Value = (u8, u16, u32)> {
        (0..10_u8, 0..3_u16, 0..4_u32)
    }

    proptest! {
        #[test]
        fn indexes_are_kept_as_bytes(changes in vec(change(), 0..24)) {
            let mut indexes = Indexes::default();
            for (what, of, id) in changes {
                let id = IndexId::new(id);
                let next = match what {
                    0..=4 => {
                        let shape = Shape::new(of.saturating_add(1), Likeness::Dot).unwrap();
                        let finds = [
                            Sharing::Many.into(),
                            Sharing::One.into(),
                            Finds::Read(Reading::Words),
                            Finds::Read(Reading::Meaning),
                            Finds::Read(Reading::Vector(shape)),
                        ];
                        let finds = finds[usize::from(what)];
                        let of = (OF.0, PropertyId::new(of));
                        let name = name(&format!("i{id}"));
                        indexes.with(asked(&name), of, finds).map(|(next, _)| next)
                    }
                    5 => indexes.advanced(id, Phase::Ready),
                    6 => indexes.advanced(id, Phase::Leaving),
                    7 => indexes.advanced(id, Phase::Gone),
                    8 => {
                        let unnamed = indexes.unnamed(id, &name(&format!("i{of}")));
                        Ok(unnamed.unwrap_or_else(|| indexes.clone()))
                    }
                    _ => indexes.without(id),
                };
                if let Ok(next) = next {
                    let is_named = next.next > indexes.next || what == 8;
                    let is_same = next == indexes || is_named || what == 9;
                    prop_assert!(is_same || next.mark() > indexes.mark());
                    prop_assert!(what != 9 || next.mark() == indexes.mark());
                    indexes = next;
                }
                let bytes = encoded(&indexes);
                prop_assert_eq!(decoded(&bytes), Ok(indexes.clone()));
                for end in 0..bytes.len() {
                    prop_assert!(decoded(&bytes[..end]).is_err());
                }
            }
        }
    }

    #[test]
    fn what_indexes_cannot_be_does_not_decode() {
        let (id, [building, ready, ..]) = life();
        let more = (OF.0, PropertyId::new(1));
        let (two, second) = ready.with(asked(&name("j")), more, Sharing::Many).unwrap();
        let broken = |change: &dyn Fn(&mut Indexes)| {
            let mut broken = two.clone();
            change(&mut broken);
            decoded(&encoded(&broken))
        };
        assert_eq!(broken(&|_| {}), Ok(two.clone()));
        let invalid = Err(DecodeError::Invalid);
        let late = |at: &mut Indexes| at.held.get_mut(&id).unwrap().since = two.mark().next();
        assert_eq!(broken(&late), invalid);
        assert_eq!(broken(&|at| at.next = second.get()), invalid);
        let ahead = |at: &mut Indexes| {
            let index = at.held.remove(&second).unwrap();
            let _none = at.held.insert(IndexId::new(at.next), index);
        };
        assert_eq!(broken(&ahead), invalid, "the next is not there yet");
        let alike = |at: &mut Indexes| {
            let index = at.held.get_mut(&id).unwrap();
            index.called = Called::new(id, name("j"), index.by().clone());
        };
        assert_eq!(broken(&alike), invalid);
        // The bytes of one index, after the 16 of what all have.
        let bytes = encoded(&building);
        let (head, one) = bytes.split_at(16);
        let mut other = one.to_vec();
        other[4] = 1;
        other[12] = b'j';
        let mut twice = [head, one, one].concat();
        twice[12] = 2;
        assert_eq!(decoded(&twice), invalid);
        let mut same = [head, one, &other].concat();
        same[12] = 2;
        assert_eq!(decoded(&same), invalid, "a number twice");
        same[16 + one.len()] = 1;
        same[8] = 2;
        assert!(decoded(&same).is_ok(), "but for that");
        let phase = bytes.len() - 13;
        for place in [phase, phase - 1] {
            let mut unknown = bytes.clone();
            unknown[place] = 9;
            assert_eq!(decoded(&unknown), invalid);
        }
    }

    #[test]
    fn what_an_index_can_be_used_for_is_kept() {
        let (id, [building, ..]) = life();
        for tag in 0..=u8::MAX {
            if let Some((finds, sought)) = Index::use_of(tag) {
                let index = building.get(id).unwrap().clone();
                let used = Index {
                    finds,
                    sought,
                    ..index
                };
                assert_eq!(used.use_tag(), tag);
            }
        }
        let alone = (Finds::Values(Sharing::Alone), Sought::One);
        assert_eq!(Index::use_of(6), Some(alone));
    }

    #[test]
    fn the_contents_of_rows_are_told_by_their_own_indexes_that_are_ready() {
        let [one, other] = [0x8000, 0x8001].map(|label| Carriers::Nodes(NodeLabel::new(label)));
        let contents = Finds::Contents(Contents::Valued);
        let wanted = [
            (one, 0x8001, Finds::Values(Sharing::Many)),
            (one, 0x8002, contents),
            (other, 0x8003, contents),
        ];
        let mut indexes = Indexes::default();
        let mut ids = Vec::new();
        for (of, by, finds) in wanted {
            let name = Name::new(&format!("i{by}")).unwrap();
            let by = PropertyId::new(by);
            let made = indexes.with((&name, Purpose::Asked), (of, by), finds);
            let (next, id) = made.unwrap();
            indexes = next;
            ids.push(id);
        }
        let is_opened = |held: &Indexes, of| {
            let opened: Vec<_> = held.opened(of).collect();
            ids.iter()
                .map(|id| held.get(*id).unwrap().by())
                .map(|by| opened.iter().any(|index| index.by() == by))
                .collect::<Vec<_>>()
        };
        assert_eq!(is_opened(&indexes, one), [false; 3], "none is ready");
        for id in &ids {
            indexes = indexes.advanced(*id, Phase::Ready).unwrap();
        }
        assert_eq!(is_opened(&indexes, one), [false, true, false]);
        assert_eq!(is_opened(&indexes, other), [false, false, true]);
    }
}
