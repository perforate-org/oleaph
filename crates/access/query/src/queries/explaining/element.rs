//! The nodes and edges that an answer shows.

use std::collections::{BTreeMap, BTreeSet};

use oleaph_gql::{Answer, Value};

/// What an element is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Node,
    Edge,
}

/// What tells a node or an edge from all others.
///
/// Edges that are alike in all that they have share theirs: there is nothing
/// that one lets be seen of the one and not of the other.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    /// The id of a node.
    Node(u64),
    /// All that an edge has.
    Edge(Vec<u8>),
}

/// What there is of an element besides its properties.
#[derive(Debug, Clone, PartialEq)]
enum Part {
    /// A node, and its labels.
    Node(u64, Vec<String>),
    /// An edge: its label, and the ids of the nodes that it leads from and to.
    Edge(String, [u64; 2]),
}

/// A node or an edge as an answer shows it.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Element {
    part: Part,
    properties: Vec<(String, Value)>,
    key: Key,
}

impl Element {
    /// The one that `value` shows, if it does.
    pub(super) fn of(value: &Value) -> Option<Self> {
        let Value::Record(fields) = value else {
            return None;
        };
        let (part, properties, key) = match fields.as_slice() {
            [
                (id, Value::Uint64(node)),
                (labels, Value::List(carried)),
                (has, Value::Record(properties)),
            ] if [id, labels, has] == ["id", "labels", "properties"] => {
                let carried = carried.iter().map(name).collect::<Option<_>>()?;
                let part = Part::Node(*node, carried);
                (part, properties, Key::Node(*node))
            }
            [
                (label, Value::Text(carried)),
                (from, Value::Uint64(source)),
                (to, Value::Uint64(target)),
                (has, Value::Record(properties)),
            ] if [label, from, to, has] == ["label", "from", "to", "properties"] => {
                let part = Part::Edge(carried.clone(), [*source, *target]);
                (part, properties, Key::Edge(value.to_binary_bytes().ok()?))
            }
            _ => return None,
        };
        Some(Self {
            part,
            properties: properties.clone(),
            key,
        })
    }

    pub(super) const fn kind(&self) -> Kind {
        match self.part {
            Part::Node(..) => Kind::Node,
            Part::Edge(..) => Kind::Edge,
        }
    }

    /// The names of its properties.
    pub(super) fn properties(&self) -> impl Iterator<Item = &str> {
        self.properties.iter().map(|(name, _)| name.as_str())
    }

    /// What it has under `property`.
    pub(super) fn get(&self, property: &str) -> Option<&Value> {
        let mut properties = self.properties.iter();
        properties.find_map(|(name, value)| (name == property).then_some(value))
    }

    /// The labels that it carries.
    pub(super) fn labels(&self) -> &[String] {
        match &self.part {
            Part::Node(_, labels) => labels,
            Part::Edge(label, _) => std::slice::from_ref(label),
        }
    }
}

/// The name that `value` is, if it is a text.
fn name(value: &Value) -> Option<String> {
    let Value::Text(name) = value else {
        return None;
    };
    Some(name.clone())
}

/// Some elements, told from the others.
#[derive(Debug, Clone, Default)]
pub(super) struct Set(BTreeSet<Key>);

impl Set {
    pub(super) fn of(elements: &[Element]) -> Self {
        let keys = elements.iter().map(|element| element.key.clone());
        Self(keys.collect())
    }

    pub(super) fn has(&self, element: &Element) -> bool {
        self.0.contains(&element.key)
    }
}

/// The nodes and edges that are looked at.
#[derive(Debug, Default)]
pub(super) struct Sought {
    nodes: BTreeSet<u64>,
    ends: BTreeSet<[u64; 2]>,
}

impl Sought {
    /// All that it takes to explain `all`.
    pub(super) fn of(all: &[Placed]) -> Self {
        let mut sought = Self::default();
        for placed in all {
            match &placed.element.part {
                Part::Node(node, _) => {
                    let _new = sought.nodes.insert(*node);
                }
                Part::Edge(_, ends) => {
                    sought.nodes.extend(ends);
                    let _new = sought.ends.insert(*ends);
                }
            }
        }
        sought
    }

    /// Those of a `kind` as a query takes them: a list of the ids of nodes, or of
    /// records of the ids `a` and `b` that edges lead from and to. `None` where
    /// there are none.
    pub(super) fn given(&self, kind: Kind) -> Option<Value> {
        let given: Vec<_> = match kind {
            Kind::Node => self.nodes.iter().copied().map(Value::Uint64).collect(),
            Kind::Edge => {
                let ends = self.ends.iter().map(|[a, b]| {
                    let ends = [("a", *a), ("b", *b)];
                    let ends = ends.map(|(name, id)| (name.to_owned(), Value::Uint64(id)));
                    Value::Record(ends.to_vec())
                });
                ends.collect()
            }
        };
        (!given.is_empty()).then_some(Value::List(given))
    }
}

