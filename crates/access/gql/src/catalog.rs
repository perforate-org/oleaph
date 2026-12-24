//! The names of a graph's labels and properties.

pub(crate) mod index;
pub(crate) mod mark;
pub(crate) mod name;
pub(crate) mod numbers;

use std::collections::BTreeSet;

use lara_graph::{EdgeLabel, NodeLabel};
use oleaph_codec::{DecodeError, Reader};
use oleaph_data::PropertyId;
use oleaph_graph::Vgp;

use self::index::entry::Stretch;
use self::index::readable::Readable;
use self::index::{Carriers, Index, IndexId, Indexes, Phase, Sharing, Unindexed};
use self::mark::Mark;
use self::name::Name;
use self::numbers::{Kind, Numbers, is_given};

/// Which number each name of a namespace's graph goes by: its node labels,
/// its edge labels and its properties, each kind apart.
///
/// A graph keeps numbers alone. A name is given one when it is first
/// written ([`Catalog::learn`]), from 32,768 on, and goes by it for good,
/// so what a reader finds in an older catalog still holds, and all that it
/// can lack are names given since. A program that numbers its labels
/// itself, below that, can say what a number is called
/// ([`Catalog::call`]): then a query and the program find the same edges.
///
/// A label of edges is given two numbers, of which it goes by the first, an
/// even one. By the second go its edges that have properties
/// ([`Linked`](crate::Linked)).
///
/// Two labels of a kind never differ in the case of their ASCII letters
/// alone, for SQL would not tell them apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Catalog {
    version: u64,
    node_labels: Numbers,
    edge_labels: Numbers,
    properties: Numbers,
    indexes: Indexes,
}

/// A label or a property by its name, as a query writes it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Named {
    /// A label of nodes.
    NodeLabel(Name),
    /// A label of edges.
    EdgeLabel(Name),
    /// A property.
    Property(Name),
}

/// Why a name was given no number. The catalog is as it was.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unnamed {
    /// Every number there is to give is given.
    #[error("every number is taken")]
    Full,
    /// The number is one a catalog gives, not a program.
    #[error("a program numbers its labels and properties below 32768, not {0}")]
    Reserved(u16),
    /// The number has another name, or the name, or one that differs in
    /// case alone, has another number.
    #[error("{number} is called {name}")]
    Taken {
        /// The number.
        number: u16,
        /// What it is called.
        name: Name,
    },
}

impl Default for Catalog {
    /// The catalog of a graph in which nothing was named.
    fn default() -> Self {
        Self {
            version: 0,
            node_labels: Numbers::new(Kind::NodeLabel),
            edge_labels: Numbers::new(Kind::EdgeLabel),
            properties: Numbers::new(Kind::Property),
            indexes: Indexes::default(),
        }
    }
}

impl Catalog {
    /// How many changes made it: of two catalogs of one namespace, the one
    /// with the higher version is newer.
    #[must_use]
    pub const fn version(&self) -> u64 {
        self.version
    }

    /// The label of nodes called `name`.
    #[must_use]
    pub fn node_label(&self, name: &Name) -> Option<NodeLabel> {
        self.node_labels.number(name).map(NodeLabel::new)
    }

    /// The label of edges called `name`.
    #[must_use]
    pub fn edge_label(&self, name: &Name) -> Option<EdgeLabel> {
        self.edge_labels.number(name).map(EdgeLabel::new)
    }

    /// The property called `name`.
    #[must_use]
    pub fn property(&self, name: &Name) -> Option<PropertyId> {
        self.properties.number(name).map(PropertyId::new)
    }

    /// What `label` is called.
    #[must_use]
    pub fn node_label_name(&self, label: NodeLabel) -> Option<&Name> {
        self.node_labels.name(label.id())
    }

    /// What `label` is called.
    #[must_use]
    pub fn edge_label_name(&self, label: EdgeLabel) -> Option<&Name> {
        self.edge_labels.name(label.id())
    }

    /// What `property` is called.
    #[must_use]
    pub fn property_name(&self, property: PropertyId) -> Option<&Name> {
        self.properties.name(property.get())
    }

    /// The labels of nodes with their names, in the order of their
    /// numbers.
    pub fn node_labels(&self) -> impl Iterator<Item = (NodeLabel, &Name)> {
        self.node_labels
            .iter()
            .map(|(number, name)| (NodeLabel::new(number), name))
    }

    /// The labels of edges with their names, in the order of their
    /// numbers.
    pub fn edge_labels(&self) -> impl Iterator<Item = (EdgeLabel, &Name)> {
        self.edge_labels
            .iter()
            .map(|(number, name)| (EdgeLabel::new(number), name))
    }

