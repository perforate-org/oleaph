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

use std::collections::{BTreeMap, BTreeSet};
use std::io;

use lara_graph::{EdgeLabel, NodeLabel};
use oleaph_codec::{DecodeError, Reader, put_count};
use oleaph_data::PropertyId;
use oleaph_graph::GlobalVertexId;

use super::rule::{Names, Rule, RuleId, Rules};
use super::{Allowed, Extent, Permit, Right, Selected};
use crate::catalog::layout::Layouts;
use crate::catalog::numbers::{Numbers, as_named};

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

/// Of which of those that carry a label something is so.
#[derive(Debug, Clone, PartialEq, Eq)]
enum When {
    /// Of all.
    Always,
    /// Of those for which one of these rules holds.
    If(BTreeSet<RuleId>),
}

impl When {
    fn holds(&self, held: &BTreeSet<RuleId>) -> bool {
        match self {
            Self::Always => true,
            Self::If(rules) => !rules.is_disjoint(held),
        }
    }

    /// The rules it goes by.
    fn rules(&self) -> impl Iterator<Item = RuleId> {
        let rules = match self {
            Self::Always => None,
            Self::If(rules) => Some(rules),
        };
        rules.into_iter().flatten().copied()
    }

    /// Appends `0 | 1 count u32 u32(rule)*`.
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Always => out.push(0),
            Self::If(rules) => {
                out.push(1);
                put_count(out, rules.len())?;
                for rule in rules {
                    rule.encode(out);
                }
            }
        }
        Ok(())
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            0 => Ok(Self::Always),
            1 => {
                let rules = (0..reader.read::<u32>()?).map(|_| RuleId::decode(reader));
                rules.collect::<Result<_, _>>().map(Self::If)
            }
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// What is seen of those that carry a label.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Shown {
    /// Which of them are.
    see: When,
    /// What may be read of these.
    read: Readable,
    /// And what besides, of those for which a rule holds.
    more: BTreeMap<RuleId, Readable>,
}

impl Shown {
    /// What `see` is of, with nothing to read.
    const fn new(see: When) -> Self {
        Self {
            see,
            read: Readable::These(BTreeSet::new()),
            more: BTreeMap::new(),
        }
    }

    /// Whether one of them of which the rules `held` hold is seen.
    fn is_seen(&self, held: &BTreeSet<RuleId>) -> bool {
        self.see.holds(held)
    }

    /// The rules of which one has to hold for that; `None` when all are seen.
    const fn seen_by(&self) -> Option<&BTreeSet<RuleId>> {
        match &self.see {
            When::Always => None,
            When::If(rules) => Some(rules),
        }
    }

    /// Adds that `read` may be read of those of which `when` says so.
    fn add(&mut self, read: &Readable, when: When) {
        let more = |held: &mut Readable| *held = std::mem::take(held).or(read);
        match when {
            When::Always => more(&mut self.read),
            When::If(rules) => {
                for rule in rules {
                    more(self.more.entry(rule).or_default());
                }
            }
        }
    }

    /// Whether one of them that is seen shows what is under `property`, where
    /// the rules `held` hold.
    fn reads(&self, held: &BTreeSet<RuleId>, property: PropertyId) -> bool {
        let mut more = self.more.iter();
        self.read.has(property)
            || more.any(|(rule, read)| held.contains(rule) && read.has(property))
    }

    /// Whether all of them that are seen do.
    fn always_reads(&self, property: PropertyId) -> bool {
        let by = |rule: &RuleId| {
            let more = self.more.get(rule);
            more.is_some_and(|read| read.has(property))
        };
        self.read.has(property)
            || match &self.see {
                When::Always => false,
                When::If(rules) => rules.iter().all(by),
            }
    }

    /// Whether some of them may.
    fn may_read(&self, property: PropertyId) -> bool {
        let mut all = std::iter::once(&self.read).chain(self.more.values());
        all.any(|read| read.has(property))
    }

    /// The rules it goes by.
    fn rules(&self) -> impl Iterator<Item = RuleId> {
        self.see.rules().chain(self.more.keys().copied())
    }

    /// Appends `when | readable | count u32 (u32(rule) readable)*`.
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        self.see.encode(out)?;
        self.read.encode(out)?;
        put_count(out, self.more.len())?;
        for (rule, read) in &self.more {
            rule.encode(out);
            read.encode(out)?;
        }
        Ok(())
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let see = When::decode(reader)?;
        let read = Readable::decode(reader.read()?, reader)?;
        let more = (0..reader.read::<u32>()?).map(|_| {
            let rule = RuleId::decode(reader)?;
            Ok((rule, Readable::decode(reader.read()?, reader)?))
        });
        Ok(Self {
            see,
            read,
            more: more.collect::<Result<_, DecodeError>>()?,
        })
    }
}

