//! An index as queries read it.

use oleaph_graph::GlobalVertexId;

use super::entry::{self, Shelf};
use super::part::Part;
use super::{Finds, Index, IndexId, Sharing, Sought};
use crate::catalog::index::by::By;
use crate::catalog::layout::Numbered;
use crate::catalog::mark::Mark;
use crate::catalog::name::Name;
use crate::catalog::source::Clause;

/// An index that is ready, as the [`Indexes`](super::Indexes) of a query say
/// it is, and up to which mark that holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Readable {
    id: IndexId,
    index: Index,
    /// The mark of the indexes that say so.
    by: Mark,
}

impl Readable {
    /// Index `id`, which is `index` as those marked `by` say.
    pub(super) const fn new(id: IndexId, index: Index, by: Mark) -> Self {
        Self { id, index, by }
    }

    /// Whether it tells of every vertex that it is of, where a partition,
    /// any one, is marked `mark`.
    pub(crate) fn is_whole_by(&self, mark: Mark) -> bool {
        self.index.is_known_by(mark) && mark <= self.by
    }

    /// What it goes by.
    pub(crate) const fn by(&self) -> &By<Part> {
        self.index.by()
    }

    /// What is true of all that it tells of, where that is not all that carries
    /// its label.
    pub(crate) fn among<T>(&self, told: impl FnOnce(&Clause) -> T) -> Option<T> {
        self.index.among(told)
    }

    /// The properties that it goes by, where it is of all that has something
    /// under the first of them.
    pub(crate) fn plain(&self) -> Option<By> {
        self.index.plain()
    }

    /// Since which mark it is there.
    pub(super) const fn since(&self) -> Mark {
        self.index.since()
    }

    /// What may be looked for in it.
    pub(crate) const fn sought(&self) -> Sought {
        self.index.sought
    }

    /// What it is called; `None` where the graph has none such, but only someone.
    pub(crate) fn name(&self) -> Option<&Name> {
        (self.sought() != Sought::Seen).then(|| self.index.name())
    }

    /// What it finds what it is of by.
    pub(crate) const fn finds(&self) -> Finds {
        self.index.finds()
    }

    /// How many may have one value.
    pub(crate) const fn sharing(&self) -> Sharing {
        self.index.sharing()
    }

    /// All of its entries, or those of the edges of the vertex they are
    /// `beside`, where each has its own.
    pub(crate) fn shelf(&self, beside: Option<GlobalVertexId>) -> Shelf {
        let whole = || Shelf::whole(self.id);
        beside.map_or_else(whole, |vertex| Shelf::at(self.id, vertex))
    }

    /// The vertices that `entries` of it tell of.
    pub(crate) fn vertices<'e>(
        &self,
        entries: &'e [(Vec<u8>, Vec<u8>)],
    ) -> impl Iterator<Item = GlobalVertexId> + use<'_, 'e> {
        let entries = entries.iter();
        entries.filter_map(|(key, value)| self.index.vertex(key, value))
    }

    /// The edges that `entries` of it tell of.
    pub(crate) fn edges<'e>(
        &self,
        entries: &'e [(Vec<u8>, Vec<u8>)],
    ) -> impl Iterator<Item = Numbered> + use<'_, 'e> {
        let entries = entries.iter();
        entries.filter_map(|(key, value)| self.index.edge(key, value))
    }

    /// What of an entry of it, which has the contents of values, tells of whose they are.
    pub(crate) fn whom<'e>(&self, (key, value): &'e (Vec<u8>, Vec<u8>)) -> &'e [u8] {
        entry::whom(self.index.carriers(), key, value)
    }
}

#[cfg(test)]
mod tests {
    use lara_graph::NodeLabel;
    use oleaph_data::PropertyId;

    use crate::catalog::index::{Phase, Sharing};
    use crate::catalog::name::Name;
    use crate::catalog::{Catalog, Named};

    fn name(text: &str) -> Name {
        Name::new(text).unwrap()
    }

    /// The rules of `specs/indexes`, with another index that comes later.
    #[test]
    fn an_index_is_read_where_the_partition_and_the_reader_know_it_is_ready() {
        let person = Named::NodeLabel(name("Person"));
        let first = Catalog::default().learn([&person]).unwrap();
        let label = first.node_label(&name("Person")).unwrap();
        let [of, more] = [1, 2].map(|property| (label, PropertyId::new(property)));
        let (building, id) = first.index(&name("i"), of, Sharing::Many).unwrap();
        let ready = building.advance(id, Phase::Ready).unwrap();
        let leaving = ready.advance(id, Phase::Leaving).unwrap();
        let (other, _) = ready.index(&name("j"), more, Sharing::Many).unwrap();
        let may_read = |by: &Catalog, at: &Catalog| {
            let index = by.readable(of.0).next();
            index.is_some_and(|index| index.is_whole_by(at.mark()))
        };
        assert!(may_read(&ready, &ready));
        assert!(may_read(&other, &ready), "nothing is new of this one");
        assert!(!may_read(&ready, &building), "it may be building there");
        assert!(!may_read(&ready, &other), "the reader's are old");
        assert!(!may_read(&ready, &leaving));
        assert!(!may_read(&leaving, &leaving));
        assert!(!may_read(&building, &building));
        let of_ready: Vec<_> = ready.readable(label).collect();
        assert_eq!(of_ready.len(), 1);
        assert_eq!(of_ready[0].plain().unwrap().alone(), Some(of.1));
        let other_label = NodeLabel::new(0x8009);
        assert_eq!(ready.readable(other_label).next(), None, "there is none");
        for not_read in [&building, &leaving] {
            assert_eq!(not_read.readable(of.0).next(), None);
        }
    }
}
