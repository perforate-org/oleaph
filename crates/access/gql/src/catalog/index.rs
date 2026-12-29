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
pub(crate) mod entry;
pub(crate) mod fence;
mod id;
pub(crate) mod readable;

use lara_graph::{EdgeLabel, NodeLabel};
use oleaph_codec::{DecodeError, Reader, put_count};
use oleaph_data::PropertyId;
use oleaph_graph::{GlobalVertexId, Vgp};
use std::collections::{BTreeMap, BTreeSet};

use self::by::By;
use self::entry::{Layout, Place, Seen, Stretch, Unordered, Upkeep};
use self::fence::Fences;
pub use self::id::IndexId;
use self::readable::Readable;
use super::mark::Mark;
use super::name::Name;
use super::permit::visible::Visible;
use crate::catalog::bond::Numbered;

/// How many vertices an index lets have one value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[expect(clippy::exhaustive_enums, reason = "there is no third")]
pub enum Sharing {
    /// As many as there are.
    Many,
    /// One.
    One,
}

/// What an index finds what carries its label by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[expect(clippy::exhaustive_enums, reason = "there is no third")]
pub enum Finds {
    /// By their values, each of which so many may have.
    Values(Sharing),
    /// By the words of the text that they have under its property: these are
    /// vertices, and it is one property.
    Words,
}

impl From<Sharing> for Finds {
    fn from(sharing: Sharing) -> Self {
        Self::Values(sharing)
    }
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
/// under some properties. One that has nothing under the first is not in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Index {
    name: Name,
    of: Carriers,
    by: By,
    finds: Finds,
    sought: Sought,
    purpose: Purpose,
    phase: Phase,
    /// The mark of the [`Indexes`] that first had it at its phase.
    since: Mark,
}

impl Index {
    /// One of the vertices with `label` that only someone has who sees some of
    /// them, `by` some properties, which is there `since` a mark.
    fn fenced((label, by): (NodeLabel, By), since: Mark) -> Self {
        Self {
            name: Name::numbered(0),
            of: label.into(),
            by,
            finds: Sharing::Many.into(),
            sought: Sought::Seen,
            purpose: Purpose::Referring,
            phase: Phase::Ready,
            since,
        }
    }

    /// What it is called.
    #[must_use]
    pub const fn name(&self) -> &Name {
        &self.name
    }

    /// What it is of.
    #[must_use]
    pub const fn carriers(&self) -> Carriers {
        self.of
    }

    /// The properties by whose values it has them in order.
    #[must_use]
    pub const fn by(&self) -> &By {
        &self.by
    }

