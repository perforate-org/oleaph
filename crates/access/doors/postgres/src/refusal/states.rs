//! Which state each reason is.

use leaph_gql_eval::aggregate::AggregateError;
use leaph_gql_eval::scalar::ExprEvaluationError;
use leaph_gql_planner::PlannerError;
use leaph_sql::SqlError;
use oleaph_client::Error as Failure;
use oleaph_gql::{Missed, NotStored, Refused, Undeclared, Unfit, Unindexed, Untold, Why};
use oleaph_query::{Broken, Error as Uncataloged, Fault, Unanswered};

use super::State;

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "these reasons grow, and one that has no state of its own has a general one"
)]
impl From<&Unanswered> for State {
    fn from(why: &Unanswered) -> Self {
        match why {
            Unanswered::Unfit(why) => Self::from(why),
            Unanswered::Catalog(Uncataloged::Client(why))
            | Unanswered::Broken(Broken::Unread(why)) => Self::from(why),
            Unanswered::Catalog(Uncataloged::Undeclared(why)) => Self::from(why),
            Unanswered::Catalog(Uncataloged::Unindexed(why)) => Self::from(why),
            Unanswered::Broken(Broken::Fault(why)) => Self::from(why),
            Unanswered::Broken(Broken::TooMany) => Self::TooLarge,
            Unanswered::Breach { why, .. } => Self::from(*why),
            Unanswered::Undone => Self::Failed,
            Unanswered::Unheard => Self::Unknown,
            _ => Self::Internal,
        }
    }
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "these reasons grow, and one that has no state of its own has a general one"
)]
impl From<&Failure> for State {
    fn from(why: &Failure) -> Self {
        match why {
            Failure::Contended | Failure::Outdated => Self::Contended,
            Failure::Uncertain => Self::Unknown,
            Failure::Overread => Self::TooLarge,
            Failure::Unmapped(_) => Self::NoDatabase,
            Failure::Unanswered
            | Failure::Unjudged
            | Failure::Unsettled(_)
            | Failure::Unheld { .. }
            | Failure::Misrouted(_) => Self::Unavailable,
            _ => Self::Internal,
        }
    }
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "these reasons grow, and one that has no state of its own has a general one"
)]
impl From<&Unfit> for State {
    fn from(why: &Unfit) -> Self {
        match why {
            Unfit::Sql(why) => Self::from(why),
            Unfit::Unplanned(why) => Self::from(why),
            Unfit::Refused(Refused::Parameter(_)) => Self::Protocol,
            Unfit::Refused(Refused::Unbound(_)) => Self::UndefinedColumn,
            Unfit::Refused(Refused::Given(_)) => Self::Generated,
            Unfit::Refused(Refused::Unsupported(_) | Refused::Unlearned(_)) => Self::Unsupported,
            // Those that go by themselves came where they may not.
            Unfit::Indexing(_) | Unfit::Defining(_) => Self::Within,
            _ => Self::Syntax,
        }
    }
}

