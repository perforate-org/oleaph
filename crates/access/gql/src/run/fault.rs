//! Why a value could not be computed.

use std::fmt;

use leaph_gql::Value;
use leaph_gql::value::ValueBinaryError;
use leaph_gql_eval::aggregate::AggregateError;
use leaph_gql_eval::attempt::Failed;
use leaph_gql_eval::scalar::ExprEvaluationError;
use leaph_gql_eval::sort_order::Incomparable;
use leaph_gql_eval::window::WindowError;

use crate::catalog::index::entry::Doubled;
use crate::catalog::index::part::Unordered;
use crate::catalog::permit::writable::Act;
use crate::catalog::system::Untold;
use crate::catalog::table::rules::Breach;
use crate::catalog::table::sequence::Sequence;
use crate::catalog::table::view::reactions::Misfired;
use crate::run::graph::Untellable;
use oleaph_shares::Full;

/// Why a value is none of the domain called `domain`, for its rule called `rule`, or as it
/// is nothing.
fn outside(domain: &str, rule: Option<&str>) -> String {
    rule.map_or_else(
        || format!("domain {domain} does not allow null values"),
        |rule| format!("value for domain {domain} violates check constraint \"{rule}\""),
    )
}

/// What says how many of the rows there are to come.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "each is told by a code of its own")]
pub enum Bounding {
    /// At most so many.
    Limit,
    /// Those after so many.
    Offset,
}

impl fmt::Display for Bounding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Limit => "LIMIT",
            Self::Offset => "OFFSET",
        })
    }
}

impl Bounding {
    /// The number of rows that `value` is.
    ///
    /// # Errors
    ///
    /// When it is none.
    pub(crate) fn rows(self, value: &Value) -> Result<usize, Fault> {
        let number = value.as_i128().ok_or(Fault::NotACount)?;
        if number.is_negative() {
            return Err(Fault::Negative(self));
        }
        usize::try_from(number).map_err(|_| Fault::NotACount)
    }
}

