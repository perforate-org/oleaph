//! What someone sees of a graph, by its numbers.
//!
//! - A vertex is seen for any label it carries that is seen, and shows only
//!   those of its labels.
//! - An edge is seen when its label and both of its ends are.
//! - A property is seen where a label that is seen lets it be read.
//!
//! There is no seeing an edge from one of its ends alone: `(a)-[r]->(b)` and
//! `(b)<-[r]-(a)` say the same, and which end a query begins at is for its
//! plan to choose.

use std::collections::{BTreeMap, BTreeSet};
use std::io;

use lara_graph::{EdgeLabel, NodeLabel};
use oleaph_codec::{DecodeError, Reader, put_count};
use oleaph_data::PropertyId;

use super::numbers::{Numbers, as_named};
use super::permit::{Allowed, Extent, Right, Selected};

const NONE: u8 = 0;
const ALL: u8 = 1;
const THESE: u8 = 2;

/// The properties that may be read of something.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Readable {
    /// All of them.
    All,
    /// These.
    These(BTreeSet<PropertyId>),
}

impl Default for Readable {
    fn default() -> Self {
        Self::These(BTreeSet::new())
    }
}

impl Readable {
    fn has(&self, property: PropertyId) -> bool {
        match self {
            Self::All => true,
            Self::These(these) => these.contains(&property),
        }
    }

    /// What `self` or `other` has.
    fn or(self, other: &Self) -> Self {
        match (self, other) {
            (Self::These(these), Self::These(others)) => Self::These(&these | others),
            (Self::All, _) | (_, Self::All) => Self::All,
        }
    }

    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::All => out.push(ALL),
            Self::These(these) => {
                out.push(THESE);
                put_count(out, these.len())?;
                let numbers = these.iter().map(|property| property.get());
                out.extend(numbers.flat_map(u16::to_le_bytes));
            }
        }
        Ok(())
    }

    /// What `tag` and what is ahead in `reader` say.
    fn decode(tag: u8, reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match tag {
            ALL => Ok(Self::All),
            THESE => {
                let these = (0..reader.read::<u32>()?).map(|_| reader.read());
                let these = these.map(|number| number.map(PropertyId::new));
                these.collect::<Result<_, _>>().map(Self::These)
            }
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// What is seen of the vertices, or of the edges, by their labels.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ByLabel<L> {
    /// What may be read of each, whatever its labels, if all are seen.
    all: Option<Readable>,
    /// What may be read for each label that is seen.
    labels: BTreeMap<L, Readable>,
}

impl<L: Ord + Copy> ByLabel<L> {
    /// What `allowed` lets see of what `all` selects, and of what `one`
    /// selects by a label, by the names in `properties`.
    fn new(
        allowed: &Allowed,
        properties: &Numbers,
        all: &Selected,
        one: impl Fn(&Selected) -> Option<L>,
    ) -> Self {
        let read = |extent: &Extent| match extent {
            Extent::All => Readable::All,
            Extent::Property(name) => {
                let property = properties.number(name).map(PropertyId::new);
                Readable::These(property.into_iter().collect())
            }
        };
        let (mut seen, mut whole) = (BTreeSet::new(), Readable::default());
        let mut reads = BTreeMap::<L, Readable>::new();
        let mut is_all = None;
        for permit in allowed.iter() {
            match (permit.of() == all, permit.right()) {
                (true, Right::See) => is_all = Some(()),
                (true, Right::Read(extent)) => whole = whole.or(&read(extent)),
                (false, right) => match (one(permit.of()), right) {
                    (Some(label), Right::See) => {
                        let _new = seen.insert(label);
                    }
                    (Some(label), Right::Read(extent)) => {
                        let reads = reads.entry(label).or_default();
                        *reads = std::mem::take(reads).or(&read(extent));
                    }
                    (None, _) => {}
                },
            }
        }
        // What may be read of something is of no use to whoever may not see
        // that it is there.
        reads.retain(|label, _| is_all.is_some() || seen.contains(label));
        for label in seen {
            let _reads = reads.entry(label).or_default();
        }
        for readable in reads.values_mut() {
            *readable = std::mem::take(readable).or(&whole);
        }
        Self {
            all: is_all.map(|()| whole),
            labels: reads,
        }
    }

    /// Whether what carries `label` is seen for that.
    fn sees(&self, label: L) -> bool {
        self.all.is_some() || self.labels.contains_key(&label)
    }

    /// Whether `property` may be read of what carries `labels`.
    fn reads(&self, labels: &[L], property: PropertyId) -> bool {
        let mut by_label = labels.iter().filter_map(|label| self.labels.get(label));
        self.all.iter().any(|all| all.has(property)) || by_label.any(|by| by.has(property))
    }

    fn reads_somewhere(&self, property: PropertyId) -> bool {
        let mut all = self.all.iter().chain(self.labels.values());
        all.any(|readable| readable.has(property))
    }

    /// Appends it, each label by its `number`.
    fn encode(&self, out: &mut Vec<u8>, number: impl Fn(L) -> u16) -> io::Result<()> {
        match &self.all {
            None => out.push(NONE),
            Some(all) => all.encode(out)?,
        }
        put_count(out, self.labels.len())?;
        for (label, readable) in &self.labels {
            out.extend_from_slice(&number(*label).to_le_bytes());
            readable.encode(out)?;
        }
        Ok(())
    }

    /// Reads what [`Self::encode`] wrote, where a number is that of the label
    /// that `label` says.
    fn decode(reader: &mut Reader<'_>, label: impl Fn(u16) -> L) -> Result<Self, DecodeError> {
        let all = match reader.read()? {
            NONE => None,
            tag => Some(Readable::decode(tag, reader)?),
        };
        let labels = (0..reader.read::<u32>()?).map(|_| {
            let label = label(reader.read()?);
            let tag = reader.read()?;
            Ok((label, Readable::decode(tag, reader)?))
        });
        Ok(Self {
            all,
            labels: labels.collect::<Result<_, DecodeError>>()?,
        })
    }
}

/// What someone sees of a graph, by the numbers of its labels and properties.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Visible {
    nodes: ByLabel<NodeLabel>,
    edges: ByLabel<EdgeLabel>,
}