/// What someone sees of what is looked at.
#[derive(Debug)]
pub(super) struct Seen {
    nodes: BTreeMap<Key, Element>,
    edges: Set,
    /// The properties that they read of the edges between two nodes that go by a
    /// label.
    read: BTreeMap<([u64; 2], String), BTreeSet<String>>,
}

impl Seen {
    /// They see these `nodes`, and these edges, `whole` with all that they have and
    /// as they are `shown`.
    pub(super) fn new(nodes: Vec<Element>, whole: &[Element], shown: Vec<Element>) -> Self {
        let mut read: BTreeMap<_, BTreeSet<_>> = BTreeMap::new();
        for edge in shown {
            if let Part::Edge(label, ends) = edge.part {
                let names = edge.properties.into_iter().map(|(name, _)| name);
                read.entry((ends, label)).or_default().extend(names);
            }
        }
        let nodes = nodes.into_iter().map(|node| (node.key.clone(), node));
        Self {
            nodes: nodes.collect(),
            edges: Set::of(whole),
            read,
        }
    }

    pub(super) fn has(&self, element: &Element) -> bool {
        self.nodes.contains_key(&element.key) || self.edges.has(element)
    }

    /// Whether they read what `element`, which they see, has under `property`.
    pub(super) fn reads(&self, element: &Element, property: &str) -> bool {
        match &element.part {
            Part::Node(..) => {
                let seen = self.nodes.get(&element.key);
                seen.is_some_and(|seen| seen.get(property).is_some())
            }
            // Edges alike in their label and ends show the same properties.
            Part::Edge(label, ends) => {
                let read = self.read.get(&(*ends, label.clone()));
                read.is_some_and(|read| read.contains(property))
            }
        }
    }

    /// Those of the labels of `element` that they see.
    pub(super) fn labels<'e>(&'e self, element: &'e Element) -> &'e [String] {
        let seen = self.nodes.get(&element.key);
        seen.map_or_else(|| element.labels(), Element::labels)
    }

    /// The nodes that `element` leads from or to, if it is an edge, and that they do
    /// not see, each with which of these it is.
    pub(super) fn missing(&self, element: &Element) -> Vec<(&'static str, u64)> {
        let Part::Edge(_, ends) = element.part else {
            return Vec::new();
        };
        let ends = ["from", "to"].into_iter().zip(ends);
        let missing = ends.filter(|(_, node)| !self.nodes.contains_key(&Key::Node(*node)));
        missing.collect()
    }
}

/// An element, and where an answer shows it first.
#[derive(Debug)]
pub(super) struct Placed {
    row: u64,
    place: String,
    element: Element,
}

impl Placed {
    /// In which row, from one.
    pub(super) const fn row(&self) -> u64 {
        self.row
    }

    /// In which column, and where in its value.
    pub(super) fn place(&self) -> &str {
        &self.place
    }

    pub(super) const fn element(&self) -> &Element {
        &self.element
    }
}

/// Each element that `answer` shows, once.
pub(super) fn placed(answer: &Answer) -> Vec<Placed> {
    let mut all = Vec::new();
    for (row, values) in (1..).zip(answer.rows()) {
        for (column, value) in answer.columns().iter().zip(values) {
            walk(value, (row, column.name().to_owned()), &mut all);
        }
    }
    let mut met = BTreeSet::new();
    all.retain(|placed| met.insert(placed.element.key.clone()));
    all
}

/// Adds each element in `value`, which stands in that row and place, to `all`.
fn walk(value: &Value, (row, place): (u64, String), all: &mut Vec<Placed>) {
    if let Some(element) = Element::of(value) {
        all.push(Placed {
            row,
            place,
            element,
        });
    } else if let Value::List(entries) = value {
        for (nth, entry) in entries.iter().enumerate() {
            walk(entry, (row, format!("{place}[{nth}]")), all);
        }
    } else if let Value::Record(fields) = value {
        for (name, field) in fields {
            walk(field, (row, format!("{place}.{name}")), all);
        }
    }
}

#[cfg(test)]
mod tests {
    use oleaph_gql::Value;

    use super::{Element, Kind};

    fn record<const N: usize>(fields: [(&str, Value); N]) -> Value {
        Value::Record(fields.map(|(name, value)| (name.to_owned(), value)).into())
    }

    #[test]
    fn what_only_looks_like_an_element_is_none() {
        let kind = |value: &Value| Element::of(value).map(|element| element.kind());
        let text = |text: &str| Value::Text(text.to_owned());
        let labels = || Value::List(vec![text("Post")]);
        let nothing = || Value::Record(Vec::new());
        let node = |id: &str| {
            record([
                (id, Value::Uint64(1)),
                ("labels", labels()),
                ("properties", nothing()),
            ])
        };
        assert_eq!(kind(&node("id")), Some(Kind::Node));
        assert_eq!(kind(&node("likes")), None);
        let edge = |label: &str| {
            record([
                (label, text("KNOWS")),
                ("from", Value::Uint64(1)),
                ("to", Value::Uint64(2)),
                ("properties", nothing()),
            ])
        };
        assert_eq!(kind(&edge("label")), Some(Kind::Edge));
        assert_eq!(kind(&edge("name")), None);
    }
}