/// Why something could not be computed.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum Fault {
    /// An operator or a function of values.
    #[error("{0}")]
    Value(ExprEvaluationError),
    /// An aggregate.
    #[error("{0}")]
    Aggregate(AggregateError),
    /// What was to be made of the rows around one.
    #[error("{0}")]
    Window(WindowError),
    /// Values that an order was asked of and have none.
    #[error("{0}")]
    Incomparable(Incomparable),
    /// What a vertex keeps under a property is no value.
    #[error("a property does not decode: {0}")]
    Malformed(ValueBinaryError),
    /// A property of something that has none.
    #[error("only a node or a record has properties")]
    NoProperties,
    /// A property for an edge that has a label a program numbered, whose
    /// edges carry what the program says.
    #[error("an edge whose label a program numbered keeps no properties")]
    EdgeProperties,
    /// A trigger whose function is none any more for the table that it is of.
    #[error("{}", .0.why())]
    Misfired(Misfired),
    /// A map that has a name that no property goes by, nor any that the query says or is given.
    #[error("no property goes by the name {0} that a map has: say it in the query")]
    Unheard(String),
    /// Labels of something that has none.
    #[error("only a node or an edge has labels")]
    NoLabels,
    /// A parameter that the query was given nothing for.
    #[error("a parameter has no value")]
    NotGiven,
    /// A score of what is no node.
    #[error("TEXT_SCORE is of a property of a node")]
    NoText,
    /// Words that are no text.
    #[error("TEXT_SCORE wants a text of the words to look for")]
    NoWords,
    /// A text to show, or the words of a query, that are no text.
    #[error("TEXT_SNIPPET and TEXT_HIGHLIGHTS want a text and a text of the words to look for")]
    Unshown,
    /// A piece of a text that is to have no such number of characters.
    #[error("TEXT_SNIPPET gives from 1 to {0} characters")]
    Overlong(u32),
    /// Scores by an index that is still to be built where a vertex is.
    #[error("the index is still being built: ask again in a moment")]
    Unscored,
    /// Scores where nobody keeps an index that can tell them.
    #[error(
        "TEXT_SCORE and SEARCH are not for an app, nor is SEARCH by what texts mean for a BFT space"
    )]
    Unscorable,
    /// A search for the meaning of what is no text.
    #[error("SEARCH wants a text to look for in an index of texts")]
    Meaningless,
    /// A search for words that are no text.
    #[error("SEARCH wants a text of the words to look for in a TEXT INDEX")]
    Wordless,
    /// Rankings that count for nothing that can be told.
    #[error("WEIGHT wants a number that is not less than zero, and not both of them zero")]
    Weightless,
    /// A second ranking that counts for no such share of both.
    #[error("the WEIGHT of RERANK wants a number from 0 to 1")]
    Shareless,
    /// Links that count for nothing that can be told.
    #[error(
        "WEIGHTS of EXPAND TO wants a record of pagerank and adjacent, each a number that is not \
         less than zero"
    )]
    Pulless,
    /// A cost of an edge that is none.
    #[error("the COST of an edge wants a number that is more than zero and less than 2^64")]
    Costless,
    /// A search for what no vector of an index can be compared with.
    #[error("SEARCH wants a vector of {0} numbers to look for in this index, not all of them zero")]
    Unlike(u16),
    /// Entries of what is no list.
    #[error("only a list has entries")]
    NotAList,
    /// A number of rows that is none.
    #[error("LIMIT and OFFSET want a number of rows")]
    NotACount,
    /// The same, which is less than none.
    #[error("{0} must not be negative")]
    Negative(Bounding),
    /// Something of a vertex or an edge that the query deleted.
    #[error("it was deleted")]
    Gone,
    /// Something other than itself is wanted of the id of a vertex that the query itself
    /// adds: it can only be compared.
    #[error("a new node has no id before its query is over")]
    NoId,
    /// Two values for one property.
    #[error("a property is set to two values at once")]
    Clash,
    /// A property that is to go by another name, of something that has it for more
    /// than the table alone.
    #[error("a row has this for another table or index as well, or has something else by the name")]
    Shared,
    /// Two rows for one vertex that is there, or would be.
    #[error("ON CONFLICT DO UPDATE comes to one node twice")]
    Twice,
    /// A pattern to match or make that has a property which is NULL.
    #[error("MERGE of a property that is NULL would match nothing")]
    NoMatch,
    /// A label for an edge, or one off it.
    #[error("an edge keeps the label it has")]
    EdgeLabels,
    /// An edge from or to what is no vertex.
    #[error("an edge wants a node at each end")]
    NoEnd,
    /// The id of a row for a table, by which no vertex is there, or one that
    /// is in the table already.
    #[error("no node outside the table has this id")]
    NoRow,
    /// A vertex that would leave its edges behind.
    #[error("a node that has edges is only deleted by DETACH DELETE")]
    HasEdges,
    /// What is neither a vertex nor an edge.
    #[error("only a node or an edge can be deleted")]
    NotDeleted,
    /// What is no vertex, to be made one with another, or no edge of theirs.
    #[error("merge_nodes wants two nodes")]
    NotJoined,
    /// Several vertices to be made one, two of which are to be kept.
    #[error("merge_nodes keeps two nodes of a group that become one")]
    ManyKept,
    /// Several vertices to be made one, none of which is to be kept.
    #[error("merge_nodes keeps no node of a group that become one")]
    NoneKept,
    /// An edge that is to close no cycle, and would.
    #[error("the edge would close a cycle")]
    Cycle,
    /// A property that is a part of the graph, or too large.
    #[error("a property cannot keep this value")]
    NotKept,
    /// A value for a property with an index, which has no place in it.
    #[error("the property has an index, which cannot order this value")]
    Unordered,
    /// A value that another vertex or edge has, where only one may.
    /// What that is, is not known to whom an App tells of it.
    #[error("another has this value, and only one may")]
    Taken(Option<Doubled>),
    /// An edge that carries its properties in a way that is newer than the
    /// catalog the query goes by, or something whose name is.
    #[error("something in the graph is newer than the names that the query goes by: ask again")]
    Unlaid,
    /// A sequence that gave all of its numbers.
    #[error("nextval: reached the last number of the sequence, {}", last(.0))]
    Spent(Sequence),
    /// A number that a sequence cannot go on with.
    #[error(
        "setval: value {} is out of bounds for the sequence ({}..{})",
        .1,
        .0.steps().least(),
        .0.steps().most()
    )]
    Beyond(Sequence, i64),
    /// A notice that nobody can be told of.
    #[error(transparent)]
    Untellable(Untellable),
    /// What the system has nothing to tell of.
    #[error("{0}")]
    Untold(Untold),
    /// A value that is none of the domain of this name: it does not keep to the rule of the
    /// second, or is nothing where there has to be something.
    #[error("{}", outside(.0, .1.as_deref()))]
    Domain(String, Option<String>),
    /// Something that does not keep to what is declared of its label.
    #[error("{0}")]
    Breach(Breach),
    /// A label or a property by a number that is to have a name first.
    #[error("no name goes by the number of a label or a property")]
    Unnamed,
    /// Triggers that have one another called for longer than they may.
    #[error("stack depth limit exceeded: triggers call one another without an end")]
    TooDeep,
    /// A loop that goes on for more turns than these.
    #[error("a loop goes on for more than {0} turns")]
    Endless(u32),
    /// More than there is memory for.
    #[error("the query takes more memory than there is for it")]
    Crowded,
    /// Something that whoever asks for it has no permit to do.
    #[error("no permit to {0} this")]
    Forbidden(Act),
    /// Something that whoever asks for it has left out of the graph, or would
    /// leave there.
    #[error("cannot {0} this: it is, or would be, outside of the part of the graph")]
    Outside(Act),
    /// Something that would tell whoever asks for it of what they do not see:
    /// whether it can be done depends on that.
    #[error("whether this can be done depends on what you have no permit to see")]
    Unwitting,
    /// Something that does not go with the rest of the graph, where whoever
    /// asked for it does not see enough of that to be told why.
    #[error("this does not go with something that you have no permit to see")]
    Unfitting,
}