    /// The next catalog, in which each of `names` has a number; this one
    /// when all have one.
    ///
    /// # Errors
    ///
    /// [`Unnamed::Taken`] when a label differs from another in case alone,
    /// and [`Unnamed::Full`] when no number is left.
    pub fn learn<'n>(&self, names: impl IntoIterator<Item = &'n Named>) -> Result<Self, Unnamed> {
        self.changed(|next| {
            names.into_iter().try_fold(false, |changed, named| {
                let (numbers, name) = next.of(named);
                Ok(numbers.learn(name)? || changed)
            })
        })
    }

    /// The next catalog, in which `number`, one that a program chose, is
    /// called what `named` says; this one when it is already.
    ///
    /// # Errors
    ///
    /// [`Unnamed::Taken`] when the number or the name is, and
    /// [`Unnamed::Reserved`] for a number from 32,768 on.
    pub fn call(&self, number: u16, named: &Named) -> Result<Self, Unnamed> {
        self.changed(|next| {
            let (numbers, name) = next.of(named);
            numbers.call(number, name)
        })
    }

    /// The indexes of the graph.
    #[must_use]
    pub const fn indexes(&self) -> &Indexes {
        &self.indexes
    }

    /// Where the entries of index `id` lie, each stretch with a partition whose
    /// shard holds what it begins with; nowhere when there is no such index.
    #[must_use]
    pub fn stretches(&self, id: IndexId) -> Vec<(Vgp, Stretch)> {
        let index = self.indexes.get(id);
        index.map_or_else(Vec::new, |index| index.stretches(id))
    }

    /// The index that tells which of `carriers` have a value under
    /// `property`, if queries read it.
    pub(crate) fn readable(
        &self,
        carriers: impl Into<Carriers>,
        property: PropertyId,
    ) -> Option<Readable> {
        self.indexes.readable(carriers.into(), property)
    }

    /// The mark of a partition whose vertices are changed by this catalog.
    #[must_use]
    pub const fn mark(&self) -> Mark {
        self.indexes.mark()
    }

    /// The number of the index called `name`, if it is of that `sharing`.
    #[must_use]
    pub fn index_called(&self, name: &Name, sharing: Sharing) -> Option<IndexId> {
        let (id, index) = self.indexes.named(name)?;
        (index.sharing() == sharing).then_some(id)
    }

    /// Whether index `id` is still being built, rather than whole.
    ///
    /// # Errors
    ///
    /// [`Unindexed::Missing`], and [`Unindexed::Untimely`] when it goes.
    pub fn is_building(&self, id: IndexId) -> Result<bool, Unindexed> {
        let index = self.indexes.get(id).ok_or(Unindexed::Missing(id))?;
        match index.phase() {
            Phase::Building => Ok(true),
            Phase::Ready => Ok(false),
            Phase::Leaving | Phase::Gone => Err(Unindexed::Untimely(index.name().clone())),
        }
    }

    /// The next catalog, with an index `name` of what carries a label, `of`, by
    /// `property`, which is to be built, and its number: this one, when it
    /// has that index and someone left it half built.
    ///
    /// # Errors
    ///
    /// [`Unindexed::Foreign`] for a label that a program numbered,
    /// [`Unindexed::Named`], [`Unindexed::Alike`] and [`Unindexed::Full`].
    pub fn index(
        &self,
        name: &Name,
        (of, property): (impl Into<Carriers>, PropertyId),
        sharing: Sharing,
    ) -> Result<(Self, IndexId), Unindexed> {
        let of = of.into();
        if !is_given(of.number()) {
            return Err(Unindexed::Foreign(of.number()));
        }
        let (indexes, id) = self.indexes.with(name, (of, property), sharing)?;
        Ok((self.indexed(indexes), id))
    }

    /// The next catalog, in which index `id` has come to `phase`: this one,
    /// when it had, also when it is further on its way out.
    ///
    /// # Errors
    ///
    /// [`Unindexed::Missing`], and [`Unindexed::Untimely`] when that is not
    /// the next of its phases.
    pub fn advance(&self, id: IndexId, phase: Phase) -> Result<Self, Unindexed> {
        let at = self.indexes.get(id).map(Index::phase);
        let is_out = phase >= Phase::Leaving && at >= Some(phase);
        if is_out || at == Some(phase) {
            return Ok(self.clone());
        }
        Ok(self.indexed(self.indexes.advanced(id, phase)?))
    }

    /// The next catalog, without index `id`, which is gone.
    ///
    /// # Errors
    ///
    /// [`Unindexed::Missing`], and [`Unindexed::Untimely`] when it is not
    /// gone.
    pub fn forget(&self, id: IndexId) -> Result<Self, Unindexed> {
        Ok(self.indexed(self.indexes.without(id)?))
    }

    /// The next catalog, with `indexes`: this one, when it has them.
    fn indexed(&self, indexes: Indexes) -> Self {
        if indexes == self.indexes {
            return self.clone();
        }
        Self {
            version: self.version.saturating_add(1),
            indexes,
            ..self.clone()
        }
    }

    /// This catalog after `change`, a version later if that says it
    /// changed something.
    fn changed(
        &self,
        change: impl FnOnce(&mut Self) -> Result<bool, Unnamed>,
    ) -> Result<Self, Unnamed> {
        let mut next = self.clone();
        if change(&mut next)? {
            // A catalog changes once a name, of which there are fewer than
            // 2^18.
            next.version = next.version.saturating_add(1);
        }
        Ok(next)
    }

    /// The numbers of the kind of `named`, and its name.
    const fn of<'n>(&mut self, named: &'n Named) -> (&mut Numbers, &'n Name) {
        match named {
            Named::NodeLabel(name) => (&mut self.node_labels, name),
            Named::EdgeLabel(name) => (&mut self.edge_labels, name),
            Named::Property(name) => (&mut self.properties, name),
        }
    }

    /// What it says of `names`, and nothing of the others.
    pub(crate) fn only(&self, names: &BTreeSet<Name>) -> Self {
        Self {
            version: self.version,
            node_labels: self.node_labels.only(names),
            edge_labels: self.edge_labels.only(names),
            properties: self.properties.only(names),
            indexes: self.indexes.clone(),
        }
    }

    /// Its bytes: `version u64 | node labels | edge labels | properties |
    /// indexes`.
    ///
    /// # Errors
    ///
    /// When it has more names than a length can say.
    pub fn encode(&self) -> std::io::Result<Vec<u8>> {
        let mut out = self.version.to_le_bytes().to_vec();
        self.node_labels.encode(&mut out)?;
        self.edge_labels.encode(&mut out)?;
        self.properties.encode(&mut out)?;
        self.indexes.encode(&mut out)?;
        Ok(out)
    }

    /// The catalog `bytes` keep.
    ///
    /// # Errors
    ///
    /// [`DecodeError`] when `bytes` are no catalog.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let catalog = Self {
            version: reader.read()?,
            node_labels: Numbers::decode(Kind::NodeLabel, &mut reader)?,
            edge_labels: Numbers::decode(Kind::EdgeLabel, &mut reader)?,
            properties: Numbers::decode(Kind::Property, &mut reader)?,
            indexes: Indexes::decode(&mut reader)?,
        };
        reader.finish()?;
        Ok(catalog)
    }
}

