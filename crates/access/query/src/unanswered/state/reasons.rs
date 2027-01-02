//! Which state each reason is.

use super::{Letters, State};
use crate::{Bounding, Broken, Error as Uncataloged, Fault, Unanswered, Ungranted};
use leaph_gql::value::vector::VectorError;
use leaph_gql_eval::aggregate::AggregateError;
use leaph_gql_eval::postgres::NotSearched;
use leaph_gql_eval::scalar::ExprEvaluationError;
use leaph_gql_eval::window::WindowError;
use leaph_gql_eval::wrong::{Misreading, Undefined, Unknown};
use leaph_gql_planner::PlannerError;
use leaph_sql::{Misroutine, Mistrigger, Miswindow, SqlError};
use oleaph_client::Error as Failure;
use oleaph_gql::{
    Missed, NotStored, Refused, Target, Undeclared, Unfit, Unindexed, Untimed, Untold, Why,
};

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "these reasons grow, and one that has no state of its own has a general one"
)]
impl From<&Unanswered> for State {
    fn from(why: &Unanswered) -> Self {
        match why {
            Unanswered::Unfit(why) => Self::from(why),
            Unanswered::Catalog(Uncataloged::Client(why))
            | Unanswered::Ungranted(Ungranted::Client(why))
            | Unanswered::Broken(Broken::Unread(why)) => Self::from(why),
            Unanswered::Catalog(Uncataloged::Undeclared(why)) => Self::from(why),
            Unanswered::Unchanged(unchanged) => match (unchanged.why(), unchanged.target()) {
                // Whoever names an index means nothing else.
                (Undeclared::NoIndex(_), Target::Gone(_)) => Self::NoSetting,
                (other, _) => Self::from(other),
            },
            Unanswered::Catalog(Uncataloged::Unindexed(why)) => Self::from(why),
            Unanswered::Broken(Broken::Fault(why)) => Self::from(why),
            Unanswered::Broken(Broken::TooMany) => Self::TooLarge,
            Unanswered::Denied(_) => Self::Forbidden,
            // Whoever it names is nobody, or was not given that.
            Unanswered::Ungranted(Ungranted::Mistaken(_)) => Self::NoSetting,
            Unanswered::Breach { why, .. } => Self::from(*why),
            Unanswered::Taken(_) => Self::Unique,
            Unanswered::Undone => Self::Failed,
            Unanswered::Unheard => Self::Unknown,
            Unanswered::Stopped => Self::Canceled,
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
            Failure::Overread | Failure::TooLarge => Self::TooLarge,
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
            Unfit::Sql(why) | Unfit::Spoiling(why) => Self::from(why),
            Unfit::Unplanned(why) => Self::from(why),
            Unfit::Refused(Refused::Parameter(_)) => Self::Protocol,
            Unfit::Refused(Refused::Unbound(_)) => Self::UndefinedColumn,
            Unfit::Refused(Refused::Given(_)) => Self::Generated,
            Unfit::Refused(Refused::NoSequence(_)) => Self::UndefinedTable,
            Unfit::Refused(
                Refused::Untimed(Untimed::Unknown(_))
                | Refused::Unsearchable(_)
                | Refused::Wordless(_),
            ) => Self::NoSetting,
            Unfit::Refused(Refused::Untimed(Untimed::Fixed(_)) | Refused::Kept(_)) => {
                Self::WrongObject
            }
            Unfit::Refused(Refused::Blank(_)) => Self::Unset,
            Unfit::Refused(Refused::Unsupported(_) | Refused::Unlearned(_)) => Self::Unsupported,
            Unfit::Untold(why) => Self::from(why),
            Unfit::Crowded => Self::OutOfMemory,
            // Those that go by themselves came where they may not.
            Unfit::Indexing(_) | Unfit::Defining(_) | Unfit::Granting(_) | Unfit::Explaining(_) => {
                Self::Within
            }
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
            SqlError::Unsupported { .. }
            | SqlError::Unreadable { .. }
            | SqlError::NoReturning(_) => Self::Unsupported,
            SqlError::TooDeep { .. } | SqlError::TooManyTables { .. } => Self::TooDeep,
            SqlError::TooManyColumns { .. } => Self::TooManyColumns,
            SqlError::UnknownColumn { .. } | SqlError::Unjoined { .. } => Self::UndefinedColumn,
            SqlError::NoTable { .. } | SqlError::UnknownTable(_) | SqlError::NoColumns { .. } => {
                Self::UndefinedTable
            }
            SqlError::AmbiguousColumn { .. }
            | SqlError::JoinedTwice { .. }
            | SqlError::AmbiguousName(_) => Self::AmbiguousColumn,
            SqlError::DuplicateTable(_) | SqlError::NamedTwice { .. } => Self::DuplicateAlias,
            SqlError::TableExists(_) => Self::DuplicateTable,
            SqlError::DuplicateColumn(_)
            | SqlError::RedeclaredColumn { .. }
            | SqlError::ImplicitColumn(_) => Self::DuplicateColumn,
            SqlError::ImplicitColumnWrite { .. } => Self::Generated,
            SqlError::MissingEndpoint(_) => Self::NullValue,
            SqlError::UndirectedEdgeTable(_)
            | SqlError::NotLabel(_)
            | SqlError::NoArray { .. }
            | SqlError::IntoQuery(_)
            | SqlError::Window {
                why: Miswindow::NoFunction(_) | Miswindow::NoOver(_),
                ..
            } => Self::WrongObject,
            SqlError::Number(_) => Self::OutOfRange,
            SqlError::UngroupedColumn { .. }
            | SqlError::EarlyAggregate { .. }
            | SqlError::NestedAggregate { .. }
            | SqlError::Window {
                why: Miswindow::Summed,
                ..
            }
            | SqlError::Grouping => Self::Ungrouped,
            SqlError::Misapplied { .. } | SqlError::NoOperator { .. } => Self::UndefinedFunction,
            SqlError::Overloaded { .. } => Self::AmbiguousFunction,
            SqlError::NoParameter { .. } => Self::NoParameter,
            SqlError::Routine { why, .. } => Self::from(why),
            SqlError::Trigger { why, .. } => Self::from(why),
            SqlError::Mistyped { .. }
            | SqlError::Unmatched { .. }
            | SqlError::Misassigned { .. }
            | SqlError::Misdefaulted { .. } => Self::Mistyped,
            SqlError::Uncastable { .. } | SqlError::Unmade { .. } => Self::Uncastable,
            SqlError::Unread { why, .. } => Self::from(why),
            SqlError::Recursion { .. } => Self::Recursion,
            SqlError::Window { .. } => Self::Window,
            SqlError::Position { .. }
            | SqlError::Unsorted { .. }
            | SqlError::NotUnique { .. }
            | SqlError::Varying { .. }
            | SqlError::ColumnNames { .. } => Self::BadPosition,
            SqlError::Type { .. }
            | SqlError::NoType { .. }
            | SqlError::NoWindow { .. }
            | SqlError::NoCondition(_)
            | SqlError::NoConstraint { .. } => Self::NoSetting,
            SqlError::NoSchema(_) => Self::NoSchema,
            SqlError::LabelTwice(_) => Self::Unique,
            SqlError::ManyKeys { .. } => Self::InvalidTable,
            SqlError::Copy(_) | SqlError::Sequence(_) | SqlError::CrossedBounds => Self::BadSetting,
            SqlError::Plan(why) => Self::from(why),
            _ => Self::Syntax,
        }
    }
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "these reasons grow, and one that has no state of its own has a general one"
)]
impl From<&Misroutine> for State {
    fn from(why: &Misroutine) -> Self {
        match why {
            Misroutine::Twice
            | Misroutine::NoDestination
            | Misroutine::NoVariable(_)
            | Misroutine::Redeclared(_)
            | Misroutine::NoLoop(_)
            | Misroutine::NoRow
            | Misroutine::NoLabel(_)
            | Misroutine::NoTurns(_)
            | Misroutine::EndLabel { .. } => Self::Syntax,
            Misroutine::Constant(_) => Self::Constant,
            Misroutine::Unset(_) => Self::NoValue,
            Misroutine::Language(_) | Misroutine::NoSuch(_) => Self::NoSetting,
            Misroutine::NoField { .. } => Self::UndefinedColumn,
            Misroutine::Defaulted { .. } => Self::Mistyped,
            _ => Self::InvalidFunction,
        }
    }
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "these reasons grow, and one that has no state of its own has a general one"
)]
impl From<&Mistrigger> for State {
    fn from(why: &Mistrigger) -> Self {
        match why {
            Mistrigger::Twice => Self::Syntax,
            Mistrigger::Called
            | Mistrigger::NoRowNamed
            | Mistrigger::TableOfSeveral
            | Mistrigger::TableOfColumns => Self::Unsupported,
            Mistrigger::OnView(_) => Self::WrongObject,
            Mistrigger::Query | Mistrigger::Takes => Self::InvalidFunction,
            Mistrigger::NoField { .. } => Self::UndefinedColumn,
            _ => Self::InvalidObject,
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
            Undeclared::Exists(_)
            | Undeclared::SequenceExists(_)
            | Undeclared::IndexExists(_)
            | Undeclared::ViewExists(_) => Self::DuplicateTable,
            Undeclared::Missing(_)
            | Undeclared::NoSequence(_)
            | Undeclared::NoIndex(_)
            | Undeclared::NoView(_)
            | Undeclared::Unnumbered => Self::UndefinedTable,
            Undeclared::ColumnExists(_) => Self::DuplicateColumn,
            Undeclared::NoColumn(_) => Self::UndefinedColumn,
            Undeclared::Kept(_)
            | Undeclared::Needed(_)
            | Undeclared::Occupied(_)
            | Undeclared::Referred(..)
            | Undeclared::Computing(_)
            | Undeclared::Numbering(_)
            | Undeclared::Typed(..)
            | Undeclared::Confined(_)
            | Undeclared::Housing(..)
            | Undeclared::Speaking(_)
            | Undeclared::Calling(_)
            | Undeclared::Firing(..)
            | Undeclared::Viewed(_) => Self::Depended,
            Undeclared::Unreferred(_) => Self::Unreferred,
            Undeclared::Busy(_) => Self::Busy,
            Undeclared::KeyExists(_)
            | Undeclared::TypeExists(_)
            | Undeclared::LabelExists(_)
            | Undeclared::TriggerExists(..) => Self::DuplicateObject,
            Undeclared::FunctionExists(_) => Self::DuplicateFunction,
            Undeclared::NoFunction(_) | Undeclared::Uncallable(_) => Self::UndefinedFunction,
            Undeclared::Several(_) => Self::AmbiguousFunction,
            Undeclared::Returning(_)
            | Undeclared::Reforming(_)
            | Undeclared::Taking(..)
            | Undeclared::Omitting(_) => Self::InvalidFunction,
            Undeclared::NoLabel(_) => Self::BadSetting,
            Undeclared::NoType(_) | Undeclared::NoKey(_) | Undeclared::NoTrigger(..) => {
                Self::NoSetting
            }
            Undeclared::SchemaExists(_) | Undeclared::Unhoused(..) => Self::DuplicateSchema,
            Undeclared::NoSchema(_) => Self::NoSchema,
            Undeclared::Unnamed(_) => Self::TooLongName,
            Undeclared::Keyed(_) | Undeclared::Nullable(_) | Undeclared::Reshaped(_) => {
                Self::InvalidTable
            }
            Undeclared::Endless(_) => Self::Recursion,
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
                Self::from(why)
            }
            Fault::Aggregate(
                AggregateError::FractionNotFinite
                | AggregateError::FractionOutOfRange
                | AggregateError::TooManyRows,
            )
            | Fault::Beyond(..) => Self::OutOfRange,
            Fault::Window(why) => Self::from(why),
            Fault::Spent(_) => Self::Spent,
            Fault::Negative(Bounding::Limit) => Self::Limit,
            Fault::Negative(Bounding::Offset) => Self::Offset,
            Fault::NotACount
            | Fault::Weightless
            | Fault::Costless
            | Fault::Overlong(_)
            | Fault::Shareless
            | Fault::Untellable(_) => Self::BadSetting,
            Fault::HasEdges | Fault::NoEnd | Fault::NoRow => Self::ForeignKey,
            Fault::Crowded => Self::OutOfMemory,
            Fault::TooDeep => Self::TooDeep,
            Fault::Endless(_) => Self::TooLarge,
            Fault::Taken(_) => Self::Unique,
            Fault::Shared => Self::Depended,
            Fault::Forbidden(_) | Fault::Unwitting => Self::Forbidden,
            Fault::Unfitting => Self::Unfitting,
            Fault::Clash => Self::DuplicateColumn,
            Fault::Twice => Self::Twice,
            Fault::NoMatch | Fault::Domain(_, None) => Self::NullValue,
            Fault::Domain(_, Some(_)) => Self::Check,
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
impl From<&WindowError> for State {
    fn from(why: &WindowError) -> Self {
        match why {
            WindowError::Offset | WindowError::Range => Self::Frame,
            WindowError::Buckets => Self::Parts,
            WindowError::Nth => Self::Place,
            WindowError::TooMany => Self::TooLarge,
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
            Untold::Value(why) => Self::from(why),
            Untold::Missing(Missed::Relation, _) => Self::UndefinedTable,
            Untold::Missing(Missed::Function, _) => Self::UndefinedFunction,
            Untold::Missing(Missed::Among, _) => Self::AmbiguousFunction,
            Untold::Missing(Missed::Opening | Missed::Closing, _) => Self::Unreadable,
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
            Why::Kept => Self::WrongObject,
            Why::Ends | Why::Leaving | Why::Unmatched(_) | Why::Named(_) => Self::ForeignKey,
            Why::Unmet(_) => Self::Check,
            Why::Unlabelled(_) => Self::Unreadable,
            _ => Self::Internal,
        }
    }
}

impl From<&ExprEvaluationError> for State {
    fn from(why: &ExprEvaluationError) -> Self {
        match why {
            ExprEvaluationError::DivisionByZero => Self::DivisionByZero,
            ExprEvaluationError::MoreThanOne | ExprEvaluationError::Repeated => Self::Twice,
            ExprEvaluationError::Beyond(why) if why.is_time() => Self::NoSuchTime,
            ExprEvaluationError::NumericOverflow
            | ExprEvaluationError::NumericPrecisionOverflow
            | ExprEvaluationError::NonFiniteNumeric
            | ExprEvaluationError::Beyond(_) => Self::OutOfRange,
            ExprEvaluationError::OutsideDomain => Self::Check,
            ExprEvaluationError::NullInDomain => Self::NullValue,
            ExprEvaluationError::Search(why) => Self::from(*why),
            ExprEvaluationError::Vector(why) => Self::from(*why),
            ExprEvaluationError::Misspelt(why) => match why.how() {
                Misreading::Malformed => Self::Unreadable,
                Misreading::MalformedTime => Self::UnreadableTime,
                Misreading::MalformedSearch => Self::Syntax,
                Misreading::TooGreat => Self::OutOfRange,
                Misreading::NoSuchTime => Self::NoSuchTime,
                Misreading::TooLong => Self::TooLongInterval,
            },
            ExprEvaluationError::NoOperator(_) => Self::UndefinedFunction,
            ExprEvaluationError::Uncastable(..) => Self::Uncastable,
            ExprEvaluationError::Undefined(why) => Self::from(*why),
            ExprEvaluationError::Unknown(why) => Self::from(&**why),
            ExprEvaluationError::Raised(why) => {
                Letters::new(why.state()).map_or(Self::Raised, Self::Said)
            }
            ExprEvaluationError::InvalidValue
            | ExprEvaluationError::IncomparableValues
            | ExprEvaluationError::UnsupportedNumericConversion => Self::Mistyped,
        }
    }
}

impl From<Undefined> for State {
    fn from(why: Undefined) -> Self {
        match why {
            Undefined::NegativeRoot | Undefined::ComplexPower | Undefined::ZeroToNegative => {
                Self::Power
            }
            Undefined::LogarithmOfZero | Undefined::LogarithmOfNegative => Self::Logarithm,
            Undefined::NegativeFactorial | Undefined::OutsideDomain => Self::OutOfRange,
            Undefined::EqualBounds
            | Undefined::InfiniteBounds
            | Undefined::NoNumber
            | Undefined::NoBuckets => Self::Buckets,
            Undefined::NegativeLength => Self::Part,
            Undefined::RomanNumeral => Self::Unreadable,
            Undefined::EscapeString => Self::Escape,
            Undefined::NullLetter => Self::TooLarge,
            Undefined::NullLength => Self::NoValue,
            Undefined::PartZero
            | Undefined::NegativeLetter
            | Undefined::TooFewArguments
            | Undefined::HalfByte
            | Undefined::BrokenBase64 => Self::BadSetting,
        }
    }
}

impl From<&Unknown> for State {
    fn from(why: &Unknown) -> Self {
        match why {
            Unknown::Unsupported(..) => Self::Unsupported,
            Unknown::Pattern(_) => Self::Pattern,
            Unknown::Letter(_) => Self::TooLarge,
            Unknown::Day(_) | Unknown::Clock(_) | Unknown::Moment(_) | Unknown::Great(_) => {
                Self::NoSuchTime
            }
            Unknown::Figure(..) | Unknown::Word(..) | Unknown::Hour(_) => Self::UnreadableTime,
            Unknown::Label(..) => Self::Unreadable,
            Unknown::Zone(_)
            | Unknown::Unit(..)
            | Unknown::Encoding(_)
            | Unknown::Digit(_)
            | Unknown::Placeholder(_)
            | Unknown::Flag(_)
            | Unknown::Global(_) => Self::BadSetting,
        }
    }
}

impl From<NotSearched> for State {
    fn from(why: NotSearched) -> Self {
        match why {
            NotSearched::Configuration => Self::NoSetting,
            NotSearched::TooLong => Self::TooLarge,
            NotSearched::Word => Self::NoValue,
            NotSearched::Letter | NotSearched::Weights | NotSearched::Option => Self::BadSetting,
        }
    }
}

impl From<VectorError> for State {
    fn from(why: VectorError) -> Self {
        match why {
            VectorError::Malformed => Self::Unreadable,
            VectorError::TooLong => Self::TooLarge,
            VectorError::TooGreat => Self::OutOfRange,
            VectorError::Null => Self::NoValue,
            VectorError::Empty
            | VectorError::NotANumber
            | VectorError::Infinite
            | VectorError::Unequal(..)
            | VectorError::Unexpected { .. }
            | _ => Self::Unusable,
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
            NotStored::Vector(why) => Self::from(why),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::State;
    use crate::{Bounding, Broken, Error as Uncataloged, Fault, Unanswered};
    use leaph_gql::Value;
    use leaph_gql::ast::{BinaryOp, Keyword, ValueType};
    use leaph_gql::spelling::Kind;
    use leaph_gql::value::vector::VectorError;
    use leaph_gql_eval::aggregate::AggregateError;
    use leaph_gql_eval::cast::eval_cast_expr;
    use leaph_gql_eval::postgres::NotSearched;
    use leaph_gql_eval::scalar::{ExprEvaluationError as Wrong, eval_binary_expr};
    use leaph_gql_eval::window::WindowError;
    use leaph_gql_eval::wrong::{Undefined, Unknown};
    use leaph_gql_planner::PlannerError;
    use leaph_sql::schema::{TriggerEvent, Version};
    use leaph_sql::{
        Among, Clause, Flank, Location, Misroutine, Misrow, Mistrigger, Miswindow, Position,
        SqlError, Unreadable,
    };
    use oleaph_client::Error as Failure;
    use oleaph_data::PropertyId;
    use oleaph_gql::{
        Missed, Name, NotStored, Refused, Undeclared, Unfit, Unindexed, Untellable, Untold, Why,
    };

    /// Each of `reasons` is of the state beside it.
    fn all<R: std::fmt::Debug>(reasons: impl IntoIterator<Item = (R, State)>)
    where
        for<'r> State: From<&'r R>,
    {
        for (why, state) in reasons {
            assert_eq!(State::from(&why), state, "{why:?}");
        }
    }

    fn some() -> String {
        "some".to_owned()
    }

    #[test]
    fn what_was_not_answered_is_told_by_its_reason() {
        all([
            (
                Unfit::from(Refused::Unbound(some())).into(),
                State::UndefinedColumn,
            ),
            (
                Unanswered::Broken(Broken::Unread(Failure::Overread)),
                State::TooLarge,
            ),
            (Unanswered::Broken(Broken::TooMany), State::TooLarge),
            (Unanswered::Undone, State::Failed),
            (Unanswered::Unheard, State::Unknown),
            (Unanswered::Stopped, State::Canceled),
        ]);
        all([
            (Failure::Contended, State::Contended),
            (Failure::Outdated, State::Contended),
            (Failure::Uncertain, State::Unknown),
            (Failure::Overread, State::TooLarge),
            (Failure::TooLarge, State::TooLarge),
            (Failure::Unanswered, State::Unavailable),
        ]);
    }

    #[test]
    fn what_no_value_comes_of_is_told_by_its_reason() {
        for (why, state) in [
            (Wrong::OutsideDomain, State::Check),
            (Wrong::NullInDomain, State::NullValue),
            (Wrong::Search(NotSearched::Configuration), State::NoSetting),
            (Wrong::Search(NotSearched::TooLong), State::TooLarge),
            (Wrong::Search(NotSearched::Word), State::NoValue),
            (Wrong::Search(NotSearched::Letter), State::BadSetting),
            (Wrong::Vector(VectorError::Malformed), State::Unreadable),
            (Wrong::Vector(VectorError::TooLong), State::TooLarge),
            (Wrong::Vector(VectorError::TooGreat), State::OutOfRange),
            (Wrong::Vector(VectorError::Null), State::NoValue),
            (Wrong::Vector(VectorError::Unequal(1, 2)), State::Unusable),
        ] {
            assert_eq!(State::from(&why), state, "{why:?}");
        }
    }

    #[test]
    fn what_a_function_makes_nothing_of_is_told_by_its_reason() {
        for (why, state) in [
            (Undefined::NegativeRoot, State::Power),
            (Undefined::ComplexPower, State::Power),
            (Undefined::ZeroToNegative, State::Power),
            (Undefined::LogarithmOfZero, State::Logarithm),
            (Undefined::LogarithmOfNegative, State::Logarithm),
            (Undefined::NegativeFactorial, State::OutOfRange),
            (Undefined::OutsideDomain, State::OutOfRange),
            (Undefined::EqualBounds, State::Buckets),
            (Undefined::InfiniteBounds, State::Buckets),
            (Undefined::NoNumber, State::Buckets),
            (Undefined::NoBuckets, State::Buckets),
            (Undefined::NegativeLength, State::Part),
            (Undefined::RomanNumeral, State::Unreadable),
            (Undefined::EscapeString, State::Escape),
            (Undefined::NullLetter, State::TooLarge),
            (Undefined::NullLength, State::NoValue),
            (Undefined::PartZero, State::BadSetting),
            (Undefined::NegativeLetter, State::BadSetting),
            (Undefined::TooFewArguments, State::BadSetting),
            (Undefined::HalfByte, State::BadSetting),
            (Undefined::BrokenBase64, State::BadSetting),
        ] {
            assert_eq!(State::from(&Wrong::Undefined(why)), state, "{why:?}");
        }
    }

    #[test]
    fn what_nothing_goes_by_is_told_by_its_reason() {
        let kind = Kind::of(&Value::Bool(true));
        for (why, state) in [
            (Unknown::Zone(some()), State::BadSetting),
            (Unknown::Unit(some(), kind), State::BadSetting),
            (Unknown::Unsupported(some(), kind), State::Unsupported),
            (Unknown::Encoding(some()), State::BadSetting),
            (Unknown::Digit('z'), State::BadSetting),
            (Unknown::Placeholder('z'), State::BadSetting),
            (Unknown::Flag('z'), State::BadSetting),
            (Unknown::Global("some"), State::BadSetting),
            (Unknown::Pattern(some()), State::Pattern),
            (Unknown::Letter(-1), State::TooLarge),
            (Unknown::Day(some()), State::NoSuchTime),
            (Unknown::Clock(some()), State::NoSuchTime),
            (Unknown::Moment(some()), State::NoSuchTime),
            (Unknown::Great(some()), State::NoSuchTime),
            (Unknown::Figure(some(), some()), State::UnreadableTime),
            (Unknown::Label(some(), some()), State::Unreadable),
            (Unknown::Word(some(), some()), State::UnreadableTime),
            (Unknown::Hour(13), State::UnreadableTime),
        ] {
            let why = Wrong::Unknown(Box::new(why));
            assert_eq!(State::from(&why), state, "{why:?}");
        }
        let uncastable = Wrong::Uncastable(kind, kind);
        assert_eq!(State::from(&uncastable), State::Uncastable);
    }

    #[test]
    fn a_text_that_says_no_value_is_told_by_its_reason() {
        let date = || ValueType::Date;
        let int = || ValueType::Int32 {
            keyword: Keyword::new("INT32"),
        };
        for (text, target, state) in [
            ("zz", int(), State::Unreadable),
            ("99999999999", int(), State::OutOfRange),
            ("zz", date(), State::UnreadableTime),
            ("2020-13-01", date(), State::NoSuchTime),
            (
                "99999999999999 years",
                ValueType::Duration,
                State::TooLongInterval,
            ),
            ("a b", ValueType::TsQuery, State::Syntax),
        ] {
            let why = eval_cast_expr(Value::Text(text.to_owned()), &target).unwrap_err();
            assert_eq!(State::from(&why), state, "{why:?}");
        }
        let why = eval_binary_expr(Value::Bool(true), BinaryOp::Add, Value::Int32(1));
        let why = why.unwrap_err();
        assert_eq!(State::from(&why), State::UndefinedFunction, "{why:?}");
    }

    #[test]
    fn a_statement_of_types_that_do_not_go_together_is_told_by_its_reason() {
        let at = Location::START;
        let place = Position::Where;
        let among = Among::Case;
        let side = Flank::Left;
        all([
            (
                SqlError::NoOperator {
                    left: None,
                    sign: "-".to_owned(),
                    right: some(),
                    at,
                },
                State::UndefinedFunction,
            ),
            (SqlError::NoArray { at }, State::WrongObject),
            (
                SqlError::Mistyped {
                    place,
                    of: some(),
                    at,
                },
                State::Mistyped,
            ),
            (
                SqlError::Unmatched {
                    among,
                    one: some(),
                    other: some(),
                    at: Some(at),
                },
                State::Mistyped,
            ),
            (
                SqlError::Misassigned {
                    column: some(),
                    declared: some(),
                    of: some(),
                    at: None,
                },
                State::Mistyped,
            ),
            (SqlError::EarlyAggregate { place, at }, State::Ungrouped),
            (SqlError::NestedAggregate { at }, State::Ungrouped),
            (
                SqlError::Uncastable {
                    of: some(),
                    target: some(),
                    at,
                },
                State::Uncastable,
            ),
            (
                SqlError::Unread {
                    why: Wrong::Unknown(Box::new(Unknown::Digit('z'))),
                    at,
                },
                State::BadSetting,
            ),
            (
                SqlError::Unjoined {
                    column: some(),
                    side,
                },
                State::UndefinedColumn,
            ),
            (
                SqlError::JoinedTwice {
                    column: some(),
                    side,
                },
                State::AmbiguousColumn,
            ),
        ]);
    }

    #[test]
    fn what_the_system_does_not_tell_is_told_by_its_reason() {
        all([
            (Untold::Value(Wrong::DivisionByZero), State::DivisionByZero),
            (Untold::Elsewhere, State::Unsupported),
        ]);
        let missing = [
            (Missed::Relation, State::UndefinedTable),
            (Missed::Function, State::UndefinedFunction),
            (Missed::Among, State::AmbiguousFunction),
            (Missed::Opening, State::Unreadable),
            (Missed::Closing, State::Unreadable),
            (Missed::Schema, State::NoSchema),
            (Missed::Type, State::NoSetting),
            (Missed::Setting, State::NoSetting),
        ];
        all(missing.map(|(what, state)| (Untold::Missing(what, some()), state)));
    }

    #[test]
    fn a_statement_that_is_wrong_somewhere_is_told_by_its_reason() {
        all([
            (
                SqlError::Position {
                    clause: Clause::OrderBy,
                    position: 2,
                    at: Location::START,
                },
                State::BadPosition,
            ),
            (
                SqlError::Unsorted {
                    at: Location::START,
                },
                State::BadPosition,
            ),
            (
                SqlError::NamedTwice {
                    name: some(),
                    at: Location::START,
                },
                State::DuplicateAlias,
            ),
            (
                SqlError::Misapplied {
                    name: some(),
                    of: some(),
                    at: Location::START,
                },
                State::UndefinedFunction,
            ),
            (SqlError::AssignedTwice(some()), State::Syntax),
        ]);
    }

    #[test]
    fn a_statement_that_means_nothing_is_told_by_its_reason() {
        let planned = || PlannerError::UnsupportedPattern(some());
        all([
            (Unfit::Sql(SqlError::SchemaStatement), State::Syntax),
            (Unfit::Unplanned(planned()), State::Unsupported),
            (Refused::Parameter(some()).into(), State::Protocol),
            (
                Unfit::Spoiling(SqlError::UnknownTable(some())),
                State::UndefinedTable,
            ),
            (Refused::Unbound(some()).into(), State::UndefinedColumn),
            (Refused::Given(some()).into(), State::Generated),
            (Refused::Unsearchable(some()).into(), State::NoSetting),
            (Refused::Wordless(some()).into(), State::NoSetting),
            (Refused::Unsupported(some()).into(), State::Unsupported),
            (Refused::Unlearned(Vec::new()).into(), State::Unsupported),
            (Unfit::Indexing(Vec::new()), State::Within),
            (Unfit::Crowded, State::OutOfMemory),
            (Untold::Elsewhere.into(), State::Unsupported),
        ]);
        all([
            (PlannerError::InvalidStatement(some()), State::Syntax),
            (
                PlannerError::UnsupportedExtension(some()),
                State::Unsupported,
            ),
            (
                PlannerError::UnsupportedStatement(some()),
                State::Unsupported,
            ),
        ]);
        let write = SqlError::ImplicitColumnWrite {
            table: some(),
            column: some(),
        };
        all([
            (
                SqlError::NoTable {
                    name: some(),
                    alias: None,
                    at: None,
                },
                State::UndefinedTable,
            ),
            (SqlError::UnknownTable(some()), State::UndefinedTable),
            (
                SqlError::NoColumns {
                    table: some(),
                    at: None,
                },
                State::UndefinedTable,
            ),
            (
                SqlError::AmbiguousColumn {
                    column: some(),
                    at: None,
                },
                State::AmbiguousColumn,
            ),
            (SqlError::AmbiguousName(some()), State::AmbiguousColumn),
            (SqlError::DuplicateTable(some()), State::DuplicateAlias),
            (SqlError::TableExists(some()), State::DuplicateTable),
            (SqlError::DuplicateColumn(some()), State::DuplicateColumn),
            (
                SqlError::RedeclaredColumn {
                    column: some(),
                    at: None,
                },
                State::DuplicateColumn,
            ),
            (SqlError::ImplicitColumn(some()), State::DuplicateColumn),
            (write, State::Generated),
            (SqlError::MissingEndpoint(some()), State::NullValue),
            (SqlError::UndirectedEdgeTable(some()), State::WrongObject),
            (SqlError::NotLabel(some()), State::WrongObject),
            (SqlError::Number(some()), State::OutOfRange),
            (
                SqlError::UngroupedColumn {
                    column: some(),
                    at: None,
                },
                State::Ungrouped,
            ),
            (SqlError::Grouping, State::Ungrouped),
            (SqlError::NoCondition(some()), State::NoSetting),
            (SqlError::NoSchema(None), State::NoSchema),
            (SqlError::LabelTwice(some()), State::Unique),
            (SqlError::Plan(planned()), State::Unsupported),
            (SqlError::SchemaStatement, State::Syntax),
            (SqlError::Ties, State::Syntax),
            (SqlError::TooManyTables { most: 1 }, State::TooDeep),
            (SqlError::TooManyColumns { most: 1 }, State::TooManyColumns),
        ]);
    }

    #[test]
    fn what_goes_wrong_at_a_place_is_told_by_its_reason() {
        let at = Location::START;
        let window = |why| SqlError::Window { at, why };
        all([
            (SqlError::NoWindow { name: some(), at }, State::NoSetting),
            (SqlError::NoType { name: some(), at }, State::NoSetting),
            (window(Miswindow::NoOver(some())), State::WrongObject),
            (window(Miswindow::NoFunction(some())), State::WrongObject),
            (window(Miswindow::Summed), State::Ungrouped),
            (window(Miswindow::Nested), State::Window),
            (
                SqlError::Varying {
                    place: Position::Limit,
                    at,
                },
                State::BadPosition,
            ),
            (
                SqlError::Unreadable {
                    what: Unreadable::Subquery,
                    place: Position::Check,
                    at,
                },
                State::Unsupported,
            ),
            (
                SqlError::Unmade {
                    among: Among::Case,
                    of: some(),
                    target: some(),
                    at: None,
                },
                State::Uncastable,
            ),
            (
                SqlError::Misdefaulted {
                    column: some(),
                    declared: some(),
                    of: some(),
                },
                State::Mistyped,
            ),
            (
                SqlError::ManyKeys { table: some(), at },
                State::InvalidTable,
            ),
        ]);
    }

    #[test]
    fn what_a_function_is_wrong_in_is_told_by_its_reason() {
        let at = Location::START;
        let routine = |why| SqlError::Routine { at, why };
        let (name, of) = (some(), some());
        all([
            (
                SqlError::Overloaded { name, of, at },
                State::AmbiguousFunction,
            ),
            (
                SqlError::NoParameter { name: some(), at },
                State::NoParameter,
            ),
            (routine(Misroutine::Twice), State::Syntax),
            (routine(Misroutine::NoVariable(some())), State::Syntax),
            (routine(Misroutine::NoDestination), State::Syntax),
            (routine(Misroutine::Redeclared(some())), State::Syntax),
            (routine(Misroutine::NoLoop("exit")), State::Syntax),
            (routine(Misroutine::NoRow), State::Syntax),
            (routine(Misroutine::NoLabel(some())), State::Syntax),
            (routine(Misroutine::NoTurns(some())), State::Syntax),
            (
                routine(Misroutine::EndLabel {
                    label: None,
                    said: some(),
                }),
                State::Syntax,
            ),
            (routine(Misroutine::Constant(some())), State::Constant),
            (routine(Misroutine::Unset(some())), State::NoValue),
            (routine(Misroutine::Inline), State::InvalidFunction),
            (routine(Misroutine::Language(some())), State::NoSetting),
            (routine(Misroutine::NoBody), State::InvalidFunction),
            (routine(Misroutine::NoLanguage), State::InvalidFunction),
            (routine(Misroutine::Named(some())), State::InvalidFunction),
            (routine(Misroutine::Needed), State::InvalidFunction),
            (
                routine(Misroutine::Defaulted {
                    declared: some(),
                    of: some(),
                }),
                State::Mistyped,
            ),
            (
                routine(Misroutine::Returned {
                    declared: some(),
                    of: None,
                }),
                State::InvalidFunction,
            ),
            (
                routine(Misroutine::Row {
                    declared: some(),
                    why: Misrow::Few,
                }),
                State::InvalidFunction,
            ),
        ]);
    }

    #[test]
    fn a_trigger_is_told_by_its_reason() {
        let at = Location::START;
        let trigger = |why| SqlError::Trigger { at, why };
        let (event, record) = (TriggerEvent::Delete, Version::New);
        let field = some();
        all([
            (trigger(Mistrigger::Twice), State::Syntax),
            (trigger(Mistrigger::Called), State::Unsupported),
            (trigger(Mistrigger::NoRowNamed), State::Unsupported),
            (trigger(Mistrigger::TableOfSeveral), State::Unsupported),
            (trigger(Mistrigger::TableOfColumns), State::Unsupported),
            (trigger(Mistrigger::TablesAlike), State::InvalidObject),
            (trigger(Mistrigger::OnView(some())), State::WrongObject),
            (trigger(Mistrigger::Query), State::InvalidFunction),
            (trigger(Mistrigger::Takes), State::InvalidFunction),
            (
                trigger(Mistrigger::NoField { record, field }),
                State::UndefinedColumn,
            ),
            (trigger(Mistrigger::Other(some())), State::InvalidObject),
            (
                trigger(Mistrigger::Absent { event, record }),
                State::InvalidObject,
            ),
        ]);
    }

    #[test]
    fn a_change_to_a_table_is_told_by_its_reason() {
        let name = || Name::new("some").unwrap();
        all([
            (Undeclared::Exists(name()), State::DuplicateTable),
            (Undeclared::Missing(name()), State::UndefinedTable),
            (Undeclared::ColumnExists(name()), State::DuplicateColumn),
            (Undeclared::NoColumn(name()), State::UndefinedColumn),
            (Undeclared::Kept(name()), State::Depended),
            (Undeclared::Needed(name()), State::Depended),
            (Undeclared::Occupied(name()), State::Depended),
            (Undeclared::Computing(name()), State::Depended),
            (Undeclared::Busy(name()), State::Busy),
            (Undeclared::KeyExists(name()), State::DuplicateObject),
            (Undeclared::TypeExists(name()), State::DuplicateObject),
            (Undeclared::LabelExists("a".into()), State::DuplicateObject),
            (Undeclared::NoType(name()), State::NoSetting),
            (Undeclared::SchemaExists(name()), State::DuplicateSchema),
            (Undeclared::Unhoused(name(), name()), State::DuplicateSchema),
            (Undeclared::NoSchema(name()), State::NoSchema),
            (Undeclared::Housing(name(), name()), State::Depended),
            (Undeclared::Unnamed(name()), State::TooLongName),
            (Undeclared::NoLabel("a".into()), State::BadSetting),
            (Undeclared::NoKey(name()), State::NoSetting),
            (Undeclared::Keyed(name()), State::InvalidTable),
            (Undeclared::Nullable(name()), State::InvalidTable),
            (Undeclared::Laid(name()), State::Unsupported),
            (Undeclared::Foreign(1), State::WrongObject),
            (Undeclared::ViewExists(name()), State::DuplicateTable),
            (Undeclared::IndexExists(name()), State::DuplicateTable),
            (Undeclared::NoView(name()), State::UndefinedTable),
            (Undeclared::Viewed(name()), State::Depended),
            (Undeclared::NoQuery(name()), State::WrongObject),
            (Undeclared::Queried(name()), State::WrongObject),
            (Undeclared::Reshaped(name()), State::InvalidTable),
            (Undeclared::Endless(name()), State::Recursion),
            (Undeclared::Uncallable(name()), State::UndefinedFunction),
            (Undeclared::Several(name()), State::AmbiguousFunction),
        ]);
        let missing = Uncataloged::Undeclared(Undeclared::Missing(name()));
        all([(Unanswered::Catalog(missing), State::UndefinedTable)]);
    }

    #[test]
    fn a_change_to_an_index_is_told_by_its_reason() {
        let name = || Name::new("some").unwrap();
        all([
            (Unindexed::Named(name()), State::DuplicateTable),
            (Unindexed::Untimely(name()), State::Busy),
            (Unindexed::Full, State::Unsupported),
        ]);
    }

    #[test]
    fn what_fails_as_it_runs_is_told_by_its_reason() {
        let aggregate = |why| Fault::Aggregate(why);
        all([
            (Fault::Value(Wrong::DivisionByZero), State::DivisionByZero),
            (
                aggregate(AggregateError::Arithmetic(Wrong::NumericOverflow)),
                State::OutOfRange,
            ),
            (
                aggregate(AggregateError::FractionNotFinite),
                State::OutOfRange,
            ),
            (
                aggregate(AggregateError::FractionOutOfRange),
                State::OutOfRange,
            ),
            (aggregate(AggregateError::TooManyRows), State::OutOfRange),
            (aggregate(AggregateError::NotNumeric), State::Mistyped),
            (Fault::Window(WindowError::Offset), State::Frame),
            (Fault::Window(WindowError::Range), State::Frame),
            (Fault::Window(WindowError::Buckets), State::Parts),
            (Fault::Window(WindowError::Nth), State::Place),
            (Fault::Window(WindowError::Shift), State::Mistyped),
            (Fault::Window(WindowError::TooMany), State::TooLarge),
            (Fault::NotACount, State::BadSetting),
            (Fault::Weightless, State::BadSetting),
            (Fault::Costless, State::BadSetting),
            (Fault::Shareless, State::BadSetting),
            (Fault::Negative(Bounding::Limit), State::Limit),
            (Fault::Negative(Bounding::Offset), State::Offset),
            (Fault::Untellable(Untellable::Channel), State::BadSetting),
            (Fault::HasEdges, State::ForeignKey),
            (Fault::NoEnd, State::ForeignKey),
            (Fault::NoRow, State::ForeignKey),
            (Fault::Taken(None), State::Unique),
            (Fault::Crowded, State::OutOfMemory),
            (Fault::TooDeep, State::TooDeep),
            (Fault::Endless(1), State::TooLarge),
            (Fault::Shared, State::Depended),
            (Fault::Unwitting, State::Forbidden),
            (Fault::Unfitting, State::Unfitting),
            (Fault::Clash, State::DuplicateColumn),
            (Fault::Twice, State::Twice),
            (Fault::NoMatch, State::NullValue),
            (Fault::Domain("d".to_owned(), None), State::NullValue),
            (
                Fault::Domain("d".to_owned(), Some(String::new())),
                State::Check,
            ),
            (Fault::NoId, State::Unsupported),
            (Fault::EdgeLabels, State::Unsupported),
            (Fault::EdgeProperties, State::Unsupported),
            (Fault::NotAList, State::Mistyped),
        ]);
        for (why, state) in [
            (Wrong::DivisionByZero, State::DivisionByZero),
            (Wrong::MoreThanOne, State::Twice),
            (Wrong::Repeated, State::Twice),
            (Wrong::NumericOverflow, State::OutOfRange),
            (Wrong::NumericPrecisionOverflow, State::OutOfRange),
            (Wrong::NonFiniteNumeric, State::OutOfRange),
            (Wrong::InvalidValue, State::Mistyped),
            (Wrong::IncomparableValues, State::Mistyped),
            (Wrong::UnsupportedNumericConversion, State::Mistyped),
        ] {
            assert_eq!(State::from(&why), state, "{why:?}");
        }
        let property = PropertyId::new(1);
        for (why, state) in [
            (Why::Null(property), State::NullValue),
            (Why::Undeclared(property), State::UndefinedColumn),
            (Why::Fixed(property), State::Generated),
            (Why::Kept, State::WrongObject),
            (Why::Ends, State::ForeignKey),
            (Why::Leaving, State::ForeignKey),
            (Why::Unmet(0), State::Check),
            (Why::Unlabelled(property), State::Unreadable),
            (Why::Value(property, NotStored::Null), State::NullValue),
            (
                Why::Value(property, NotStored::OutOfRange),
                State::OutOfRange,
            ),
            (Why::Value(property, NotStored::TooLong), State::TooLong),
            (Why::Value(property, NotStored::Mistyped), State::Mistyped),
        ] {
            assert_eq!(State::from(why), state, "{why:?}");
        }
    }
}