impl Fault {
    /// What a function that does something about errors is told of it.
    ///
    /// # Errors
    ///
    /// Itself, where it is not that a value cannot be computed: nobody goes on after running out
    /// of memory, say.
    pub(crate) fn failed(self) -> Result<Failed, Self> {
        if let Self::Value(why) = &self {
            return Ok(Failed::from(why));
        }
        let Self::Domain(_, value) = &self else {
            return Err(self);
        };
        let why = match value {
            None => ExprEvaluationError::NullInDomain,
            Some(_) => ExprEvaluationError::OutsideDomain,
        };
        Ok(Failed::new(why.state(), self.to_string()))
    }
}

impl From<Full> for Fault {
    fn from(_: Full) -> Self {
        Self::Crowded
    }
}

/// The number that `sequence` ends at.
const fn last(sequence: &Sequence) -> i64 {
    let steps = sequence.steps();
    if steps.by().is_negative() {
        steps.least()
    } else {
        steps.most()
    }
}

impl From<ExprEvaluationError> for Fault {
    fn from(error: ExprEvaluationError) -> Self {
        Self::Value(error)
    }
}

impl From<AggregateError> for Fault {
    fn from(error: AggregateError) -> Self {
        Self::Aggregate(error)
    }
}

impl From<WindowError> for Fault {
    fn from(error: WindowError) -> Self {
        if let WindowError::Incomparable(error) = error {
            Self::Incomparable(error)
        } else {
            Self::Window(error)
        }
    }
}

impl From<Incomparable> for Fault {
    fn from(error: Incomparable) -> Self {
        Self::Incomparable(error)
    }
}

impl From<ValueBinaryError> for Fault {
    fn from(error: ValueBinaryError) -> Self {
        Self::Malformed(error)
    }
}

impl From<Untold> for Fault {
    fn from(untold: Untold) -> Self {
        match untold {
            Untold::Value(error) => Self::Value(error),
            other @ (Untold::Missing(..) | Untold::Elsewhere) => Self::Untold(other),
        }
    }
}

impl From<Breach> for Fault {
    fn from(breach: Breach) -> Self {
        Self::Breach(breach)
    }
}

impl From<Unordered> for Fault {
    fn from(Unordered: Unordered) -> Self {
        Self::Unordered
    }
}