#[cfg(test)]
mod tests {
    use lara_graph::{EdgeLabel, NodeLabel};
    use oleaph_codec::DecodeError;
    use oleaph_data::PropertyId;
    use proptest::collection::vec;
    use proptest::prelude::*;

    use super::index::{Phase, Sharing, Unindexed};
    use super::{Catalog, Name, Named, Unnamed};

    fn name(text: &str) -> Name {
        Name::new(text).unwrap()
    }

    fn named() -> impl Strategy<Value = Named> {
        ("[abAB]{1,2}", 0..3).prop_map(|(text, kind)| match kind {
            0 => Named::NodeLabel(name(&text)),
            1 => Named::EdgeLabel(name(&text)),
            _ => Named::Property(name(&text)),
        })
    }

    /// The number `catalog` has for `named`.
    fn number(catalog: &Catalog, named: &Named) -> Option<u16> {
        match named {
            Named::NodeLabel(name) => catalog.node_label(name).map(NodeLabel::id),
            Named::EdgeLabel(name) => catalog.edge_label(name).map(EdgeLabel::id),
            Named::Property(name) => catalog.property(name).map(PropertyId::get),
        }
    }

    proptest! {
            #[test]
            fn a_name_keeps_its_number_through_every_change(
                steps in vec((named(), proptest::option::of(0_u16..4)), 0..24),
            ) {
                let mut catalog = Catalog::default();
                let mut known = Vec::<(Named, u16)>::new();
                for (named, chosen) in steps {
                    let changed = chosen.map_or_else(
    || catalog.learn([&named]),
    |chosen| catalog.call(chosen, &named),
    );
                    let before = number(&catalog, &named);
                    match changed {
                        Ok(next) => {
                            let given = number(&next, &named).unwrap();
                            prop_assert_eq!(next.version() > catalog.version(), before.is_none());
                            prop_assert!(before.is_none_or(|before| before == given));
                            prop_assert_eq!(chosen.unwrap_or(given), given);
                            known.push((named, given));
                            catalog = next;
                        }
                        Err(Unnamed::Taken { .. }) => {
    prop_assert!(before.is_none() || before != chosen, "it was so");
    }
                        Err(other) => prop_assert!(false, "{}", other),
                    }
                    for (earlier, given) in &known {
                        prop_assert_eq!(number(&catalog, earlier), Some(*given));
                    }
                    let bytes = catalog.encode().unwrap();
                    prop_assert_eq!(Catalog::decode(&bytes), Ok(catalog.clone()));
                }
            }
        }