    /// How many may have one value.
    #[must_use]
    pub const fn sharing(&self) -> Sharing {
        match self.finds {
            Finds::Values(sharing) => sharing,
            Finds::Words => Sharing::Many,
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
            Finds::Values(_) => self.by.beside().is_empty(),
            Finds::Words => matches!(self.of, Carriers::Nodes(_)) && self.by.alone().is_some(),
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

    /// Appends `name | carriers u8 | label u16 | by | use u8 | purpose u8 |
    /// phase u8 | since u64`.
    fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        self.name.encode(out)?;
        out.push(self.of.tag());
        out.extend_from_slice(&self.of.number().to_le_bytes());
        self.by.encode(out);
        out.push(self.use_tag());
        out.push(match self.purpose {
            Purpose::Asked => 0,
            Purpose::Referring => 1,
        });
        out.push(self.phase.tag());
        out.extend_from_slice(&self.since.encode());
        Ok(())
    }

    /// Reads what [`Self::encode`] wrote.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let name = Name::decode(reader)?;
        let of = Carriers::of(reader.read()?, reader.read()?).ok_or(DecodeError::Invalid)?;
        let by = By::decode(reader)?;
        let (finds, sought) = Self::use_of(reader.read()?).ok_or(DecodeError::Invalid)?;
        let index = Self {
            name,
            of,
            by,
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

    /// The number of what it can be used for.
    const fn use_tag(&self) -> u8 {
        match (self.finds, self.sought) {
            (Finds::Values(Sharing::Many), Sought::Any | Sought::One) => 0,
            (Finds::Values(Sharing::One), Sought::Any) => 1,
            (Finds::Values(Sharing::One), Sought::One) => 2,
            (Finds::Words, _) => 3,
            (Finds::Values(_), Sought::Seen) => 4,
        }
    }

    /// What `tag` says it can be used for.
    const fn use_of(tag: u8) -> Option<(Finds, Sought)> {
        match tag {
            0 => Some((Finds::Values(Sharing::Many), Sought::Any)),
            1 => Some((Finds::Values(Sharing::One), Sought::Any)),
            2 => Some((Finds::Values(Sharing::One), Sought::One)),
            3 => Some((Finds::Words, Sought::Any)),
            4 => Some((Finds::Values(Sharing::Many), Sought::Seen)),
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
        if let (Finds::Words, Some(text)) = (self.finds, self.by.alone()) {
            let has_some = visible.has_nodes(label) && visible.nodes_may_show(label, text);
            let by = self.by.clone();
            let by = by.showing(|property| visible.nodes_may_show(label, property));
            let seen = self.clone();
            return has_some.then_some(Self { by, ..seen });
        }
        let mut by = self.by.properties();
        let is_read = by.all(|property| visible.nodes_show(label, property));
        let sought = match self.sharing() {
            _ if visible.always_has_nodes(label) => self.sought,
            Sharing::One => Sought::One,
            Sharing::Many => return None,
        };
        let seen = self.clone();
        is_read.then_some(Self { sought, ..seen })
    }

    /// How its entries lie.
    fn layout(&self) -> Layout {
        match self.of {
            _ if self.finds == Finds::Words => Layout::Words,
            Carriers::Nodes(_) | Carriers::Edges(_) => Layout::Whole(self.sharing()),
            Carriers::EdgesAt(end, _) => Layout::At(end),
        }
    }

    /// What it has of something that is `seen`, if that is of its label.
    fn kept<'r>(&self, seen: Seen<'r>) -> Option<Kept<'r>> {
        let (carries, labels, record) = match seen {
            Seen::Node(labels, record) => {
                let carries = |label| self.of == Carriers::Nodes(label);
                (labels.iter().copied().any(carries), labels, record)
            }
            Seen::Edge(label, record) => (self.of.edges() == Some(label), &[][..], record),
        };
        carries.then(|| Kept {
            by: self.by.kept(record),
            beside: (self.finds == Finds::Words).then(|| Beside {
                labels,
                values: self.by.kept_beside(record).collect(),
            }),
        })
    }

    /// Where it has that as number `id`.
    fn place(&self, id: IndexId, kept: &Kept<'_>) -> Result<Option<Place>, Unordered> {
        let (Some(beside), Some(text)) = (&kept.beside, self.by.alone()) else {
            return Place::of(id, self.layout(), &kept.by);
        };
        Ok(Place::of_text(id, (text, &kept.by), beside))
    }
}

/// What an index has of something.
#[derive(Debug, PartialEq)]
struct Kept<'r> {
    /// What is under each property that it goes by.
    by: Vec<Option<&'r [u8]>>,
    /// What an index of words has besides.
    beside: Option<Beside<'r>>,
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
    /// Another index is of the same.
    #[error("the index {0} is of the same label and properties")]
    Alike(Name),
    /// The program that numbers the label itself puts it on vertices and
    /// edges without a word to any index.
    #[error("the label {0} is one that a program numbered: what has it is not indexed")]
    Foreign(u16),
    /// It is to be of words, and of something else than one property of
    /// vertices.
    #[error("the index {0} is of words, which are those of one property of vertices")]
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
    /// Where the index has what is `seen`; `None` where it does not.
    pub(crate) fn place(self, seen: Seen<'_>) -> Result<Option<Place>, Unordered> {
        let kept = self.index.kept(seen);
        let place = kept.map(|kept| self.index.place(self.id, &kept));
        Ok(place.transpose()?.flatten())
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
        let is_it = |index: &Index| index.purpose == Purpose::Asked && index.name == *name;
        self.iter().find(|(_, index)| is_it(index))
    }

