//! Why something was not done, as `PostgreSQL` says it: a state of five
//! letters that programs go by, and words for people.

use leaph_sql::SqlError;
use oleaph_gql::Unfit;
use oleaph_query::{Broken, Fault, Unanswered};

mod blame;
mod states;

use self::blame::Blame;

/// What came of something, by its `SQLSTATE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum State {
    /// Bytes that are no message, or a message out of place.
    Protocol,
    /// What there is not, or not yet.
    Unsupported,
    Syntax,
    UndefinedTable,
    UndefinedColumn,
    UndefinedFunction,
    AmbiguousColumn,
    Ungrouped,
    DuplicateTable,
    /// A constraint of a name that the table has one of.
    DuplicateObject,
    /// What no table is declared like.
    InvalidTable,
    /// Two tables of one query with one name.
    DuplicateAlias,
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
    /// A value of another type than is wanted.
    Mistyped,
    /// A text that says no value of its type.
    Unreadable,
    /// A text that says no date, time or interval.
    UnreadableTime,
    /// Rows of a `COPY` that are none.
    Miscopied,
    OutOfRange,
    TooLong,
    DivisionByZero,
    /// Arrays within an array that are not as long as each other.
    Uneven,
    /// No reach that a frame of rows has.
    Frame,
    /// Parts that no rows are told into.
    Parts,
    /// A place that no row has.
    Place,
    NullValue,
    /// Nothing, where a text is to say what to do.
    NoValue,
    /// An edge whose ends it may not go between, or that would lose one.
    ForeignKey,
    /// A row that does not meet a condition of its table.
    Check,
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
    ReadOnly,
    NoTransaction,
    /// It is too late in the transaction, or there is one already.
    Within,
    NoSavepoint,
    NoStatement,
    DuplicateStatement,
    NoPortal,
    DuplicateCursor,
    NoDatabase,
    /// Who the client is, it does not or cannot show here.
    Unauthorized,
    /// What it gave as its password lets nobody in.
    BadPassword,
    /// It may not do that.
    Forbidden,
    NoSchema,
    DuplicateSchema,
    /// A name of more than so many letters.
    TooLongName,
    /// No type, setting, index or constraint of the name.
    NoSetting,
    BadSetting,
    Canceled,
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
    /// Nothing failed, and yet there is something to warn of.
    Warned,
    /// The connection is not what it was.
    Lost,
    Unavailable,
    /// A thing that ought not to happen.
    Internal,
}

impl State {
    /// Its five letters.
    const fn code(self) -> &'static str {
        match self {
            Self::Protocol => "08P01",
            Self::Unsupported => "0A000",
            Self::Syntax => "42601",
            Self::UndefinedTable => "42P01",
            Self::UndefinedColumn => "42703",
            Self::UndefinedFunction => "42883",
            Self::AmbiguousColumn => "42702",
            Self::Ungrouped => "42803",
            Self::DuplicateTable => "42P07",
            Self::Spent => "2200H",
            Self::Unset => "55000",
            Self::DuplicateObject => "42710",
            Self::InvalidTable => "42P16",
            Self::DuplicateAlias => "42712",
            Self::DuplicateColumn => "42701",
            Self::WrongObject => "42809",
            Self::Generated => "428C9",
            Self::BadPosition => "42P10",
            Self::Recursion => "42P19",
            Self::Window => "42P20",
            Self::Depended => "2BP01",
            Self::Unreferred => "42830",
            Self::TooLarge => "54000",
            Self::TooDeep => "54001",
            Self::Mistyped => "42804",
            Self::Unreadable => "22P02",
            Self::UnreadableTime => "22007",
            Self::Miscopied => "22P04",
            Self::OutOfRange => "22003",
            Self::TooLong => "22001",
            Self::DivisionByZero => "22012",
            Self::Uneven => "2202E",
            Self::Frame => "22013",
            Self::Parts => "22014",
            Self::Place => "22016",
            Self::NullValue => "23502",
            Self::NoValue => "22004",
            Self::ForeignKey => "23503",
            Self::Unique => "23505",
            Self::Unfitting => "23000",
            Self::Check => "23514",
            Self::Twice => "21000",
            Self::Contended => "40001",
            Self::Unknown => "40003",
            Self::Failed => "25P02",
            Self::ReadOnly => "25006",
            Self::NoTransaction => "25P01",
            Self::Within => "25001",
            Self::NoSavepoint => "3B001",
            Self::NoStatement => "26000",
            Self::DuplicateStatement => "42P05",
            Self::NoPortal => "34000",
            Self::DuplicateCursor => "42P03",
            Self::NoDatabase => "3D000",
            Self::Unauthorized => "28000",
            Self::BadPassword => "28P01",
            Self::Forbidden => "42501",
            Self::NoSchema => "3F000",
            Self::DuplicateSchema => "42P06",
            Self::TooLongName => "42622",
            Self::NoSetting => "42704",
            Self::BadSetting => "22023",
            Self::Canceled => "57014",
            Self::Busy => "55006",
            Self::NoLock => "55P03",
            Self::Deadlock => "40P01",
            Self::Raised => "P0001",
            Self::Warned => "01000",
            Self::Lost => "57P01",
            Self::Unavailable => "57P03",
            Self::Internal => "XX000",
        }
    }
}

/// How bad it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Severity {
    /// The statement was not run.
    Error,
    /// The connection ends.
    Fatal,
    /// It was run, though it may not do what is wanted.
    Warning,
    /// The same, and nothing to worry about.
    Notice,
    /// The same, which was asked for.
    Info,
}