    #[test]
    fn names_are_given_numbers_from_the_upper_half() {
        let person = Named::NodeLabel(name("Person"));
        let city = Named::NodeLabel(name("City"));
        let knows = Named::EdgeLabel(name("knows"));
        let age = Named::Property(name("age"));
        let catalog = Catalog::default()
            .learn([&person, &city, &knows, &age])
            .unwrap();
        assert_eq!(catalog.version(), 1, "one change");
        assert_eq!(number(&catalog, &person), Some(0x8000));
        assert_eq!(number(&catalog, &city), Some(0x8001));
        assert_eq!(number(&catalog, &knows), Some(0x8000), "a kind apart");
        assert_eq!(number(&catalog, &age), Some(0x8000));
        let labels: Vec<_> = catalog.node_labels().collect();
        assert_eq!(
            labels,
            [
                (NodeLabel::new(0x8000), &name("Person")),
                (NodeLabel::new(0x8001), &name("City"))
            ]
        );
        let edges: Vec<_> = catalog.edge_labels().collect();
        assert_eq!(edges, [(EdgeLabel::new(0x8000), &name("knows"))]);
        assert_eq!(
            catalog.node_label_name(NodeLabel::new(0x8001)),
            Some(&name("City"))
        );
        assert_eq!(
            catalog.edge_label_name(EdgeLabel::new(0x8000)),
            Some(&name("knows"))
        );
        assert_eq!(
            catalog.property_name(PropertyId::new(0x8000)),
            Some(&name("age"))
        );
        assert_eq!(catalog.property_name(PropertyId::new(1)), None);
        assert_eq!(catalog.learn([&person, &age]), Ok(catalog.clone()));
    }

    #[test]
    fn a_programs_number_can_be_called_something() {
        let follows = Named::EdgeLabel(name("follows"));
        let catalog = Catalog::default().call(0, &follows).unwrap();
        assert_eq!(
            catalog.edge_label(&name("follows")),
            Some(EdgeLabel::new(0))
        );
        assert_eq!(catalog.learn([&follows]), Ok(catalog.clone()), "known");
        let taken = Err(Unnamed::Taken {
            number: 0,
            name: name("follows"),
        });
        assert_eq!(catalog.call(1, &follows), taken, "it has a number");
        let blocks = Named::EdgeLabel(name("blocks"));
        assert_eq!(catalog.call(0, &blocks), taken, "the number has a name");
        assert!(catalog.call(0x7FFF, &blocks).is_ok(), "the last to choose");
        assert_eq!(
            catalog.call(0x8000, &blocks),
            Err(Unnamed::Reserved(0x8000))
        );
    }

    #[test]
    fn labels_never_differ_in_case_alone_and_properties_may() {
        let catalog = Catalog::default()
            .learn([
                &Named::NodeLabel(name("Person")),
                &Named::Property(name("Age")),
            ])
            .unwrap();
        assert_eq!(catalog.node_label(&name("person")), None, "as written");
        assert_eq!(
            catalog.learn([&Named::NodeLabel(name("PERSON"))]),
            Err(Unnamed::Taken {
                number: 0x8000,
                name: name("Person"),
            })
        );
        let catalog = catalog.learn([&Named::Property(name("age"))]).unwrap();
        assert_eq!(
            catalog.property(&name("age")),
            Some(PropertyId::new(0x8001))
        );
        assert_eq!(
            catalog.property(&name("Age")),
            Some(PropertyId::new(0x8000))
        );
    }