    /// The indexes that are not on their way out.
    fn staying(&self) -> impl Iterator<Item = (IndexId, &Index)> {
        self.iter().filter(|(_, index)| index.phase.is_staying())
    }

    /// The index of `of` by some properties, both as in `like`, which `finds`
    /// what has them so and is not on its way out: there is one at most.
    fn alike(&self, like: (Carriers, &By), finds: Finds) -> Option<(IndexId, &Index)> {
        let is_same =
            |index: &Index| index.of == like.0 && index.by.is_as(like.1) && index.finds == finds;
        self.staying().find(|(_, index)| is_same(index))
    }

    /// The indexes of `of` that are not on their way out, by which what has the
    /// same under all of `by` lies together.
    pub(super) fn serving(&self, of: Carriers, by: &By) -> impl Iterator<Item = (IndexId, &Index)> {
        let staying = self.staying();
        let of_values = staying.filter(|(_, index)| index.finds != Finds::Words);
        of_values.filter(move |(_, index)| index.of == of && index.by.leads(by))
    }

    /// These, with index `id` made as `name` for `purpose`.
    pub(super) fn given(&self, id: IndexId, name: &Name, purpose: Purpose) -> Self {
        let mut given = self.clone();
        if let Some(index) = given.held.get_mut(&id) {
            index.name = name.clone();
            index.purpose = purpose;
        }
        given
    }