/// What is seen of the vertices, or of the edges, by their labels.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ByLabel<L> {
    /// What may be read of each, whatever its labels, if all are seen.
    all: Option<Readable>,
    /// What is seen for each label for which something is.
    labels: BTreeMap<L, Shown>,
}

/// What permits are being made of: the names that they go by, and the rules so
/// far.
struct Making<'n> {
    names: Names<'n>,
    rules: Rules,
}

impl Making<'_> {
    /// What `permit` is of, by the rule of its condition: `None` when it is of
    /// nothing.
    fn when(&mut self, permit: &Permit) -> Option<When> {
        let Some(condition) = permit.condition() else {
            return Some(When::Always);
        };
        let rule = self.rules.place(Rule::of(condition, self.names)?)?;
        Some(When::If(BTreeSet::from([rule])))
    }

    fn read(&self, extent: &Extent) -> Readable {
        let [_, _, properties] = self.names;
        match extent {
            Extent::All => Readable::All,
            Extent::Property(name) => {
                let property = properties.number(name).map(PropertyId::new);
                Readable::These(property.into_iter().collect())
            }
        }
    }
}

impl<L: Ord + Copy> ByLabel<L> {
    /// What `allowed` lets see of what `all` selects, and of what `one`
    /// selects by a label.
    fn new(
        allowed: &Allowed,
        making: &mut Making<'_>,
        all: &Selected,
        one: impl Fn(&Selected) -> Option<L>,
    ) -> Self {
        let of_all = |permit: &&Permit| permit.of() == all;
        let is_all = allowed
            .iter()
            .filter(of_all)
            .any(|permit| *permit.right() == Right::See);
        let whole = allowed.iter().filter(of_all);
        let whole = whole.fold(Readable::default(), |whole, permit| match permit.right() {
            Right::Read(extent) => whole.or(&making.read(extent)),
            Right::See => whole,
        });
        let of_one = || {
            let permits = allowed.iter();
            permits.filter_map(|permit| Some((one(permit.of())?, permit)))
        };

        let mut labels = BTreeMap::<L, Shown>::new();
        for (label, permit) in of_one() {
            let when = match permit.right() {
                Right::Read(_) if is_all => When::Always,
                Right::See if is_all => continue,
                Right::See => match making.when(permit) {
                    Some(when) => when,
                    None => continue,
                },
                Right::Read(_) => continue,
            };
            let shown = labels.entry(label);
            let shown = shown.or_insert_with(|| Shown::new(When::If(BTreeSet::new())));
            match (&mut shown.see, when) {
                (When::If(rules), When::If(others)) => rules.extend(others),
                (see, When::Always) => *see = When::Always,
                (When::Always, When::If(_)) => {}
            }
        }
        // What may be read of something is of no use to whoever may not see
        // that it is there.
        for (label, permit) in of_one() {
            if let Right::Read(extent) = permit.right()
                && let Some(shown) = labels.get_mut(&label)
                && let Some(when) = making.when(permit)
            {
                shown.add(&making.read(extent), when);
            }
        }
        for shown in labels.values_mut() {
            shown.read = std::mem::take(&mut shown.read).or(&whole);
        }
        Self {
            all: is_all.then_some(whole),
            labels,
        }
    }

    /// Whether something that carries `label` may be seen for that.
    fn may_see(&self, label: L) -> bool {
        self.all.is_some() || self.labels.contains_key(&label)
    }

    /// Whether what carries `label` is seen for that where the rules `held`
    /// hold.
    fn sees(&self, label: L, held: &BTreeSet<RuleId>) -> bool {
        let shown = self.labels.get(&label);
        self.all.is_some() || shown.is_some_and(|shown| shown.is_seen(held))
    }

    /// Whether `property` may be read of what is seen for `labels`, where the
    /// rules `held` hold.
    fn reads(&self, labels: &[L], held: &BTreeSet<RuleId>, property: PropertyId) -> bool {
        let mut by_label = labels.iter().filter_map(|label| self.labels.get(label));
        self.all_read(property) || by_label.any(|shown| shown.reads(held, property))
    }

    fn all_read(&self, property: PropertyId) -> bool {
        self.all.iter().any(|all| all.has(property))
    }

    /// Whether `property` may be read of all that is seen for `label`.
    fn always_reads(&self, label: L, property: PropertyId) -> bool {
        let shown = self.labels.get(&label);
        self.all_read(property) || shown.is_some_and(|shown| shown.always_reads(property))
    }

    /// Whether it may be of some of it.
    fn may_read(&self, label: L, property: PropertyId) -> bool {
        let shown = self.labels.get(&label);
        self.all_read(property) || shown.is_some_and(|shown| shown.may_read(property))
    }

