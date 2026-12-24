//! What a program asks of a graph without a word of GQL, as the GQL it is.
//!
//! So a program's graph and a query's are one, whichever changes it: what a
//! label is, what a property keeps, which entries an index has.

use std::collections::BTreeMap;
use std::fmt::{self, Write as _};

use oleaph_gql::{Name, Value};
use oleaph_graph::GlobalVertexId;

/// A GQL query and its parameters.
///
/// The functions that make one say what it answers. Nodes go by their
/// `ELEMENT_ID`s. A name that the namespace does not have finds nothing, and
/// is given a number when it is written.
#[derive(Debug, Clone, PartialEq)]
pub struct Statement {
    text: String,
    parameters: BTreeMap<String, Value>,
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
        Statement {
            text,
            parameters: self.0,
        }
    }
}

const fn id(vertex: GlobalVertexId) -> Value {
    Value::Uint64(vertex.to_bits())
}

impl Statement {
    /// The GQL query `text`, whose parameters `$name` are the values of
    /// `parameters`.
    #[must_use]
    pub const fn new(text: String, parameters: BTreeMap<String, Value>) -> Self {
        Self { text, parameters }
    }

    /// Its text.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Its parameters, by their names.
    #[must_use]
    pub const fn parameters(&self) -> &BTreeMap<String, Value> {
        &self.parameters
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

    /// Removes `node` and its edges: `removed`, how many nodes that was.
    #[must_use]
    pub fn remove_node(node: GlobalVertexId) -> Self {
        let text = "MATCH (n) WHERE ELEMENT_ID(n) = $n \
                    DETACH DELETE n RETURN COUNT(*) AS removed";
        Parameters::default().with("n", node).of(text.to_owned())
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
        parameters.of(format!(
            "MATCH (a) WHERE ELEMENT_ID(a) = $a MATCH (b) WHERE ELEMENT_ID(b) = $b \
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
        let set = if items.is_empty() {
            String::new()
        } else {
            format!("SET {} ", items.join(", "))
        };
        parameters.of(format!(
            "MATCH (n) WHERE ELEMENT_ID(n) = $n {set}RETURN COUNT(*) AS changed"
        ))
    }

    /// Puts `label` on `node`: `changed`, 1 if the node is there and did not
    /// carry it.
    #[must_use]
    pub fn label(node: GlobalVertexId, label: &Name) -> Self {
        let label = Quoted(label);
        Parameters::default().with("n", node).of(format!(
            "MATCH (n) WHERE ELEMENT_ID(n) = $n AND n IS NOT LABELED {label} \
             SET n:{label} RETURN COUNT(*) AS changed"
        ))
    }

    /// Takes `label` off `node`: `changed`, 1 if the node carried it.
    #[must_use]
    pub fn unlabel(node: GlobalVertexId, label: &Name) -> Self {
        let label = Quoted(label);
        Parameters::default().with("n", node).of(format!(
            "MATCH (n) WHERE ELEMENT_ID(n) = $n AND n IS LABELED {label} \
             REMOVE n:{label} RETURN COUNT(*) AS changed"
        ))
    }

    /// What there is of `nodes`: `id` and the `node` with its labels and
    /// properties, for each time it is among them. There is no row for one
    /// that is not there.
    #[must_use]
    pub fn nodes(nodes: &[GlobalVertexId]) -> Self {
        let text = "FOR id IN $ids MATCH (n) WHERE ELEMENT_ID(n) = id RETURN id, n AS node";
        Parameters::ids(nodes).of(text.to_owned())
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

    /// Which of `pairs` an edge of `label` leads from the first to the second
    /// of: the ids of both, `a` and `b`, once.
    #[must_use]
    pub fn linked(pairs: &[[GlobalVertexId; 2]], label: &Name) -> Self {
        let pairs = pairs.iter().map(|pair| {
            let names = ["a", "b"].map(str::to_owned);
            Value::Record(names.into_iter().zip(pair.map(id)).collect())
        });
        let pairs = Value::List(pairs.collect());
        let label = Quoted(label);
        Parameters(BTreeMap::from([("pairs".to_owned(), pairs)])).of(format!(
            "FOR pair IN $pairs MATCH (a)-[:{label}]->(b) \
             WHERE ELEMENT_ID(a) = pair.a AND ELEMENT_ID(b) = pair.b \
             RETURN DISTINCT pair.a AS a, pair.b AS b"
        ))
    }

    /// Where `hops` lead from each of `nodes`, one after another: `id` and
    /// the id of a node `reached`, each pair once.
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
             RETURN DISTINCT id, ELEMENT_ID({last}) AS reached"
        ))
    }
}