    /// The indexes that tell which of `carriers` have which values, if queries
    /// read them. One that would tell of what is hidden, by how long a look into
    /// it takes, is none of them where another finds the same without.
    pub(crate) fn readable(&self, carriers: Carriers) -> impl Iterator<Item = Readable> {
        let of_values = self.iter().filter(|(_, index)| index.finds != Finds::Words);
        let ready =
            of_values.filter(move |(_, index)| index.phase == Phase::Ready && index.of == carriers);
        let is_better = |(_, other): (IndexId, &Index), index: &Index| {
            other.sought == Sought::Seen && other.of == index.of && other.by.leads(&index.by)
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
            let is_so = index.finds == Finds::Words
                && index.phase == Phase::Ready
                && index.by.alone() == Some(property);
            if let Carriers::Nodes(label) = index.of {
                is_so.then_some((label, id))
            } else {
                None
            }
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
    /// [`Unordered`] when it is to have a value that an index cannot tell
    /// of.
    pub fn upkeep(
        &self,
        before: Option<Seen<'_>>,
        after: Option<Seen<'_>>,
    ) -> Result<Upkeep, Unordered> {
        const NONE: &BTreeSet<IndexId> = &BTreeSet::new();
        self.upkeep_but(NONE, before, after)
    }

    /// As [`Self::upkeep`], where the indexes in `fresh` had no entry of
    /// anything before.
    pub(crate) fn upkeep_but(
        &self,
        fresh: &BTreeSet<IndexId>,
        before: Option<Seen<'_>>,
        after: Option<Seen<'_>>,
    ) -> Result<Upkeep, Unordered> {
        let mut upkeep = Upkeep::default();
        for (id, index) in self.iter().filter(|(_, index)| index.phase.is_kept()) {
            let had = before.filter(|_| !fresh.contains(&id));
            let [was, is] = [had, after].map(|seen| index.kept(seen?));
            if was == is {
                continue;
            }
            let place = |kept: Kept<'_>| index.place(id, &kept);
            // A value that no index can tell of has no entry to lose.
            let was = was.and_then(|was| place(was).ok().flatten());
            let is = is.map(place).transpose()?.flatten();
            if index.finds == Finds::Words && was.is_some() && is.is_some() {
                // It has another text now, or something else besides: what reads
                // the texts hears so by the entry, which is put again.
                upkeep.gained.extend(is);
            } else if was != is {
                // 1 and 1.0 are kept as different bytes, and are one value.
                upkeep.lost.extend(was);
                upkeep.gained.extend(is);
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
            Phase::Leaving | Phase::Gone => Err(Unindexed::Untimely(index.name.clone())),
        }
    }

    /// These and an index `name` for `purpose` of what `of` says, `by` some
    /// properties, which is to be built: they alone, when it is being built
    /// already, and with that one instead that is there for a reference, or
    /// would do for one.
    pub(crate) fn with(
        &self,
        (name, purpose): (&Name, Purpose),
        (of, by): (Carriers, impl Into<By>),
        finds: impl Into<Finds>,
    ) -> Result<(Self, IndexId), Unindexed> {
        let (by, finds) = (by.into(), finds.into());
        let there = self.alike((of, &by), finds);
        let named = self.named(name).filter(|_| purpose == Purpose::Asked);
        if let Some((id, named)) = named {
            let is_begun = named.phase == Phase::Building && named.by == by;
            return if is_begun && there.is_some_and(|(there, _)| there == id) {
                Ok((self.clone(), id))
            } else {
                Err(Unindexed::Named(name.clone()))
            };
        }
        if let Some((id, index)) = there {
            return match (purpose, index.purpose) {
                (Purpose::Referring, _) => Ok((self.clone(), id)),
                (Purpose::Asked, Purpose::Asked) => Err(Unindexed::Alike(index.name.clone())),
                (Purpose::Asked, Purpose::Referring) => {
                    let mut given = self.clone();
                    let asked = Index {
                        name: name.clone(),
                        by,
                        purpose,
                        ..index.clone()
                    };
                    let _before = given.held.insert(id, asked);
                    Ok((given, id))
                }
            };
        }
        let id = IndexId::new(self.next);
        let mut with = self.clone();
        with.next = self.next.checked_add(1).ok_or(Unindexed::Full)?;
        with.mark = self.mark.next();
        let index = Index {
            name: name.clone(),
            of,
            by,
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
            return Err(Unindexed::Untimely(index.name.clone()));
        }
        next.mark = self.mark.next();
        index.phase = phase;
        index.since = next.mark;
        Ok(next)
    }

    /// These, once each that `goes` is on its way out.
    pub(crate) fn left(&self, goes: impl Fn(&Index) -> bool) -> Self {
        let going = self.iter().filter(|(_, index)| goes(index));
        going.fold(self.clone(), |indexes, (id, _)| {
            let without = indexes.advanced(id, Phase::Leaving);
            without.unwrap_or(indexes)
        })
    }

    /// These without index `id`, which is gone and has no entry left.
    pub(crate) fn without(&self, id: IndexId) -> Result<Self, Unindexed> {
        let mut next = self.clone();
        let index = next.held.remove(&id).ok_or(Unindexed::Missing(id))?;
        if index.phase != Phase::Gone {
            return Err(Unindexed::Untimely(index.name));
        }
        next.mark = self.mark.next();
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
            let is_named = index.purpose == Purpose::Asked && indexes.named(&index.name).is_some();
            if !ascends || !was || is_named {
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
    use oleaph_data::{PropertyId, Record};
    use proptest::collection::vec;
    use proptest::prelude::*;

    use super::{
        Carriers, Finds, IndexId, Indexes, Name, Phase, Purpose, Seen, Sharing, Unindexed,
    };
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
        let place = |node| building.building(id).unwrap().unwrap().place(node);
        let there = place(seen).unwrap().unwrap();
        let upkeep = |by: &Indexes| by.upkeep(None, Some(seen)).unwrap();
        assert_eq!(upkeep(&building).gained, [there]);
        assert!(upkeep(&gone).is_empty());
        let elsewhere = place(Seen::Node(&[], &record));
        assert_eq!(elsewhere.unwrap(), None, "without the label");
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
                .place(seen)
                .unwrap()
                .is_some()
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
                .place(Seen::Edge(label, &record)),
            Ok(None)
        );
        assert_eq!(decoded(&encoded(&edges)), Ok(edges.clone()));
        let (both, _) = edges.with(asked(&name("j")), OF, Sharing::Many).unwrap();
        assert!(both.are_of(None), "a number of each kind");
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
        let alike = Err(Unindexed::Alike(name("i")));
        for at in [&building, &ready] {
            assert_eq!(at.with(asked(&name("j")), OF, Sharing::Many), alike);
            assert!(
                at.with(asked(&name("j")), OF, Sharing::One).is_ok(),
                "it tells more"
            );
        }
        assert!(leaving.with(asked(&name("j")), OF, Sharing::Many).is_ok());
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
            ready.with(asked(&called), (of, by), Finds::Words)
        };
        let by = || By::from(OF.1);
        let (both, id) = words(OF.0, by()).unwrap();
        let both = both.advanced(id, Phase::Ready).unwrap();
        let index = both.get(id).unwrap();
        assert_eq!(index.finds(), Finds::Words);
        assert_eq!(index.sharing(), Sharing::Many);
        assert_eq!(both.readable(OF.0).count(), 1, "the other");
        assert_eq!(both.serving(OF.0, &by()).count(), 1);
        assert_eq!(both.iter().count(), 2);
        let alike = Err(Unindexed::Alike(called.clone()));
        assert_eq!(both.with(asked(&name("x")), OF, Finds::Words), alike);
        let more = [OF.1, PropertyId::new(1)].map(Sorted::from);
        let several = words(OF.0, By::new(more).unwrap());
        let edges = words(Carriers::Edges(EdgeLabel::new(LABEL.id())), by());
        let wordless = Err(Unindexed::Wordless(called.clone()));
        assert_eq!([several, edges], [wordless.clone(), wordless]);
        let mut unsound = both;
        unsound.held.get_mut(&id).unwrap().of = Carriers::Edges(EdgeLabel::new(LABEL.id()));
        assert_eq!(decoded(&encoded(&unsound)), Err(DecodeError::Invalid));
    }

    /// Something to do to some indexes: to have another, or one go on.
    fn change() -> impl Strategy<Value = (u8, u16, u32)> {
        (0..8_u8, 0..3_u16, 0..4_u32)
    }

    proptest! {
        #[test]
        fn indexes_are_kept_as_bytes(changes in vec(change(), 0..24)) {
            let mut indexes = Indexes::default();
            for (what, of, id) in changes {
                let id = IndexId::new(id);
                let next = match what {
                    0..=2 => {
                        let finds = [Sharing::Many.into(), Sharing::One.into(), Finds::Words];
                        let finds = finds[usize::from(what)];
                        let of = (OF.0, PropertyId::new(of));
                        let name = name(&format!("i{id}"));
                        indexes.with(asked(&name), of, finds).map(|(next, _)| next)
                    }
                    3 => indexes.advanced(id, Phase::Ready),
                    4 => indexes.advanced(id, Phase::Leaving),
                    5 => indexes.advanced(id, Phase::Gone),
                    _ => indexes.without(id),
                };
                if let Ok(next) = next {
                    prop_assert!(next == indexes || next.mark() > indexes.mark());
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
        let alike = |at: &mut Indexes| at.held.get_mut(&id).unwrap().name = name("j");
        assert_eq!(broken(&alike), invalid);
        // The bytes of one index, after the 16 of what all have.
        let bytes = encoded(&building);
        let (head, one) = bytes.split_at(16);
        let mut other = one.to_vec();
        other[8] = b'j';
        let mut twice = [head, one, one].concat();
        twice[12] = 2;
        assert_eq!(decoded(&twice), invalid);
        let mut same = [head, one, &other].concat();
        same[12] = 2;
        assert_eq!(decoded(&same), invalid, "a number twice");
        same[16 + one.len()] = 1;
        same[8] = 2;
        assert!(decoded(&same).is_ok(), "but for that");
        let phase = bytes.len() - 9;
        for place in [phase, phase - 1] {
            let mut unknown = bytes.clone();
            unknown[place] = 9;
            assert_eq!(decoded(&unknown), invalid);
        }
    }
}