/// Why something was not done, or what there is to say of what was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Refusal {
    severity: Severity,
    state: State,
    said: String,
    /// Where it was, if there is more to say of that than which statement.
    place: Option<String>,
    /// What of a table it is about, each by the letter that a client knows it
    /// by.
    blamed: Vec<(u8, String)>,
}

impl Refusal {
    /// It was not done, and `state` and `said` say why.
    pub(crate) fn new(state: State, said: impl Into<String>) -> Self {
        Self {
            severity: Severity::Error,
            state,
            said: said.into(),
            place: None,
            blamed: Vec::new(),
        }
    }

    /// Whether the pass that a client showed did not hold.
    pub(crate) fn is_of_pass(&self) -> bool {
        self.state == State::BadPassword
    }

    /// It, where something at `place` is why.
    pub(crate) fn at(self, place: String) -> Self {
        Self {
            place: Some(place),
            ..self
        }
    }

    /// It, where the connection ends with it.
    pub(crate) fn fatal(self) -> Self {
        Self {
            severity: Severity::Fatal,
            ..self
        }
    }

    /// It, where something else goes on without what was not done.
    pub(crate) fn into_warning(self) -> Self {
        Self {
            severity: Severity::Warning,
            ..self
        }
    }

    /// What there is to say of something that was done.
    pub(crate) fn notice(said: impl Into<String>) -> Self {
        Self {
            severity: Severity::Notice,
            ..Self::new(State::Unsupported, said)
        }
    }

    /// The same, where it is what the client wants to know.
    pub(crate) fn info(said: impl Into<String>) -> Self {
        Self {
            severity: Severity::Info,
            ..Self::notice(said)
        }
    }

    /// The same of what does nothing, by `state`.
    pub(crate) fn warning(state: State, said: impl Into<String>) -> Self {
        Self {
            severity: Severity::Warning,
            ..Self::new(state, said)
        }
    }

    /// The five letters of why.
    pub(crate) const fn code(&self) -> &'static str {
        self.state.code()
    }

    /// Its fields, each by the letter that a client knows it by.
    pub(crate) fn fields(&self) -> Vec<(u8, String)> {
        let severity = match self.severity {
            Severity::Error => "ERROR",
            Severity::Fatal => "FATAL",
            Severity::Warning => "WARNING",
            Severity::Notice => "NOTICE",
            Severity::Info => "INFO",
        };
        let code = match self.severity {
            // One of success.
            Severity::Notice | Severity::Info => "00000",
            Severity::Error | Severity::Fatal | Severity::Warning => self.state.code(),
        };
        let mut fields = vec![
            (b'S', severity.to_owned()),
            (b'V', severity.to_owned()),
            (b'C', code.to_owned()),
            (b'M', self.said.clone()),
        ];
        let blamed = self.blamed.iter();
        fields.extend(blamed.map(|(letter, said)| (*letter, said.clone())));
        let place = self.place.iter();
        fields.extend(place.map(|place| (b'W', place.clone())));
        fields
    }
}

impl From<Unanswered> for Refusal {
    fn from(why: Unanswered) -> Self {
        let state = State::from(&why);
        let blame = if let Unanswered::Taken(about) = &why {
            Blame::taken(about)
        } else if let Unanswered::Breach { why, about, .. } = &why {
            Blame::breach(*why, about)
        } else if let Unanswered::Broken(Broken::Fault(Fault::Domain(domain, rule))) = &why {
            Blame::outside(domain, rule.as_deref())
        } else {
            return Self::new(state, why.to_string());
        };
        Self {
            blamed: blame.fields,
            ..Self::new(state, blame.said.unwrap_or_else(|| why.to_string()))
        }
    }
}

impl From<SqlError> for Refusal {
    fn from(why: SqlError) -> Self {
        Self::new(State::from(&why), why.to_string())
    }
}

impl From<Unfit> for Refusal {
    fn from(why: Unfit) -> Self {
        Self::new(State::from(&why), why.to_string())
    }
}

#[cfg(test)]
mod tests {
    use leaph_gql::Value;
    use oleaph_client::Error as Failure;
    use oleaph_query::{Broken, Error as Uncataloged, Fault, Unanswered, Unindexed};
    use oleaph_shard::SpaceId;

    use super::{Refusal, State};

    #[test]
    fn what_no_statement_comes_to_has_a_state_too() {
        let index = Unanswered::Catalog(Uncataloged::Unindexed(Unindexed::Full));
        assert_eq!(State::from(&index), State::Unsupported);
        let bytes = Value::from_binary_bytes(&[]).unwrap_err();
        let fault = Unanswered::Broken(Broken::Fault(Fault::Malformed(bytes)));
        assert_eq!(State::from(&fault), State::Internal);
        let nowhere = Unanswered::from(Broken::Unread(Failure::Unmapped(SpaceId::DEFAULT)));
        assert_eq!(State::from(&nowhere), State::NoDatabase);
    }

    #[test]
    fn a_client_is_told_how_bad_it_is() {
        let error = Refusal::new(State::Within, "said");
        for (refusal, severity, code) in [
            (error.clone(), "ERROR", "25001"),
            (error.clone().fatal(), "FATAL", "25001"),
            (error.into_warning(), "WARNING", "25001"),
            (Refusal::warning(State::Within, "said"), "WARNING", "25001"),
            (Refusal::notice("said"), "NOTICE", "00000"),
        ] {
            let fields = [
                (b'S', severity),
                (b'V', severity),
                (b'C', code),
                (b'M', "said"),
            ];
            let fields = fields.map(|(letter, said)| (letter, said.to_owned()));
            assert_eq!(refusal.fields(), fields);
        }
    }
}
