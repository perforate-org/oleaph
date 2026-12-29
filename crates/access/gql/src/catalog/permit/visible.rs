//! What someone sees of a graph, by its numbers.
//!
//! - A vertex is seen for any label it carries that is seen, and shows only
//!   those of its labels.
//! - An edge is seen when its label and both of its ends are.
//! - A property is seen where a label that is seen lets it be read.
//!
//! What a permit with a condition is of, no label says: that is for the rules
//! that hold of a vertex or an edge ([`Rules`]).
//!
//! There is no seeing an edge from one of its ends alone: `(a)-[r]->(b)` and
//! `(b)<-[r]-(a)` say the same, and which end a query begins at is for its
//! plan to choose.

use std::collections::BTreeSet;
use std::io;

use lara_graph::{EdgeLabel, NodeLabel};
use oleaph_codec::{DecodeError, Reader};
use oleaph_data::PropertyId;
use oleaph_graph::GlobalVertexId;

use super::by_label::{ByLabel, Making, Share, Shown};
use super::criterion::Criterion;
use super::rule::{Rule, RuleId, Rules};
use super::{Allowed, Right};
use crate::catalog::by::By;
use crate::catalog::layout::Layouts;
use crate::catalog::numbers::{Numbers, as_named, is_given};

/// A vertex as someone sees it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Node {
    /// Those of its labels that are seen.
    labels: Vec<NodeLabel>,
    /// The rules that hold of it.
    held: BTreeSet<RuleId>,
}

impl Node {
    /// Those of its labels that are seen.
    pub(crate) fn labels(&self) -> &[NodeLabel] {
        &self.labels
    }
}

/// What someone sees of a graph, by the numbers of its labels and properties.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Visible {
    nodes: ByLabel<NodeLabel>,
    edges: ByLabel<EdgeLabel>,
    rules: Rules,
}

impl AsRef<Rules> for Visible {
    fn as_ref(&self) -> &Rules {
        &self.rules
    }
}

impl Visible {
    /// What `allowed` lets see of a graph whose vertex labels, edge labels and
    /// properties are called by `names`, and which keeps these as `layouts`
    /// says. A name that they lack is of nothing yet.
    pub(in crate::catalog) fn new(
        allowed: &Allowed,
        names: [&Numbers; 3],
        layouts: impl FnOnce() -> Layouts,
    ) -> Self {
        let mut making = Making::by(names);
        let (nodes, edges) = making.both(allowed, |right| match right {
            Right::See => Share::There,
            Right::Read(extent) => Share::Has(extent),
            Right::Select(extent) => Share::Both(extent),
            Right::Create(_) | Right::Update(_) | Right::Delete => Share::Nothing,
        });
        Self {
            nodes,
            edges,
            rules: making.into_rules(layouts),
        }
    }

    /// The rule `id`, of which it depends what is seen.
    pub(crate) fn rule(&self, id: RuleId) -> Option<&Rule> {
        self.rules.get(id)
    }

    /// Each of these.
    pub(crate) fn each_rule(&self) -> impl Iterator<Item = (RuleId, &Rule)> {
        self.rules.iter()
    }

    /// The same, where all the vertices to which the first edge of a rule may
    /// lead are those that go with it in `near`.
    pub(crate) fn approached(
        &self,
        near: impl IntoIterator<Item = (RuleId, BTreeSet<GlobalVertexId>)>,
    ) -> Self {
        Self {
            rules: self.rules.approached(near),
            ..self.clone()
        }
    }

    /// Whether all vertices are seen, so that none has to be looked at to
    /// know that it is.
    pub(crate) const fn has_all_nodes(&self) -> bool {
        self.nodes.has_all()
    }

    /// The labels for which a vertex may be seen, where not all are.
    pub(crate) fn node_labels(&self) -> impl Iterator<Item = NodeLabel> {
        self.nodes.labels()
    }

    /// Whether something that carries `label` may be seen for that.
    pub(crate) fn has_nodes(&self, label: NodeLabel) -> bool {
        self.nodes.may_see(label)
    }

