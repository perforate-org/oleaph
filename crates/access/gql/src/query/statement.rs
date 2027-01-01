//! What a program asks of a graph, also without a word of GQL: that is then
//! the GQL it is.
//!
//! So a program's graph and a query's are one, whichever changes it: what a
//! label is, what a property keeps, which entries an index has.

pub(crate) mod explained;
mod frame;

use std::collections::BTreeMap;
use std::fmt::{self, Write as _};
use std::slice::from_ref;

use leaph_gql::Value;
use oleaph_graph::GlobalVertexId;

pub use self::frame::Misread;
use crate::catalog::name::Name;
use crate::catalog::permit::sub_graph::SubGraph;
use crate::parsed::text::Text;
use crate::parsed::{Parsed, Unfit};
use crate::query::answer::Outcome;

/// A query and its parameters.
///
/// The functions that make one say what it answers. Nodes go by their
/// `ELEMENT_ID`s. A name that the space does not have finds nothing, and
/// is given a number when it is written.
#[derive(Debug, Clone, PartialEq)]
pub struct Statement {
    text: Text,
    parameters: BTreeMap<String, Value>,
    none: Nothing,
    /// The node that goes, which may have too many edges for that at once.
    goes: Option<Going>,
    /// The part of the graph that is all there is for it.
    within: Option<SubGraph>,
}

/// A node to change is not there, so nothing was changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("there is no such node")]
#[expect(clippy::exhaustive_structs, reason = "that is all it says")]
pub struct Missing;

/// What it says that a statement came to none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Nothing {
    /// That there was none.
    Told,
    /// That a node it needs is not there.
    Gone,
}

/// Which way a hop takes edges.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "an edge has two ends")]
pub enum Way {
    /// From where they leave to where they enter.
    Out,
    /// From where they enter to where they leave.
    In,
    /// Both ways, a loop once.
    Either,
}

/// A hop along edges.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(clippy::exhaustive_structs, reason = "it is what `-[:A|B]->` says")]
pub struct Hop {
    /// The labels of the edges it takes; any when there are none.
    pub labels: Vec<Name>,
    /// Which way it takes them.
    pub way: Way,
}

impl Hop {
    /// It as a pattern has it between two nodes, its edge called `edge`.
    fn taking(&self, edge: &str) -> String {
        let [before, after] = match self.way {
            Way::Out => ["-", "->"],
            Way::In => ["<-", "-"],
            Way::Either => ["-", "-"],
        };
        format!("{before}[{edge}{}]{after}", Labels('|', &self.labels))
    }
}

/// Some labels as a pattern has them, with this between them.
struct Labels<'n>(char, &'n [Name]);

impl fmt::Display for Labels<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut before = ':';
        for label in self.1 {
            write!(f, "{before}{}", Quoted(label))?;
            before = self.0;
        }
        Ok(())
    }
}

/// A name that is no word of GQL's, whatever it is.
struct Quoted<'n>(&'n Name);

impl fmt::Display for Quoted<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_char('`')?;
        for letter in self.0.as_str().chars() {
            if matches!(letter, '`' | '\\') {
                f.write_char('\\')?;
            }
            f.write_char(letter)?;
        }
        f.write_char('`')
    }
}

/// The parameters of a statement as it is made.
#[derive(Debug, Default)]
struct Parameters(BTreeMap<String, Value>);

impl Parameters {
    /// Those of `ids` as `$ids`.
    fn ids(ids: &[GlobalVertexId]) -> Self {
        let ids = Value::List(ids.iter().copied().map(id).collect());
        Self(BTreeMap::from([("ids".to_owned(), ids)]))
    }

    /// `$name` for `vertex` from now on.
    fn with(mut self, name: &str, vertex: GlobalVertexId) -> Self {
        let _none = self.0.insert(name.to_owned(), id(vertex));
        self
    }

    /// `value` as a pattern or a clause has it.
    fn put(&mut self, value: &Value) -> String {
        let name = format!("p{}", self.0.len());
        let text = format!("${name}");
        let _none = self.0.insert(name, value.clone());
        text
    }

    /// `properties` as a pattern has them.
    fn pattern(&mut self, properties: &BTreeMap<Name, Value>) -> String {
        if properties.is_empty() {
            return String::new();
        }
        let fields = properties.iter();
        let fields = fields.map(|(name, value)| format!("{}: {}", Quoted(name), self.put(value)));
        format!(" {{{}}}", fields.collect::<Vec<_>>().join(", "))
    }

    /// `text` with these.
    fn of(self, text: String) -> Statement {
        Statement::new(Text::gql(text), self.0)
    }

