//! What comes of a statement that is not answered, as `PostgreSQL` tells it.

mod reasons;

/// The five letters that a function gave what it raised.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Letters([u8; 5]);

impl Letters {
    /// Those of `said`, if it is five letters.
    pub(crate) fn new(said: &str) -> Option<Self> {
        said.as_bytes().try_into().ok().map(Self)
    }

    /// It as a text.
    fn as_str(&self) -> &str {
        str::from_utf8(&self.0).unwrap_or_default()
    }
}

/// What came of something, by its `SQLSTATE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum State {
    /// Bytes that are no message, or a message out of place.
    Protocol,
    /// What there is not, or not yet.
    Unsupported,
    /// A text that is no statement.
    Syntax,
    /// No table of the name.
    UndefinedTable,
    /// No column of the name.
    UndefinedColumn,
    /// A parameter that the statement is given no value for.
    NoParameter,
    /// No function of the name.
    UndefinedFunction,
    /// A name that several columns have.
    AmbiguousColumn,
    /// A column that is neither grouped by nor put together.
    Ungrouped,
    /// A table of a name that there is.
    DuplicateTable,
    /// A constraint of a name that the table has one of.
    DuplicateObject,
    /// A function is there that takes the same.
    DuplicateFunction,
    /// Several functions are meant alike.
    AmbiguousFunction,
    /// No function can be as that is declared.
    InvalidFunction,
    /// What no table is declared like.
    InvalidTable,
    /// An object that is declared so cannot be.
    InvalidObject,
    /// Two tables of one query with one name.
    DuplicateAlias,
    /// Two columns of one name.
    DuplicateColumn,
    /// A table of another kind than is wanted.
    WrongObject,
    /// A column that the database keeps by itself.
    Generated,
    /// A place in the select list that it does not have, or columns that are
    /// not what is asked of them where they are named.
    BadPosition,
    /// A recursive query that reads itself where it may not.
    Recursion,
    /// What is made of the rows around one, where or of what it may not be.
    Window,
    /// Something else needs it.
    Depended,
    /// Rows are to name some by what is no key of them.
    Unreferred,
    /// More than one query may take.
    TooLarge,
    /// Written deeper than is followed.
    TooDeep,
    /// More columns than a query may have.
    TooManyColumns,
    /// A value of another type than is wanted.
    Mistyped,
    /// A value that is not as it has to be for what is made of it.
    Unusable,
    /// A value of a type that none of the wanted one is made of.
    Uncastable,
    /// A text that says no value of its type.
    Unreadable,
    /// A text that says no date, time or interval.
    UnreadableTime,
    /// A text that says a date or a time that there is none of.
    NoSuchTime,
    /// A text that says an interval that is too long.
    TooLongInterval,
    /// A power or a root that is no number.
    Power,
    /// What has no logarithm.
    Logarithm,
    /// Buckets that no number falls into.
    Buckets,
    /// A part of a text that is shorter than nothing.
    Part,
    /// What takes no letter as it is.
    Escape,
    /// A text that is no regular expression.
    Pattern,
    /// Less than no rows are to come.
    Limit,
    /// Less than no rows are to be left out.
    Offset,
    /// Rows of a `COPY` that are none.
    Miscopied,
    /// A number that its type does not hold.
    OutOfRange,
    /// A text that is longer than its column takes.
    TooLong,
    /// What is divided by zero.
    DivisionByZero,
    /// Arrays within an array that are not as long as each other.
    Uneven,
    /// No reach that a frame of rows has.
    Frame,
    /// Parts that no rows are told into.
    Parts,
    /// A place that no row has.
    Place,
    /// Nothing, where there has to be a value.
    NullValue,
    /// Nothing, where a text is to say what to do.
    NoValue,
    /// A value for what stays as it is.
    Constant,
    /// An edge whose ends it may not go between, or that would lose one.
    ForeignKey,
    /// A row that does not meet a condition of its table.
    Check,
    /// A value that there may be one of, and is.
    Unique,
    /// Something it does not go with, and what that is, is not told.
    Unfitting,
    /// More rows than one where there may be one.
    Twice,
    /// Others came first: the transaction is to be tried again.
    Contended,
    /// What was asked for may have been done.
    Unknown,
    /// The transaction failed before.
    Failed,
    /// A change where nothing may be changed.
    ReadOnly,
    /// There is no transaction.
    NoTransaction,
    /// It is too late in the transaction, or there is one already.
    Within,
    /// No savepoint of the name.
    NoSavepoint,
    /// No prepared statement of the name.
    NoStatement,
    /// A prepared statement of a name that there is.
    DuplicateStatement,
    /// No portal of the name.
    NoPortal,
    /// A cursor of a name that there is.
    DuplicateCursor,
    /// No space of the name.
    NoDatabase,
    /// Who the client is, it does not or cannot show here.
    Unauthorized,
    /// What it gave as its password lets nobody in.
    BadPassword,
    /// It may not do that.
    Forbidden,
    /// No schema of the name.
    NoSchema,
    /// A schema of a name that there is.
    DuplicateSchema,
    /// A name of more than so many letters.
    TooLongName,
    /// A name that is none of what it is to name.
    BadName,
    /// No type, setting, index or constraint of the name.
    NoSetting,
    /// A setting that is not to have the value.
    BadSetting,
    /// Whoever asked, or its time, had it stop.
    Canceled,
    /// A transaction took longer than it may.
    LongTransaction,
    /// Nobody went on with a transaction for longer than they may.
    IdleTransaction,
    /// Nobody asked for anything for longer than they may.
    IdleSession,
    /// Something is in the way that is to go.
    Busy,
    /// A sequence gave all of its numbers.
    Spent,
    /// The connection had no number of a sequence yet.
    Unset,
    /// Others hold a lock, and went on doing so.
    NoLock,
    /// Several wait for each other.
    Deadlock,
    /// `RAISE` said so.
    Raised,
    /// It said so with letters of its own.
    Said(Letters),
    /// Nothing failed, and yet there is something to warn of.
    Warned,
    /// The connection is not what it was.
    Lost,
    /// There is no room for more in memory.
    OutOfMemory,
    /// The shards do not answer now.
    Unavailable,
    /// A thing that ought not to happen.
    Internal,
}