impl Visible {
    /// What `allowed` lets see of a graph whose vertex labels, edge labels and
    /// properties are called by `names`. A name that they lack is of nothing
    /// yet.
    pub(super) fn new(allowed: &Allowed, names: [&Numbers; 3]) -> Self {
        let [nodes, edges, properties] = names;
        let node = |of: &Selected| match of {
            Selected::Nodes(name) => nodes.number(name).map(NodeLabel::new),
            Selected::AllNodes | Selected::AllEdges | Selected::Edges(_) => None,
        };
        let edge = |of: &Selected| match of {
            Selected::Edges(name) => edges.number(name).map(EdgeLabel::new),
            Selected::AllNodes | Selected::AllEdges | Selected::Nodes(_) => None,
        };
        Self {
            nodes: ByLabel::new(allowed, properties, &Selected::AllNodes, node),
            edges: ByLabel::new(allowed, properties, &Selected::AllEdges, edge),
        }
    }

    /// Whether all vertices are seen, so that none has to be looked at to
    /// know that it is.
    pub(crate) const fn has_all_nodes(&self) -> bool {
        self.nodes.all.is_some()
    }

    /// The labels for which a vertex is seen, where not all are.
    pub(crate) fn node_labels(&self) -> impl Iterator<Item = NodeLabel> {
        self.nodes.labels.keys().copied()
    }

    /// Whether what carries `label` is seen for that.
    pub(crate) fn has_nodes(&self, label: NodeLabel) -> bool {
        self.nodes.sees(label)
    }

    /// Whether a vertex that carries `labels` is seen.
    pub(crate) fn has_node(&self, labels: &[NodeLabel]) -> bool {
        self.has_all_nodes() || labels.iter().any(|label| self.has_nodes(*label))
    }

    /// Whether the edges that the graph keeps by `label` are seen where their
    /// ends are.
    pub(crate) fn has_edges(&self, label: EdgeLabel) -> bool {
        self.edges.sees(as_named(label))
    }

    /// Whether a vertex that carries `labels` shows what it has under
    /// `property`.
    pub(crate) fn node_shows(&self, labels: &[NodeLabel], property: PropertyId) -> bool {
        self.nodes.reads(labels, property)
    }

    /// Whether an edge that the graph keeps by `label` does.
    pub(crate) fn edge_shows(&self, label: EdgeLabel, property: PropertyId) -> bool {
        self.edges.reads(&[as_named(label)], property)
    }

    /// Whether there may be anything that does.
    pub(crate) fn shows_somewhere(&self, property: PropertyId) -> bool {
        self.nodes.reads_somewhere(property) || self.edges.reads_somewhere(property)
    }