    /// The statement that has `clause` do each of `items` to the node `n`,
    /// whose id is `$n`: `changed`, 1 if the node is there.
    fn changing(self, clause: &str, items: &[String]) -> Statement {
        let change = if items.is_empty() {
            String::new()
        } else {
            format!("{clause} {} ", items.join(", "))
        };
        self.needing_nodes(format!(
            "MATCH (n) WHERE ELEMENT_ID(n) = $n {change}RETURN COUNT(*) AS changed"
        ))
    }

    /// `text` with these, which counts the nodes it changes, or the edges it
    /// adds to them.
    fn needing_nodes(self, text: String) -> Statement {
        Statement {
            none: Nothing::Gone,
            ..self.of(text)
        }
    }
}

const fn id(vertex: GlobalVertexId) -> Value {
    Value::Uint64(vertex.to_bits())
}

/// Where a node goes whose edges may have to go before it.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Going {
    /// Nowhere.
    Away(GlobalVertexId),
    /// The second of these into the first.
    Into([GlobalVertexId; 2]),
}

impl Statement {
    /// The query `text`, whose parameters `$name` are the values of
    /// `parameters`.
    #[must_use]
    pub const fn new(text: Text, parameters: BTreeMap<String, Value>) -> Self {
        Self {
            text,
            parameters,
            none: Nothing::Told,
            goes: None,
            within: None,
        }
    }

    /// The same, asked of the part of the graph that is in `sub_graph`, and
    /// in whichever this was asked of before.
    #[must_use]
    pub fn within(self, sub_graph: SubGraph) -> Self {
        let both = match &self.within {
            None => sub_graph,
            Some(within) => within.among(&sub_graph),
        };
        Self {
            within: Some(both),
            ..self
        }
    }

