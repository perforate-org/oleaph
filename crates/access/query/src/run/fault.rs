//! Why a value could not be computed.

use leaph_gql::value::ValueBinaryError;
use leaph_gql_eval::aggregate::AggregateError;
use leaph_gql_eval::scalar::ExprEvaluationError;
use leaph_gql_eval::sort_order::Incomparable;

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
    /// Values that an order was asked of and have none.
    #[error("{0}")]
    Incomparable(Incomparable),
    /// What a vertex keeps under a property is no value.
    #[error("a property does not decode: {0}")]
    Malformed(ValueBinaryError),
    /// A property of something that has none.
    #[error("only a node or a record has properties")]
    NoProperties,
    /// A property of an edge.
    #[error("the properties of an edge are not supported yet")]
    EdgeProperties,
    /// Labels of something that has none.
    #[error("only a node or an edge has labels")]
    NoLabels,
    /// Entries of what is no list.
    #[error("FOR wants a list")]
    NotAList,
    /// A number of rows that is none.
    #[error("LIMIT and OFFSET want a number of rows")]
    NotACount,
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