    /// Whether all that carries `label` is seen for that.
    pub(crate) fn always_has_nodes(&self, label: NodeLabel) -> bool {
        self.nodes.sees(label, &BTreeSet::new())
    }

    /// The rules by which something that carries `label` is seen, where not all
    /// is.
    pub(crate) fn node_rules(&self, label: NodeLabel) -> impl Iterator<Item = RuleId> {
        let shown = self.nodes.get(label);
        let rules = shown.and_then(Shown::seen_by);
        rules.into_iter().flatten().copied()
    }

    /// The rules that say what is seen of a vertex that carries `labels`.
    pub(crate) fn rules_of(&self, labels: &[NodeLabel]) -> BTreeSet<RuleId> {
        let shown = labels.iter().filter_map(|label| self.nodes.get(*label));
        shown.flat_map(Shown::rules).collect()
    }

    /// What is seen of a vertex that carries `labels` and of which the rules
    /// `held` hold.
    pub(crate) fn node(&self, labels: &[NodeLabel], held: BTreeSet<RuleId>) -> Node {
        let labels = labels.iter().copied();
        let labels = labels.filter(|label| self.nodes.sees(*label, &held));
        Node {
            labels: labels.collect(),
            held,
        }
    }

    /// Whether `node` is seen.
    pub(crate) const fn has_node(&self, node: &Node) -> bool {
        self.has_all_nodes() || !node.labels.is_empty()
    }

    /// Whether `node` shows what it has under `property`.
    pub(crate) fn node_shows(&self, node: &Node, property: PropertyId) -> bool {
        self.nodes.reads(&node.labels, &node.held, property)
    }

    /// Whether every vertex that is seen for `label` shows what it has under
    /// `property`.
    pub(crate) fn nodes_show(&self, label: NodeLabel, property: PropertyId) -> bool {
        self.nodes.always_reads(label, property)
    }

    /// Whether some of them may.
    pub(crate) fn nodes_may_show(&self, label: NodeLabel, property: PropertyId) -> bool {
        self.nodes.may_read(label, property)
    }

    /// What tells the vertices that are seen for `label` and show the text that
    /// they have under `text` from the others in an index of these texts that goes
    /// by `by`; `None` where that takes a look at the graph.
    pub(crate) fn texts(
        &self,
        (label, text): (NodeLabel, PropertyId),
        by: &By,
    ) -> Option<Criterion> {
        let rule = |id| Criterion::of(self.rule(id)?, by);
        // A program that numbers a label tells no index what carries it.
        let carries = |own: NodeLabel| {
            let is_told = is_given(own.id());
            is_told.then_some(Criterion::Label(own))
        };
        self.nodes.reads_when((label, text), rule, carries)
    }

    /// Whether some of the edges that the graph keeps by `label` may be seen
    /// where their ends are.
    pub(crate) fn has_edges(&self, label: EdgeLabel) -> bool {
        self.edges.may_see(as_named(label))
    }

    /// The rules of which one has to hold of an edge that the graph keeps by
    /// `label` for it to be seen; `None` where all of them are, or none.
    pub(crate) fn edge_rules(&self, label: EdgeLabel) -> Option<&BTreeSet<RuleId>> {
        let shown = self.edges.get(as_named(label))?;
        shown.seen_by().filter(|_| !self.edges.has_all())
    }

    /// Whether all edges that the graph keeps by `label` are seen where their
    /// ends are.
    pub(crate) fn always_has_edges(&self, label: EdgeLabel) -> bool {
        self.edges.sees(as_named(label), &BTreeSet::new())
    }

    /// Whether an edge that is seen and that the graph keeps by `label` shows
    /// what it has under `property`.
    pub(crate) fn edge_shows(&self, label: EdgeLabel, property: PropertyId) -> bool {
        self.edges.always_reads(as_named(label), property)
    }