    fn reads_somewhere(&self, property: PropertyId) -> bool {
        let mut labels = self.labels.values();
        self.all_read(property) || labels.any(|shown| shown.may_read(property))
    }

    /// Appends it, each label by its `number`.
    fn encode(&self, out: &mut Vec<u8>, number: impl Fn(L) -> u16) -> io::Result<()> {
        match &self.all {
            None => out.push(NONE),
            Some(all) => all.encode(out)?,
        }
        put_count(out, self.labels.len())?;
        for (label, shown) in &self.labels {
            out.extend_from_slice(&number(*label).to_le_bytes());
            shown.encode(out)?;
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
        let labels =
            (0..reader.read::<u32>()?).map(|_| Ok((label(reader.read()?), Shown::decode(reader)?)));
        Ok(Self {
            all,
            labels: labels.collect::<Result<_, DecodeError>>()?,
        })
    }
}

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

impl Visible {
    /// What `allowed` lets see of a graph whose vertex labels, edge labels and
    /// properties are called by `names`, and which keeps these as `layouts`
    /// says. A name that they lack is of nothing yet.
    pub(in crate::catalog) fn new(
        allowed: &Allowed,
        names: [&Numbers; 3],
        layouts: impl FnOnce() -> Layouts,
    ) -> Self {
        let [of_nodes, of_edges, _] = names;
        let node = |of: &Selected| match of {
            Selected::Nodes(name) => of_nodes.number(name).map(NodeLabel::new),
            Selected::AllNodes | Selected::AllEdges | Selected::Edges(_) => None,
        };
        let edge = |of: &Selected| match of {
            Selected::Edges(name) => of_edges.number(name).map(EdgeLabel::new),
            Selected::AllNodes | Selected::AllEdges | Selected::Nodes(_) => None,
        };
        let rules = Rules::default();
        let mut making = Making { names, rules };
        let nodes = ByLabel::new(allowed, &mut making, &Selected::AllNodes, node);
        let edges = ByLabel::new(allowed, &mut making, &Selected::AllEdges, edge);
        Self {
            nodes,
            edges,
            rules: making.rules.with(layouts),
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

    /// Where the graph has the properties that the rules read, by the catalog
    /// that they are of.
    pub(crate) fn laid(&self) -> Layouts {
        self.rules.laid()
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
        self.nodes.all.is_some()
    }

    /// The labels for which a vertex may be seen, where not all are.
    pub(crate) fn node_labels(&self) -> impl Iterator<Item = NodeLabel> {
        self.nodes.labels.keys().copied()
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
        let shown = self.nodes.labels.get(&label);
        let rules = shown.and_then(Shown::seen_by);
        rules.into_iter().flatten().copied()
    }

    /// The rules that say what is seen of a vertex that carries `labels`.
    pub(crate) fn rules_of(&self, labels: &[NodeLabel]) -> BTreeSet<RuleId> {
        let shown = labels
            .iter()
            .filter_map(|label| self.nodes.labels.get(label));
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

    /// Whether some of the edges that the graph keeps by `label` may be seen
    /// where their ends are.
    pub(crate) fn has_edges(&self, label: EdgeLabel) -> bool {
        self.edges.may_see(as_named(label))
    }

    /// The rules of which one has to hold of an edge that the graph keeps by
    /// `label` for it to be seen; `None` where all of them are, or none.
    pub(crate) fn edge_rules(&self, label: EdgeLabel) -> Option<&BTreeSet<RuleId>> {
        let shown = self.edges.labels.get(&as_named(label))?;
        shown.seen_by().filter(|_| self.edges.all.is_none())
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
    use oleaph_data::PropertyId;
    use proptest::collection::{btree_map, btree_set, vec};
    use proptest::prelude::*;

    use super::{ByLabel, Readable, RuleId, Rules, Shown, Visible, When};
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

    fn rules() -> impl Strategy<Value = RuleId> {
        (0_u32..4).prop_map(RuleId::new)
    }

    fn shown() -> impl Strategy<Value = Shown> {
        let see = prop_oneof![
            Just(When::Always),
            btree_set(rules(), 0..3).prop_map(When::If),
        ];
        let more = btree_map(rules(), readables(), 0..3);
        (see, readables(), more).prop_map(|(see, read, more)| Shown { see, read, more })
    }

    fn by_label<L: Ord + std::fmt::Debug>(
        label: impl Fn(u16) -> L + 'static,
    ) -> impl Strategy<Value = ByLabel<L>> {
        let labels = btree_map(any::<u16>().prop_map(label), shown(), 0..4);
        let all = prop::option::of(readables());
        (all, labels).prop_map(|(all, labels)| ByLabel { all, labels })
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