    #[test]
    fn a_catalog_has_indexes_of_the_labels_it_gave() {
        let catalog = Catalog::default()
            .call(7, &Named::NodeLabel(name("Mine")))
            .unwrap()
            .learn([&Named::NodeLabel(name("Person"))])
            .unwrap();
        let age = PropertyId::new(1);
        let mine = (catalog.node_label(&name("Mine")).unwrap(), age);
        assert_eq!(
            catalog.index(&name("i"), mine, Sharing::Many),
            Err(Unindexed::Foreign(7))
        );
        let person = (catalog.node_label(&name("Person")).unwrap(), age);
        let (mut catalog, id) = catalog.index(&name("i"), person, Sharing::Many).unwrap();
        for phase in [Phase::Ready, Phase::Leaving, Phase::Gone] {
            let next = catalog.advance(id, phase).unwrap();
            assert!(next.version() > catalog.version(), "a newer one");
            assert_eq!(next.indexes().get(id).unwrap().phase(), phase);
            assert_eq!(Catalog::decode(&next.encode().unwrap()), Ok(next.clone()));
            assert_eq!(next.advance(id, phase), Ok(next.clone()), "it is there");
            catalog = next;
        }
        assert_eq!(catalog.advance(id, Phase::Leaving), Ok(catalog.clone()));
        let untimely = Unindexed::Untimely(name("i"));
        assert_eq!(catalog.advance(id, Phase::Ready), Err(untimely));
        let last = catalog.forget(id).unwrap();
        assert!(last.version() > catalog.version(), "a newer one");
        assert_eq!(last.indexes().get(id), None);
        assert_eq!(last.forget(id), Err(Unindexed::Missing(id)));
    }

    #[test]
    fn an_index_left_half_built_is_the_one_to_go_on_with() {
        let person = Named::NodeLabel(name("Person"));
        let catalog = Catalog::default().learn([&person]).unwrap();
        let label = catalog.node_label(&name("Person")).unwrap();
        let [age, size] = [1, 2].map(|number| (label, PropertyId::new(number)));
        let i = name("i");
        let (begun, id) = catalog.index(&i, age, Sharing::Many).unwrap();
        assert_eq!(begun.is_building(id), Ok(true));
        assert_eq!(begun.index(&i, age, Sharing::Many), Ok((begun.clone(), id)));
        let named = Err(Unindexed::Named(i.clone()));
        assert_eq!(begun.index(&i, size, Sharing::Many), named);
        assert_eq!(begun.index(&i, age, Sharing::One), named);
        assert_eq!(begun.index_called(&i, Sharing::Many), Some(id));
        assert_eq!(begun.index_called(&i, Sharing::One), None);
        assert_eq!(begun.index_called(&name("j"), Sharing::Many), None);

        let ready = begun.advance(id, Phase::Ready).unwrap();
        assert_eq!(ready.is_building(id), Ok(false));
        assert_eq!(ready.index(&i, age, Sharing::Many), named);
        let leaving = ready.advance(id, Phase::Leaving).unwrap();
        assert_eq!(leaving.is_building(id), Err(Unindexed::Untimely(i)));
        assert_eq!(catalog.is_building(id), Err(Unindexed::Missing(id)));
        assert_eq!(
            catalog.advance(id, Phase::Ready),
            Err(Unindexed::Missing(id))
        );
    }

    #[test]
    fn other_bytes_are_no_catalog() {
        let labels = |entries: &[(u16, &str)]| {
            let mut bytes = 1_u64.to_le_bytes().to_vec();
            bytes.extend_from_slice(&u32::try_from(entries.len()).unwrap().to_le_bytes());
            for (number, name) in entries {
                bytes.extend_from_slice(&number.to_le_bytes());
                oleaph_codec::put_bytes(&mut bytes, name.as_bytes()).unwrap();
            }
            // No edge labels, no properties, and no index was ever made.
            bytes.extend_from_slice(&[0; 24]);
            Catalog::decode(&bytes).map(|catalog| catalog.node_labels().count())
        };
        assert_eq!(labels(&[(1, "a"), (2, "b"), (0xFFFE, "c")]), Ok(3));
        for (entries, why) in [
            ([(2, "a"), (1, "b")], "out of order"),
            ([(1, "a"), (1, "b")], "a number twice"),
            ([(1, "a"), (2, "A")], "a label twice but for case"),
            ([(1, "a"), (2, "")], "no name"),
            ([(1, "a"), (0xFFFF, "b")], "the graph's own number"),
        ] {
            assert_eq!(labels(&entries), Err(DecodeError::Invalid), "{why}");
        }
        assert_eq!(Catalog::decode(&[0; 37]), Err(DecodeError::Trailing));
        assert_eq!(Catalog::decode(&[0; 35]), Err(DecodeError::Truncated));
    }
}