    /// Whether there may be anything that does.
    pub(crate) fn shows_somewhere(&self, property: PropertyId) -> bool {
        self.nodes.reads_somewhere(property) || self.edges.reads_somewhere(property)
    }

    /// Appends it: what is seen of the vertices, then of the edges.
    ///
    /// ```text
    /// visible  = by label | by label | rules
    /// by label = (0 | readable) count u32 (u16(label) shown)*
    /// shown    = when readable count u32 (u32(rule) readable)*
    /// when     = 0 | 1 count u32 u32(rule)*
    /// readable = 1 | 2 count u32 u16(property)*
    /// ```
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        self.nodes.encode(out, NodeLabel::id)?;
        self.edges.encode(out, EdgeLabel::id)?;
        self.rules.encode(out)
    }

    /// Reads what [`Self::encode`] wrote.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            nodes: ByLabel::decode(reader, NodeLabel::new)?,
            edges: ByLabel::decode(reader, EdgeLabel::new)?,
            rules: Rules::decode(reader)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use lara_graph::{EdgeLabel, NodeLabel};
    use oleaph_codec::{DecodeError, Reader};
    use proptest::collection::vec;
    use proptest::prelude::*;

    use super::{Rules, Visible};
    use crate::catalog::by::By;
    use crate::catalog::index::Finds;
    use crate::catalog::name::Name;
    use crate::catalog::permit::by_label::tests::by_label;
    use crate::catalog::permit::{Allowed, Extent, Permit, Right, Selected};
    use crate::catalog::table::tests::{KNOWS, PERSON, done};
    use crate::catalog::table::{Column, Rows};
    use crate::catalog::{Catalog, Named};
    use crate::{Need, Subject};

    fn name(text: &str) -> Name {
        Name::new(text).unwrap()
    }

    proptest! {
        #[test]
        fn what_is_seen_comes_back_as_it_was(
            nodes in by_label(NodeLabel::new),
            edges in by_label(EdgeLabel::new),
        ) {
            let rules = Rules::default();
            let visible = Visible { nodes, edges, rules };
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
            visible.nodes_show(label, property)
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
    fn what_is_selected_is_there_and_read() {
        let named = |property| Named::Property(name(property));
        let known = [Named::NodeLabel(name("A")), named("x"), named("y")];
        let catalog = Catalog::default().learn(&known).unwrap();
        let select = Right::Select(Extent::Property(name("x")));
        let allowed = [Permit::new(Selected::Nodes(name("A")), select)];
        let visible = catalog.visible(&allowed.into_iter().collect());
        let label = catalog.node_label(&name("A")).unwrap();
        assert!(visible.always_has_nodes(label));
        let shows = ["x", "y"].map(|property| {
            let property = catalog.property(&name(property)).unwrap();
            visible.nodes_show(label, property)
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
            let seen = both.seen(&both.visible(&allowed), None);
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
    fn a_table_names_the_columns_that_one_may_write() {
        let (first, nodes) = done(&Catalog::default(), PERSON);
        let (both, edges) = done(&first, KNOWS);
        let to = |of, right| [Permit::new(of, Right::See), right];
        let one = |property| Extent::Property(name(property));
        let columns = |permits: &[Permit]| {
            let allowed: Allowed = permits.iter().cloned().collect();
            let (visible, writable) = (both.visible(&allowed), both.writable(&allowed, &[]));
            let seen = both.seen(&visible, Some(&writable));
            [nodes, edges].map(|rows| {
                let columns = seen.table(rows)?.columns().iter();
                let told = |column: &Column| (column.property(), column.need());
                Some(columns.map(told).collect::<Vec<_>>())
            })
        };
        let told = |property| {
            // Nothing says that a row is to have one.
            Some(vec![(
                both.property(&name(property)).unwrap(),
                Need::Optional,
            )])
        };
        let person = || Selected::Nodes(name("person"));
        let name_of = Permit::new(person(), Right::Create(one("name")));
        assert_eq!(columns(&to(person(), name_of)), [told("name"), None]);
        let knows = || Selected::Edges(name("knows"));
        let since = Permit::new(knows(), Right::Update(one("since")));
        assert_eq!(columns(&to(knows(), since)), [None, told("since")]);
        // What is of all nodes names none of them.
        let any = Permit::new(Selected::AllNodes, Right::Create(one("name")));
        let any = to(person(), any);
        assert_eq!(columns(&any), [Some(vec![]), None]);
        // It is a name that they know all the same.
        let allowed: Allowed = any.into_iter().collect();
        let writable = both.writable(&allowed, &[]);
        let seen = both.seen(&both.visible(&allowed), Some(&writable));
        let is_known = ["name", "age"].map(|text| seen.property(&name(text)).is_some());
        assert_eq!(is_known, [true, false]);
    }

    #[test]
    fn who_writes_what_they_never_read_is_told_nothing_that_is_said_of_it() {
        let (catalog, rows) = done(&Catalog::default(), PERSON);
        let age = catalog.property(&name("age")).unwrap();
        let catalog = catalog.remark(&Subject::Table(rows), Some("a table"));
        let column = Subject::Column(rows, age);
        let catalog = catalog.unwrap().remark(&column, Some("a column")).unwrap();
        let person = |right| Permit::new(Selected::Nodes(name("person")), right);
        let one = || Extent::Property(name("age"));
        let write = || person(Right::Update(one()));
        let told = |permits: &[Permit]| {
            let allowed: Allowed = permits.iter().cloned().collect();
            let writable = catalog.writable(&allowed, &[]);
            let seen = catalog.seen(&catalog.visible(&allowed), Some(&writable));
            assert!(seen.table(rows).unwrap().column(age).is_some());
            let texts = seen.comments().map(|(_, text)| text.to_owned());
            texts.collect::<Vec<_>>()
        };
        assert!(told(&[write()]).is_empty());
        let see = || person(Right::See);
        assert_eq!(told(&[write(), see()]), ["a table"]);
        let read = person(Right::Read(one()));
        assert_eq!(told(&[write(), see(), read]), ["a table", "a column"]);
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
            let seen = all.seen(&all.visible(&allowed), None);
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
            let shown = all.seen(&all.visible(&allowed), None);
            assert_eq!(shown.table(owns).unwrap().ends().len(), count, "{seen:?}");
            let is_whole = shown.table(owns) == all.table(owns);
            assert_eq!(is_whole, count == 1, "{seen:?}");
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
            let seen = all.seen(&all.visible(&allowed), None);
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

    #[test]
    fn an_index_of_words_shows_only_what_may_be_read() {
        let names = ["says", "owner", "rank"].map(|property| Named::Property(name(property)));
        let catalog = Catalog::default().learn(&names).unwrap();
        let catalog = catalog.learn([&Named::NodeLabel(name("note"))]).unwrap();
        let note = catalog.node_label(&name("note")).unwrap();
        let [says, owner, rank] =
            ["says", "owner", "rank"].map(|property| catalog.property(&name(property)).unwrap());
        let by = By::from(says).keeping([owner, rank]).unwrap();
        let indexed = catalog.index(&name("i"), (note, by), Finds::Words);
        let (made, id) = indexed.unwrap();
        let nodes = |right| Permit::new(Selected::Nodes(name("note")), right);
        let read = |property| nodes(Right::Read(Extent::Property(name(property))));
        let see = || nodes(Right::See);
        for (permits, beside) in [
            (
                vec![see(), nodes(Right::Read(Extent::All))],
                Some(vec![owner, rank]),
            ),
            (vec![see(), read("says"), read("rank")], Some(vec![rank])),
            (vec![see(), read("rank")], None),
            (vec![read("says")], None),
        ] {
            let allowed: Allowed = permits.into_iter().collect();
            let seen = made.seen(&made.visible(&allowed), None);
            let index = seen.indexes().get(id);
            let shown = index.map(|index| index.by().beside().to_vec());
            assert_eq!(shown, beside, "{allowed:?}");
        }
    }
}