impl State {
    /// Those of an operator or a function of values that there is no value of.
    const OF_VALUES: [Self; 25] = [
        Self::DivisionByZero,
        Self::OutOfRange,
        Self::Unreadable,
        Self::UnreadableTime,
        Self::NoSuchTime,
        Self::TooLongInterval,
        Self::Syntax,
        Self::Mistyped,
        Self::Uncastable,
        Self::UndefinedFunction,
        Self::Unsupported,
        Self::BadSetting,
        Self::NoSetting,
        Self::TooLarge,
        Self::NoValue,
        Self::NullValue,
        Self::Check,
        Self::Twice,
        Self::Power,
        Self::Logarithm,
        Self::Buckets,
        Self::Part,
        Self::Escape,
        Self::Pattern,
        Self::Unusable,
    ];

    /// Its five letters.
    #[must_use]
    pub fn code(&self) -> &str {
        if let Self::Said(letters) = self {
            return letters.as_str();
        }
        self.told().get(..5).unwrap_or_default()
    }

    /// Its five letters and its name, as `PostgreSQL` has them. They tell
    /// nothing of the values that it is of.
    pub(crate) const fn told(self) -> &'static str {
        match self {
            Self::Protocol => "08P01 protocol_violation",
            Self::Unsupported => "0A000 feature_not_supported",
            Self::Syntax => "42601 syntax_error",
            Self::UndefinedTable => "42P01 undefined_table",
            Self::UndefinedColumn => "42703 undefined_column",
            Self::NoParameter => "42P02 undefined_parameter",
            Self::UndefinedFunction => "42883 undefined_function",
            Self::AmbiguousColumn => "42702 ambiguous_column",
            Self::Ungrouped => "42803 grouping_error",
            Self::DuplicateTable => "42P07 duplicate_table",
            Self::Spent => "2200H sequence_generator_limit_exceeded",
            Self::OutOfMemory => "53200 out_of_memory",
            Self::Unset => "55000 object_not_in_prerequisite_state",
            Self::DuplicateObject => "42710 duplicate_object",
            Self::DuplicateFunction => "42723 duplicate_function",
            Self::AmbiguousFunction => "42725 ambiguous_function",
            Self::InvalidFunction => "42P13 invalid_function_definition",
            Self::InvalidTable => "42P16 invalid_table_definition",
            Self::InvalidObject => "42P17 invalid_object_definition",
            Self::DuplicateAlias => "42712 duplicate_alias",
            Self::DuplicateColumn => "42701 duplicate_column",
            Self::WrongObject => "42809 wrong_object_type",
            Self::Generated => "428C9 generated_always",
            Self::BadPosition => "42P10 invalid_column_reference",
            Self::Recursion => "42P19 invalid_recursion",
            Self::Window => "42P20 windowing_error",
            Self::Depended => "2BP01 dependent_objects_still_exist",
            Self::Unreferred => "42830 invalid_foreign_key",
            Self::TooLarge => "54000 program_limit_exceeded",
            Self::TooDeep => "54001 statement_too_complex",
            Self::TooManyColumns => "54011 too_many_columns",
            Self::Mistyped => "42804 datatype_mismatch",
            Self::Unusable => "22000 data_exception",
            Self::Uncastable => "42846 cannot_coerce",
            Self::Unreadable => "22P02 invalid_text_representation",
            Self::UnreadableTime => "22007 invalid_datetime_format",
            Self::NoSuchTime => "22008 datetime_field_overflow",
            Self::TooLongInterval => "22015 interval_field_overflow",
            Self::Power => "2201F invalid_argument_for_power_function",
            Self::Logarithm => "2201E invalid_argument_for_logarithm",
            Self::Buckets => "2201G invalid_argument_for_width_bucket_function",
            Self::Part => "22011 substring_error",
            Self::Escape => "22025 invalid_escape_sequence",
            Self::Pattern => "2201B invalid_regular_expression",
            Self::Limit => "2201W invalid_row_count_in_limit_clause",
            Self::Offset => "2201X invalid_row_count_in_result_offset_clause",
            Self::Miscopied => "22P04 bad_copy_file_format",
            Self::OutOfRange => "22003 numeric_value_out_of_range",
            Self::TooLong => "22001 string_data_right_truncation",
            Self::DivisionByZero => "22012 division_by_zero",
            Self::Uneven => "2202E array_subscript_error",
            Self::Frame => "22013 invalid_preceding_or_following_size",
            Self::Parts => "22014 invalid_argument_for_ntile_function",
            Self::Place => "22016 invalid_argument_for_nth_value_function",
            Self::NullValue => "23502 not_null_violation",
            Self::NoValue => "22004 null_value_not_allowed",
            Self::Constant => "22005 error_in_assignment",
            Self::ForeignKey => "23503 foreign_key_violation",
            Self::Unique => "23505 unique_violation",
            Self::Unfitting => "23000 integrity_constraint_violation",
            Self::Check => "23514 check_violation",
            Self::Twice => "21000 cardinality_violation",
            Self::Contended => "40001 serialization_failure",
            Self::Unknown => "40003 statement_completion_unknown",
            Self::Failed => "25P02 in_failed_sql_transaction",
            Self::IdleTransaction => "25P03 idle_in_transaction_session_timeout",
            Self::LongTransaction => "25P04 transaction_timeout",
            Self::ReadOnly => "25006 read_only_sql_transaction",
            Self::NoTransaction => "25P01 no_active_sql_transaction",
            Self::Within => "25001 active_sql_transaction",
            Self::NoSavepoint => "3B001 invalid_savepoint_specification",
            Self::NoStatement => "26000 invalid_sql_statement_name",
            Self::DuplicateStatement => "42P05 duplicate_prepared_statement",
            Self::NoPortal => "34000 invalid_cursor_name",
            Self::DuplicateCursor => "42P03 duplicate_cursor",
            Self::NoDatabase => "3D000 invalid_catalog_name",
            Self::Unauthorized => "28000 invalid_authorization_specification",
            Self::BadPassword => "28P01 invalid_password",
            Self::Forbidden => "42501 insufficient_privilege",
            Self::NoSchema => "3F000 invalid_schema_name",
            Self::DuplicateSchema => "42P06 duplicate_schema",
            Self::TooLongName => "42622 name_too_long",
            Self::BadName => "42602 invalid_name",
            Self::NoSetting => "42704 undefined_object",
            Self::BadSetting => "22023 invalid_parameter_value",
            Self::Canceled => "57014 query_canceled",
            Self::Busy => "55006 object_in_use",
            Self::NoLock => "55P03 lock_not_available",
            Self::Deadlock => "40P01 deadlock_detected",
            Self::Raised | Self::Said(_) => "P0001 raise_exception",
            Self::Warned => "01000 warning",
            Self::Lost => "57P01 admin_shutdown",
            Self::IdleSession => "57P05 idle_session_timeout",
            Self::Unavailable => "57P03 cannot_connect_now",
            Self::Internal => "XX000 internal_error",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Letters, State};

    #[test]
    fn a_state_has_five_letters_and_a_name() {
        assert_eq!(State::Unique.told(), "23505 unique_violation");
        assert_eq!(State::Unique.code(), "23505");
    }

    #[test]
    fn what_is_raised_may_have_letters_of_its_own() {
        let own = Letters::new("AB123").map(State::Said).unwrap();
        assert_eq!((own.code(), own.told()), ("AB123", "P0001 raise_exception"));
        assert_eq!(["AB12", "AB1234"].map(Letters::new), [None, None]);
    }
}