impl From<&PlannerError> for State {
    fn from(why: &PlannerError) -> Self {
        match why {
            PlannerError::FatalDml(_) | PlannerError::InvalidStatement(_) => Self::Syntax,
            PlannerError::UnsupportedPattern(_)
            | PlannerError::UnsupportedExtension(_)
            | PlannerError::UnsupportedStatement(_) => Self::Unsupported,
        }
    }
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "these reasons grow, and one that has no state of its own has a general one"
)]
impl From<&SqlError> for State {
    fn from(why: &SqlError) -> Self {
        match why {
            SqlError::Unsupported { .. } => Self::Unsupported,
            SqlError::TooDeep { .. } => Self::TooDeep,
            SqlError::UnknownColumn { .. } => Self::UndefinedColumn,
            SqlError::NoTable { .. } | SqlError::UnknownTable(_) => Self::UndefinedTable,
            SqlError::AmbiguousColumn(_) | SqlError::AmbiguousName(_) => Self::AmbiguousColumn,
            SqlError::DuplicateTable(_) => Self::DuplicateAlias,
            SqlError::TableExists(_) => Self::DuplicateTable,
            SqlError::DuplicateColumn(_)
            | SqlError::RedeclaredColumn(_)
            | SqlError::ImplicitColumn(_) => Self::DuplicateColumn,
            SqlError::ImplicitColumnWrite { .. } => Self::Generated,
            SqlError::MissingEndpoint(_) => Self::NullValue,
            SqlError::UndirectedEdgeTable(_) | SqlError::NotLabel(_) => Self::WrongObject,
            SqlError::Number(_) => Self::OutOfRange,
            SqlError::UngroupedColumn(_) => Self::Ungrouped,
            SqlError::Recursion { .. } => Self::Recursion,
            SqlError::Position(_) | SqlError::NotUnique { .. } | SqlError::ColumnNames { .. } => {
                Self::BadPosition
            }
            SqlError::Type { .. } => Self::NoSetting,
            SqlError::Plan(why) => Self::from(why),
            _ => Self::Syntax,
        }
    }
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "these reasons grow, and one that has no state of its own has a general one"
)]
impl From<&Undeclared> for State {
    fn from(why: &Undeclared) -> Self {
        match why {
            Undeclared::Exists(_) => Self::DuplicateTable,
            Undeclared::Missing(_) => Self::UndefinedTable,
            Undeclared::ColumnExists(_) => Self::DuplicateColumn,
            Undeclared::NoColumn(_) => Self::UndefinedColumn,
            Undeclared::Kept(_)
            | Undeclared::Needed(_)
            | Undeclared::Occupied(_)
            | Undeclared::Referred(..) => Self::Depended,
            Undeclared::Unreferred(_) => Self::Unreferred,
            Undeclared::Busy(_) => Self::Busy,
            Undeclared::KeyExists(_) => Self::DuplicateObject,
            Undeclared::NoKey(_) => Self::NoSetting,
            Undeclared::Keyed(_) | Undeclared::Nullable(_) => Self::InvalidTable,
            Undeclared::Laid(_) => Self::Unsupported,
            _ => Self::WrongObject,
        }
    }
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "these reasons grow, and one that has no state of its own has a general one"
)]
impl From<&Unindexed> for State {
    fn from(why: &Unindexed) -> Self {
        match why {
            Unindexed::Named(_) => Self::DuplicateTable,
            Unindexed::Unknown(_) => Self::NoSetting,
            Unindexed::Untimely(_) => Self::Busy,
            _ => Self::Unsupported,
        }
    }
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "these reasons grow, and one that has no state of its own has a general one"
)]
impl From<&Fault> for State {
    fn from(why: &Fault) -> Self {
        match why {
            Fault::Value(why) | Fault::Aggregate(AggregateError::Arithmetic(why)) => {
                Self::from(*why)
            }
            Fault::Aggregate(
                AggregateError::FractionNotFinite
                | AggregateError::FractionOutOfRange
                | AggregateError::TooManyRows,
            ) => Self::OutOfRange,
            Fault::NotACount => Self::BadSetting,
            Fault::HasEdges | Fault::NoEnd | Fault::NoRow => Self::ForeignKey,
            Fault::Taken => Self::Unique,
            Fault::Breach(breach) => Self::from(breach.why()),
            Fault::Clash => Self::DuplicateColumn,
            Fault::Twice => Self::Twice,
            Fault::NoMatch => Self::NullValue,
            Fault::NoId | Fault::EdgeLabels | Fault::EdgeProperties => Self::Unsupported,
            Fault::Malformed(_) => Self::Internal,
            Fault::Untold(why) => Self::from(why),
            _ => Self::Mistyped,
        }
    }
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "these reasons grow, and one that has no state of its own has a general one"
)]
impl From<&Untold> for State {
    fn from(why: &Untold) -> Self {
        match why {
            Untold::Value(why) => Self::from(*why),
            Untold::Missing(Missed::Relation, _) => Self::UndefinedTable,
            Untold::Missing(Missed::Function, _) => Self::UndefinedFunction,
            Untold::Missing(Missed::Schema, _) => Self::NoSchema,
            Untold::Missing(Missed::Type | Missed::Setting, _) => Self::NoSetting,
            _ => Self::Unsupported,
        }
    }
}

impl From<Why> for State {
    fn from(why: Why) -> Self {
        match why {
            Why::Null(_) => Self::NullValue,
            Why::Value(_, why) => Self::from(why),
            Why::Undeclared(_) => Self::UndefinedColumn,
            Why::Fixed(_) => Self::Generated,
            Why::Ends | Why::Leaving | Why::Unmatched(_) | Why::Named(_) => Self::ForeignKey,
            _ => Self::Internal,
        }
    }
}

impl From<ExprEvaluationError> for State {
    fn from(why: ExprEvaluationError) -> Self {
        match why {
            ExprEvaluationError::DivisionByZero => Self::DivisionByZero,
            ExprEvaluationError::MoreThanOne => Self::Twice,
            ExprEvaluationError::NumericOverflow
            | ExprEvaluationError::NumericPrecisionOverflow
            | ExprEvaluationError::NonFiniteNumeric => Self::OutOfRange,
            ExprEvaluationError::InvalidValue
            | ExprEvaluationError::IncomparableValues
            | ExprEvaluationError::UnsupportedNumericConversion => Self::Mistyped,
        }
    }
}

impl From<NotStored> for State {
    fn from(why: NotStored) -> Self {
        match why {
            NotStored::Null => Self::NullValue,
            NotStored::OutOfRange => Self::OutOfRange,
            NotStored::TooLong => Self::TooLong,
            NotStored::Mistyped => Self::Mistyped,
        }
    }
}