    /// Appends it: what is seen of the vertices, then of the edges.
    ///
    /// ```text
    /// by label = (0 | readable) count u32 (u16(label) readable)*
    /// readable = 1 | 2 count u32 u16(property)*
    /// ```
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        self.nodes.encode(out, NodeLabel::id)?;
        self.edges.encode(out, EdgeLabel::id)
    }

    /// Reads what [`Self::encode`] wrote.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            nodes: ByLabel::decode(reader, NodeLabel::new)?,
            edges: ByLabel::decode(reader, EdgeLabel::new)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use lara_graph::{EdgeLabel, NodeLabel};
    use oleaph_codec::{DecodeError, Reader};
    use oleaph_data::PropertyId;
    use proptest::collection::{btree_map, btree_set, vec};
    use proptest::prelude::*;

    use super::{ByLabel, Readable, Visible};
    use crate::catalog::name::Name;
    use crate::catalog::permit::{Allowed, Extent, Permit, Right, Selected};
    use crate::catalog::table::tests::{KNOWS, PERSON, done};
    use crate::catalog::table::{Column, Rows};
    use crate::catalog::{Catalog, Named};

    fn name(text: &str) -> Name {
        Name::new(text).unwrap()
    }

    fn readables() -> impl Strategy<Value = Readable> {
        let these = btree_set(any::<u16>().prop_map(PropertyId::new), 0..4);
        prop_oneof![Just(Readable::All), these.prop_map(Readable::These)]
    }

    fn by_label<L: Ord + std::fmt::Debug>(
        label: impl Fn(u16) -> L + 'static,
    ) -> impl Strategy<Value = ByLabel<L>> {
        let labels = btree_map(any::<u16>().prop_map(label), readables(), 0..4);
        let all = prop::option::of(readables());
        (all, labels).prop_map(|(all, labels)| ByLabel { all, labels })
    }

    proptest! {
        #[test]
        fn what_is_seen_comes_back_as_it_was(
            nodes in by_label(NodeLabel::new),
            edges in by_label(EdgeLabel::new),
        ) {
            let visible = Visible { nodes, edges };
            let mut bytes = Vec::new();
            visible.encode(&mut bytes).unwrap();
            let mut reader = Reader::new(&bytes);
            prop_assert_eq!(Visible::decode(&mut reader), Ok(visible));
            prop_assert_eq!(reader.finish(), Ok(()));
        }

        #[test]
        fn any_bytes_say_what_is_seen_or_nothing(bytes in vec(any::<u8>(), 0..64)) {
            let _visible = Visible::decode(&mut Reader::new(&bytes));
        }
    }

    #[test]
    fn what_is_seen_in_no_known_way_is_not_read() {
        let visible = Visible::decode(&mut Reader::new(&[3]));
        assert_eq!(visible, Err(DecodeError::Tag(3)));
    }

    #[test]
    fn what_two_permits_let_one_read_is_read() {
        let labels = ["A", "B"].map(|label| Named::NodeLabel(name(label)));
        let properties = ["x", "y", "z"].map(|property| Named::Property(name(property)));
        let names = [&labels[..], &properties].concat();
        let catalog = Catalog::default().learn(&names).unwrap();
        let read = |of, property| {
            let property = Extent::Property(name(property));
            Permit::new(of, Right::Read(property))
        };
        let a = || Selected::Nodes(name("A"));
        let allowed: Allowed = [
            Permit::new(a(), Right::See),
            read(a(), "x"),
            read(a(), "y"),
            read(Selected::AllNodes, "x"),
        ]
        .into_iter()
        .collect();
        let visible = catalog.visible(&allowed);
        let shows = |label, property| {
            let label = catalog.node_label(&name(label)).unwrap();
            let property = catalog.property(&name(property)).unwrap();
            visible.node_shows(&[label], property)
        };
        assert_eq!(
            ["x", "y", "z"].map(|it| shows("A", it)),
            [true, true, false]
        );
        assert_eq!(["x", "y", "z"].map(|it| shows("B", it)), [false; 3]);
    }

    #[test]
    fn an_edge_shows_what_may_be_read_of_its_label() {
        let named = |property| Named::Property(name(property));
        let known = [Named::EdgeLabel(name("K")), named("x"), named("y")];
        let catalog = Catalog::default().learn(&known).unwrap();
        let of = || Selected::Edges(name("K"));
        let read = Right::Read(Extent::Property(name("x")));
        let allowed = [Permit::new(of(), Right::See), Permit::new(of(), read)];
        let visible = catalog.visible(&allowed.into_iter().collect());
        let label = catalog.edge_label(&name("K")).unwrap();
        let shows = ["x", "y"].map(|property| {
            let property = catalog.property(&name(property)).unwrap();
            visible.edge_shows(label, property)
        });
        assert_eq!(shows, [true, false]);
    }

    #[test]
    fn a_table_shows_the_columns_that_are_seen() {
        let (first, nodes) = done(&Catalog::default(), PERSON);
        let (both, edges) = done(&first, KNOWS);
        let see = |of: &Selected| Permit::new(of.clone(), Right::See);
        let read = |of: &Selected, property| {
            let property = Extent::Property(name(property));
            Permit::new(of.clone(), Right::Read(property))
        };
        let person = Selected::Nodes(name("person"));
        let knows = Selected::Edges(name("knows"));
        let columns = |permits: &[Permit]| {
            let allowed: Allowed = permits.iter().cloned().collect();
            let seen = both.seen(&both.visible(&allowed));
            [nodes, edges].map(|rows| {
                let columns = seen.table(rows)?.columns().iter();
                let properties = columns.map(Column::property);
                Some(properties.collect::<Vec<_>>())
            })
        };
        let numbers = |names: &[&str]| {
            let numbers = names.iter().map(|it| both.property(&name(it)).unwrap());
            Some(numbers.collect::<Vec<_>>())
        };
        assert_eq!(columns(&[read(&person, "age")]), [None, None]);
        let some = [see(&person), read(&person, "age")];
        assert_eq!(columns(&some), [numbers(&["age"]), None]);
        let of_edges = [see(&knows), read(&knows, "since")];
        assert_eq!(columns(&of_edges), [None, numbers(&["since"])]);
        assert_eq!(columns(&[see(&knows)]), [None, numbers(&[])]);
    }

    #[test]
    fn a_key_or_a_reference_is_seen_with_all_that_it_is_of() {
        let shop = "CREATE TABLE shop (town TEXT, no INTEGER, PRIMARY KEY (town, no))";
        let (before, _) = done(&Catalog::default(), shop);
        let sale = "CREATE TABLE sale (town TEXT, shop INTEGER, \
                    FOREIGN KEY (town, shop) REFERENCES shop (town, no))";
        let (all, sales) = done(&before, sale);
        let shops = Rows::Nodes(all.node_label(&name("shop")).unwrap());
        let of = |table: &str| Selected::Nodes(name(table));
        let whole = ["shop", "sale"].map(|table| Permit::new(of(table), Right::See));
        let read = [
            ("shop", "town"),
            ("shop", "no"),
            ("sale", "town"),
            ("sale", "shop"),
        ];
        let read = read.map(|(table, column)| {
            let column = Extent::Property(name(column));
            Permit::new(of(table), Right::Read(column))
        });
        let told = |but: Option<usize>| {
            let read = read.iter().enumerate();
            let read = read.filter(|(at, _)| Some(*at) != but).map(|(_, one)| one);
            let allowed: Allowed = whole.iter().chain(read).cloned().collect();
            let seen = all.seen(&all.visible(&allowed));
            let references = seen.table(sales).unwrap().references().len();
            (seen.table(shops).unwrap().keys().len(), references)
        };
        assert_eq!(told(None), (1, 1));
        let less = [0, 1, 2, 3].map(|but| told(Some(but)));
        assert_eq!(less, [(0, 0), (0, 0), (1, 0), (1, 0)]);
    }

    #[test]
    fn the_edges_of_a_table_go_between_labels_that_are_seen() {
        let (person, _) = done(&Catalog::default(), PERSON);
        let (pet, _) = done(&person, "CREATE TABLE pet (name TEXT)");
        let owns = "CREATE EDGE TABLE owns (FROM person TO pet)";
        let (all, owns) = done(&pet, owns);
        let nodes = |label| Selected::Nodes(name(label));
        for (seen, count) in [
            (vec!["person", "pet"], 1),
            (vec!["person"], 0),
            (vec!["pet"], 0),
        ] {
            let of = seen.iter().map(|label| nodes(label));
            let of = of.chain([Selected::Edges(name("owns"))]);
            let allowed: Allowed = of.map(|of| Permit::new(of, Right::See)).collect();
            let shown = all.seen(&all.visible(&allowed));
            assert_eq!(shown.table(owns).unwrap().ends().len(), count, "{seen:?}");
        }
    }

    #[test]
    fn a_condition_is_seen_with_all_that_it_reads() {
        let sql = "CREATE TABLE sale (price INTEGER, cost INTEGER, \
                   CHECK (price > 0), CHECK (price > cost))";
        let (all, sales) = done(&Catalog::default(), sql);
        let of = || Selected::Nodes(name("sale"));
        let told = |read: &[&str]| {
            let read = read.iter().map(|column| {
                let column = Extent::Property(name(column));
                Permit::new(of(), Right::Read(column))
            });
            let whole = std::iter::once(Permit::new(of(), Right::See));
            let allowed: Allowed = whole.chain(read).collect();
            let seen = all.seen(&all.visible(&allowed));
            let conditions = seen.table(sales).unwrap().conditions().iter();
            let written = conditions.map(|condition| condition.says().written().to_owned());
            written.collect::<Vec<_>>()
        };
        assert_eq!(told(&["price", "cost"]).len(), 2);
        let less = told(&["price"]);
        assert!(
            less.len() == 1 && !less.concat().contains("cost"),
            "{less:?}"
        );
        assert!(told(&["cost"]).is_empty());
    }
}