    /// What `ask` answers to its text and its parameters, in the part of the
    /// graph that it is asked of; `None` for all of it.
    ///
    /// # Errors
    ///
    /// Those of `ask`, and [`Missing`] when nothing was changed as a node is
    /// not there: the one to change, or either end of the edge to add.
    pub async fn answered<'s, F, T, E>(
        &'s self,
        ask: impl FnOnce(Option<&'s SubGraph>, Text, &'s BTreeMap<String, Value>) -> F + Send,
    ) -> Result<T, E>
    where
        F: Future<Output = Result<T, E>> + Send,
        T: Outcome,
        E: From<Missing>,
    {
        let answer = ask(self.within.as_ref(), self.text.clone(), &self.parameters);
        let answer = answer.await?;
        if self.none == Nothing::Gone && answer.is_nothing() {
            Err(Missing.into())
        } else {
            Ok(answer)
        }
    }

    /// The statement that a program in another language asks for as `frame`.
    ///
    /// # Errors
    ///
    /// [`Misread`] when it asks for none.
    pub fn decode(frame: &[u8]) -> Result<Self, Misread> {
        frame::decode(frame)
    }

    /// Whether it changes nothing: no node, no edge and no name. One that does
    /// not read is not said to.
    #[must_use]
    pub fn only_reads(&self) -> bool {
        self.changes().is_ok_and(|changes| !changes)
    }

    /// Whether it changes a node, an edge or a name.
    ///
    /// # Errors
    ///
    /// [`Unfit`] when it does not read.
    pub fn changes(&self) -> Result<bool, Unfit> {
        Parsed::of(&self.text).map(|parsed| parsed.is_edit())
    }

    /// Its text and its parameters, as one query of a transaction of several,
    /// which is asked of all of the graph.
    #[must_use]
    pub fn query(&self) -> (Text, &BTreeMap<String, Value>) {
        (self.text.clone(), &self.parameters)
    }

    /// Adds a node with `labels` and `properties` on the shard of the most of
    /// `near`, those of them that are there: `id`, once.
    #[must_use]
    pub fn add_node(
        labels: &[Name],
        properties: &BTreeMap<Name, Value>,
        near: &[GlobalVertexId],
    ) -> Self {
        let (mut parameters, beside) = if near.is_empty() {
            (Parameters::default(), "")
        } else {
            let beside = "FOR id IN $ids OPTIONAL MATCH (m) WHERE ELEMENT_ID(m) = id \
                          RETURN COLLECT_LIST(m) AS near NEXT ";
            (Parameters::ids(near), beside)
        };
        let properties = parameters.pattern(properties);
        let labels = Labels('&', labels);
        parameters.of(format!(
            "{beside}INSERT (n{labels}{properties}) RETURN ELEMENT_ID(n) AS id"
        ))
    }

    /// Removes `node` and its edges: `removed`, how many nodes that was. One
    /// that has too many edges is refused, and goes after [`Self::thinning`].
    #[must_use]
    pub fn remove_node(node: GlobalVertexId) -> Self {
        let text = "MATCH (n) WHERE ELEMENT_ID(n) = $n \
                    DETACH DELETE n RETURN COUNT(*) AS removed";
        Self {
            goes: Some(Going::Away(node)),
            ..Parameters::default().with("n", node).of(text.to_owned())
        }
    }

    /// What to ask before this one again, when it was refused as a node that
    /// it removes, or makes one with another, has too many edges, and as often
    /// as it is: it removes or moves some of them, as many as fit a
    /// transaction, or all that there are: `removed`, how many that was.
    /// `None` for a statement that does neither, or is a query of the
    /// program's own, whose changes are made all at once or not at all.
    ///
    /// It is asked of all of the graph: a node that goes takes along edges that
    /// are not in the part that this is asked of.
    #[must_use]
    pub fn thinning(&self) -> Option<Self> {
        self.goes.map(|going| match going {
            Going::Away(node) => Self::thin(node),
            Going::Into(nodes) => Self::carry(nodes),
        })
    }

    fn thin(node: GlobalVertexId) -> Self {
        let text = "MATCH (n)-[e]-() WHERE ELEMENT_ID(n) = $n \
                    RETURN DISTINCT e LIMIT 8192 NEXT \
                    DELETE e RETURN COUNT(*) AS removed";
        Parameters::default().with("n", node).of(text.to_owned())
    }

    /// Makes one node of two: `keep` has the edges and the labels of `other`
    /// from then on too, and those of its properties that it lacks, and
    /// `other` is gone. An edge between the two goes with it: `merged`, 1 if
    /// both were there. One that has too many edges is refused, and goes after
    /// [`Self::thinning`].
    #[must_use]
    pub fn merge_nodes([keep, other]: [GlobalVertexId; 2]) -> Self {
        let text = "MATCH (a) WHERE ELEMENT_ID(a) = $a MATCH (b) WHERE ELEMENT_ID(b) = $b \
                    CALL merge_nodes(a, b) RETURN COUNT(*) AS merged";
        let parameters = Parameters::default().with("a", keep).with("b", other);
        Self {
            goes: Some(Going::Into([keep, other])),
            ..parameters.of(text.to_owned())
        }
    }

    fn carry([keep, other]: [GlobalVertexId; 2]) -> Self {
        let text = "MATCH (a) WHERE ELEMENT_ID(a) = $a MATCH (b)-[e]-() WHERE ELEMENT_ID(b) = $b \
                    RETURN DISTINCT a, b, e LIMIT 8192 NEXT \
                    CALL merge_nodes(a, b, e) RETURN COUNT(*) AS removed";
        let parameters = Parameters::default().with("a", keep).with("b", other);
        parameters.of(text.to_owned())
    }

    /// Adds an edge of `label` with `properties`, also where there is one
    /// already: `added`, how many edges that was. It is none when one of the
    /// nodes is not there.
    #[must_use]
    pub fn add_edge(
        [from, to]: [GlobalVertexId; 2],
        label: &Name,
        properties: &BTreeMap<Name, Value>,
    ) -> Self {
        let mut parameters = Parameters::default().with("a", from).with("b", to);
        let properties = parameters.pattern(properties);
        let label = Quoted(label);
        parameters.needing_nodes(format!(
            "MATCH (a) WHERE ELEMENT_ID(a) = $a MATCH (b) WHERE ELEMENT_ID(b) = $b \
             INSERT (a)-[:{label}{properties}]->(b) RETURN COUNT(*) AS added"
        ))
    }

    /// Adds an edge as [`Self::add_edge`] does, unless that closes a cycle of
    /// edges of `label`: then it fails, as [`Cause::Undeclared`].
    ///
    /// [`Cause::Undeclared`]: crate::Cause::Undeclared
    #[must_use]
    pub fn add_edge_acyclic(
        [from, to]: [GlobalVertexId; 2],
        label: &Name,
        properties: &BTreeMap<Name, Value>,
    ) -> Self {
        let mut parameters = Parameters::default().with("a", from).with("b", to);
        let properties = parameters.pattern(properties);
        let label = Quoted(label);
        parameters.needing_nodes(format!(
            "MATCH (a) WHERE ELEMENT_ID(a) = $a MATCH (b) WHERE ELEMENT_ID(b) = $b \
             OPTIONAL MATCH p = ANY SHORTEST (b)-[:{label}]->*(a) CALL refuse_cycle(p) \
             INSERT (a)-[:{label}{properties}]->(b) RETURN COUNT(*) AS added"
        ))
    }

    /// Removes every edge of `label` from one node to the other: `removed`,
    /// how many that was.
    #[must_use]
    pub fn remove_edges([from, to]: [GlobalVertexId; 2], label: &Name) -> Self {
        let parameters = Parameters::default().with("a", from).with("b", to);
        let label = Quoted(label);
        parameters.of(format!(
            "MATCH (a)-[e:{label}]->(b) WHERE ELEMENT_ID(a) = $a AND ELEMENT_ID(b) = $b \
             DELETE e RETURN COUNT(*) AS removed"
        ))
    }

    /// Gives `node` each of `properties`, and takes away those that are NULL;
    /// others stay: `changed`, 1 if the node is there.
    #[must_use]
    pub fn set(node: GlobalVertexId, properties: &BTreeMap<Name, Value>) -> Self {
        let mut parameters = Parameters::default().with("n", node);
        let items = properties.iter();
        let items = items.map(|(name, value)| {
            let value = parameters.put(value);
            format!("n.{} = {value}", Quoted(name))
        });
        let items: Vec<_> = items.collect();
        parameters.changing("SET", &items)
    }

    /// Puts each of `labels` on `node`: `changed`, 1 if the node is there.
    #[must_use]
    pub fn add_labels(node: GlobalVertexId, labels: &[Name]) -> Self {
        Self::label("SET", node, labels)
    }

    /// Takes each of `labels` off `node`: `changed`, 1 if the node is there.
    #[must_use]
    pub fn remove_labels(node: GlobalVertexId, labels: &[Name]) -> Self {
        Self::label("REMOVE", node, labels)
    }

    /// Has `clause` do what it does with labels to each of `labels` at `node`.
    fn label(clause: &str, node: GlobalVertexId, labels: &[Name]) -> Self {
        let items = labels.iter().map(|label| format!("n:{}", Quoted(label)));
        let items: Vec<_> = items.collect();
        Parameters::default()
            .with("n", node)
            .changing(clause, &items)
    }

    /// What there is of `nodes`: `id` and the `node` with its labels and
    /// properties, for each time it is among them. There is no row for one
    /// that is not there.
    #[must_use]
    pub fn nodes(nodes: &[GlobalVertexId]) -> Self {
        let text = "FOR id IN $ids MATCH (n) WHERE ELEMENT_ID(n) = id RETURN id, n AS node";
        Parameters::ids(nodes).of(text.to_owned())
    }

    /// How many nodes carry `label`, or how many there are: `total`.
    #[must_use]
    pub fn count_nodes(label: Option<&Name>) -> Self {
        let label = Labels('|', label.map_or(&[], from_ref));
        Parameters::default().of(format!("MATCH (n{label}) RETURN COUNT(*) AS total"))
    }

    /// How many edges go by `label`, or how many there are: `total`.
    #[must_use]
    pub fn count_edges(label: Option<&Name>) -> Self {
        let label = Labels('|', label.map_or(&[], from_ref));
        Parameters::default().of(format!("MATCH ()-[e{label}]->() RETURN COUNT(*) AS total"))
    }

    /// Where `hop` leads from each of `nodes`: `id`, and the id of the
    /// `neighbor`, for every edge.
    #[must_use]
    pub fn neighbors(nodes: &[GlobalVertexId], hop: &Hop) -> Self {
        Self::hop(nodes, hop, "ELEMENT_ID(m) AS neighbor")
    }

    /// The edges that `hop` takes from each of `nodes`: `id`, the id of the
    /// `neighbor`, and the `edge` with its label and properties.
    #[must_use]
    pub fn edges(nodes: &[GlobalVertexId], hop: &Hop) -> Self {
        Self::hop(nodes, hop, "ELEMENT_ID(m) AS neighbor, e AS edge")
    }

    /// How many edges `hop` takes from each of `nodes`, which are given once:
    /// `id` and `degree`. There is no row for one without any.
    #[must_use]
    pub fn degrees(nodes: &[GlobalVertexId], hop: &Hop) -> Self {
        Self::hop(nodes, hop, "COUNT(*) AS degree")
    }

    /// `what` of each edge `e` that `hop` takes from one of `nodes` to a
    /// node `m`.
    fn hop(nodes: &[GlobalVertexId], hop: &Hop, what: &str) -> Self {
        let taken = hop.taking("e");
        Parameters::ids(nodes).of(format!(
            "FOR id IN $ids MATCH (n){taken}(m) WHERE ELEMENT_ID(n) = id RETURN id, {what}"
        ))
    }

    /// Whether an edge of `label` leads from the first node to the second: one
    /// row, `linked`, if so.
    #[must_use]
    pub fn linked([from, to]: [GlobalVertexId; 2], label: &Name) -> Self {
        let parameters = Parameters::default().with("a", from).with("b", to);
        let label = Quoted(label);
        parameters.of(format!(
            "MATCH (a)-[:{label}]->(b) WHERE ELEMENT_ID(a) = $a AND ELEMENT_ID(b) = $b \
             RETURN TRUE AS linked LIMIT 1"
        ))
    }

    /// One of the shortest ways from the first node to the second by edges that
    /// `hop` takes: one row, the `path`, if there is a way.
    #[must_use]
    pub fn shortest([from, to]: [GlobalVertexId; 2], hop: &Hop) -> Self {
        let parameters = Parameters::default().with("a", from).with("b", to);
        let taken = hop.taking("");
        parameters.of(format!(
            "MATCH (a) WHERE ELEMENT_ID(a) = $a MATCH (b) WHERE ELEMENT_ID(b) = $b \
             MATCH p = ANY SHORTEST (a){taken}*(b) RETURN p AS `path`"
        ))
    }

    /// Where `hops` lead from `nodes`, one after another: the id of each node
    /// `reached`, once.
    #[must_use]
    pub fn follow(nodes: &[GlobalVertexId], hops: &[Hop]) -> Self {
        let hops: Vec<_> = hops.iter().map(|hop| hop.taking("")).collect();
        let (pattern, last) = if hops.is_empty() {
            ("(n)".to_owned(), "n")
        } else {
            (format!("(n){}(m)", hops.join("()")), "m")
        };
        Parameters::ids(nodes).of(format!(
            "FOR id IN $ids MATCH {pattern} WHERE ELEMENT_ID(n) = id \
             RETURN DISTINCT ELEMENT_ID({last}) AS reached"
        ))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::slice::from_ref;

    use futures_util::FutureExt as _;
    use leaph_gql::Value;
    use oleaph_graph::GlobalVertexId;

    use super::{Missing, Statement};
    use crate::catalog::name::Name;
    use crate::parsed::text::Text;
    use crate::plan::column::ResultColumn;
    use crate::query::answer::Answer;

    #[test]
    fn a_statement_says_whether_it_only_reads() {
        let node = GlobalVertexId::from_bits(1).unwrap();
        assert!(Statement::nodes(&[node]).only_reads(), "a read");
        let change = Statement::remove_node(node);
        assert!(!change.only_reads(), "a change");
        assert!(matches!(change.changes(), Ok(true)), "a change");
        let broken = Statement::new(Text::gql("MATCH"), BTreeMap::new());
        assert!(!broken.only_reads() && broken.changes().is_err(), "neither");
    }

    #[test]
    fn a_statement_says_whether_it_missed_a_node() {
        let vertex = GlobalVertexId::from_bits(1).unwrap();
        let (person, none) = ("Person".parse::<Name>().unwrap(), BTreeMap::new());
        let answer = |count| {
            let columns = vec![ResultColumn::new("n".to_owned())];
            Answer::new(columns, vec![vec![Value::Int64(count)]])
        };
        for (statement, misses) in [
            (Statement::set(vertex, &none), true),
            (Statement::add_labels(vertex, from_ref(&person)), true),
            (Statement::remove_labels(vertex, from_ref(&person)), true),
            (Statement::add_edge([vertex, vertex], &person, &none), true),
            (
                Statement::add_edge_acyclic([vertex, vertex], &person, &none),
                true,
            ),
            (Statement::remove_edges([vertex, vertex], &person), false),
            (Statement::remove_node(vertex), false),
            (Statement::remove_node(vertex).thinning().unwrap(), false),
            (Statement::merge_nodes([vertex, vertex]), false),
            (
                Statement::merge_nodes([vertex, vertex]).thinning().unwrap(),
                false,
            ),
        ] {
            let answered = |given: Answer| {
                let answered = statement.answered(async |_, _, _| Ok::<_, Missing>(given));
                answered.now_or_never().unwrap()
            };
            let missed = if misses { Err(Missing) } else { Ok(answer(0)) };
            assert_eq!(answered(answer(0)), missed, "{statement:?}");
            assert_eq!(answered(answer(1)), Ok(answer(1)), "{statement:?}");
            let nothing = Answer::default();
            assert_eq!(answered(nothing.clone()), Ok(nothing), "{statement:?}");
        }
    }
}
