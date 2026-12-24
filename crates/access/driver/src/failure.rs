//! What went wrong, by the code the languages tell errors apart by.

use std::fmt;
use std::io;
use std::str::Utf8Error;

use leaph_gql::value::ValueBinaryError;
use oleaph_client::Error as ClientError;
use oleaph_codec::DecodeError;
use oleaph_graph::{Failure as Unapplied, Refusal, TooMany};
use oleaph_join::Error as JoinError;
use oleaph_query::{
    BadName, Broken, Error as CatalogError, Fault, Unanswered, Undeclared, Unindexed, Unnamed, Why,
};
use oleaph_sdk::Error as SdkError;
use oleaph_storage::{Abort, Failure as Held};

/// Declares [`Code`] and how each is spelled, once.
macro_rules! codes {
    ($($(#[$doc:meta])* $name:ident = $text:literal,)*) => {
        /// The kinds of failure: `Code` in `napi/ts/error.ts` and the
        /// classes of `python/oleaph/errors.py` list the same.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub(crate) enum Code {
            $($(#[$doc])* $name,)*
        }

        impl Code {
            /// As the languages spell it.
            const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$name => $text,)*
                }
            }

            /// Every code.
            #[cfg(test)]
            const ALL: &[Self] = &[$(Self::$name,)*];
        }
    };
}

codes! {
    /// What was asked for makes no sense: an address or a name that does
    /// not read, a charter that leads nowhere, or a query that is not valid
    /// or not supported.
    InvalidArgument = "invalid-argument",
    /// The client was closed.
    Closed = "closed",
    /// A file could not be read or written, or no socket opened.
    Io = "io",
    /// No node, or no leader of the shard, answered in time.
    Unavailable = "unavailable",
    /// The cluster has no such namespace.
    NamespaceNotFound = "namespace-not-found",
    /// The namespace is Byzantine fault tolerant, and no charter given
    /// leads to it.
    MissingCharter = "missing-charter",
    /// An insert found its key taken, or a label its name or its number.
    AlreadyExists = "already-exists",
    /// A counter does not hold an integer.
    NotAnInteger = "not-an-integer",
    /// A sum would leave its bounds, or not fit in 64 bits.
    OutOfRange = "out-of-range",
    /// Another write came first: what was read changed before the write
    /// came, or other writes came before it every time it was tried.
    Conflict = "conflict",
    /// The keys lie on several shards, and must lie on one.
    CrossShard = "cross-shard",
    /// A node of the graph is not there.
    NodeNotFound = "node-not-found",
    /// A property, or the edges of a label, hold values of another type.
    TypeMismatch = "type-mismatch",
    /// It would leave a row or an edge that is not as its table declares:
    /// without a value that it needs, with a column that there is not, or
    /// between nodes that it may not go between.
    ConstraintViolation = "constraint-violation",
    /// The part of the graph a node lies in, or the node, holds no more.
    LimitExceeded = "limit-exceeded",
    /// A shard no longer knows what it held at a snapshot's moment: a new
    /// snapshot may do.
    SnapshotExpired = "snapshot-expired",
    /// A query failed over the values it found, or came to too many rows,
    /// or read too much to change anything.
    QueryFailed = "query-failed",
    /// The write may or may not have applied.
    UnknownResult = "unknown-result",
    /// The query's changes are made, and what it answers was lost.
    ResultLost = "result-lost",
    /// The shard refused, as it does a client that may not write.
    Rejected = "rejected",
    /// The shard failed, or answered what it should not.
    Internal = "internal",
}

/// Why a call failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    code: Code,
    message: String,
}

impl Failure {
    /// A failure of kind `code`, which `why` explains to a person.
    pub(crate) fn new(code: Code, why: &impl fmt::Display) -> Self {
        Self {
            code,
            message: why.to_string(),
        }
    }

    /// Its kind, as every language spells it.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        self.code.as_str()
    }

    /// What explains it to a person.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl From<ClientError> for Failure {
    fn from(error: ClientError) -> Self {
        let code = match &error {
            ClientError::Outdated
            | ClientError::Contended
            | ClientError::Refused(Abort::Watched(_)) => Code::Conflict,
            ClientError::Unanswered => Code::Unavailable,
            ClientError::Unmapped(_) => Code::NamespaceNotFound,
            ClientError::Refused(Abort::Failed(held)) => match held {
                Held::Taken(_) => Code::AlreadyExists,
                Held::NotInteger(_) => Code::NotAnInteger,
                Held::Overflow(_) | Held::OutOfBounds(_) => Code::OutOfRange,
                Held::NotANumber(_) | _ => Code::Rejected,
            },
            ClientError::Refused(_) => Code::Rejected,
            ClientError::Uncertain => Code::UnknownResult,
            ClientError::Scattered => Code::CrossShard,
            ClientError::Unsettled(_) => Code::SnapshotExpired,
            ClientError::Overread => Code::QueryFailed,
            ClientError::Unjudged
            | ClientError::Recorded(_)
            | ClientError::Unmixed(_)
            | ClientError::Misrouted(_)
            | ClientError::Failed(_)
            | ClientError::Unheld { .. }
            | _ => Code::Internal,
        };
        Self::new(code, &error)
    }
}

impl From<Refusal> for Failure {
    fn from(refusal: Refusal) -> Self {
        let code = match refusal {
            Refusal::Unheld(_) | Refusal::Ghost(_) => Code::NodeNotFound,
            Refusal::ReservedLabel | Refusal::ReservedProperty => Code::InvalidArgument,
            Refusal::Failed { failure, .. } => match failure {
                Unapplied::Missing => Code::NodeNotFound,
                Unapplied::Mistyped => Code::TypeMismatch,
                Unapplied::Full => Code::LimitExceeded,
                Unapplied::Damaged => Code::Internal,
                Unapplied::Declined | _ => Code::Rejected,
            },
            Refusal::Held(_)
            | Refusal::Absent
            | Refusal::Scattered(_)
            | Refusal::Crowded(_)
            | _ => Code::Rejected,
        };
        Self::new(code, &refusal)
    }
}

impl From<TooMany> for Failure {
    fn from(error: TooMany) -> Self {
        Self::new(Code::Internal, &error)
    }
}

impl From<Unanswered> for Failure {
    fn from(unanswered: Unanswered) -> Self {
        let code = match unanswered {
            Unanswered::Catalog(error) => return error.into(),
            Unanswered::Broken(Broken::Unread(error)) => return error.into(),
            Unanswered::Broken(Broken::Graph(refusal)) => return refusal.into(),
            Unanswered::Broken(Broken::Fault(Fault::Taken)) => Code::AlreadyExists,
            Unanswered::Broken(Broken::Fault(_) | Broken::TooMany) => Code::QueryFailed,
            Unanswered::Breach { why, .. } => match why {
                Why::Value(..) => Code::TypeMismatch,
                Why::Null(_) | Why::Undeclared(_) | Why::Ends | Why::Leaving | _ => {
                    Code::ConstraintViolation
                }
            },
            Unanswered::Unfit(_) => Code::InvalidArgument,
            Unanswered::Unheard => Code::ResultLost,
            Unanswered::Broken(_) | _ => Code::Internal,
        };
        Self::new(code, &unanswered)
    }
}

impl From<CatalogError> for Failure {
    fn from(error: CatalogError) -> Self {
        let code = match error {
            CatalogError::Client(error) => return error.into(),
            CatalogError::Unnamed(Unnamed::Taken { .. })
            | CatalogError::Unindexed(Unindexed::Named(_) | Unindexed::Alike(_))
            | CatalogError::Undeclared(Undeclared::Exists(_) | Undeclared::ColumnExists(_)) => {
                Code::AlreadyExists
            }
            CatalogError::Unnamed(Unnamed::Full) | CatalogError::Unindexed(Unindexed::Full) => {
                Code::LimitExceeded
            }
            CatalogError::Unindexed(Unindexed::Untimely(_))
            | CatalogError::Undeclared(Undeclared::Busy(_)) => Code::Conflict,
            CatalogError::Undeclared(Undeclared::Occupied(_) | Undeclared::Needed(_)) => {
                Code::ConstraintViolation
            }
            CatalogError::Unnamed(Unnamed::Reserved(_))
            | CatalogError::Unindexed(_)
            | CatalogError::Undeclared(_) => Code::InvalidArgument,
            CatalogError::Malformed(_) | CatalogError::Encode(_) | _ => Code::Internal,
        };
        Self::new(code, &error)
    }
}

impl From<SdkError> for Failure {
    fn from(error: SdkError) -> Self {
        if let SdkError::Client(error) = error {
            return error.into();
        }
        // Every key and value is bytes here, on one namespace.
        Self::new(Code::Internal, &error)
    }
}

impl From<JoinError> for Failure {
    fn from(error: JoinError) -> Self {
        let code = match &error {
            JoinError::Io(_) | JoinError::Net(_) => Code::Io,
            JoinError::Unreached => Code::Unavailable,
            JoinError::NoNamespace(_) => Code::NamespaceNotFound,
            JoinError::Unanchored(_) => Code::MissingCharter,
            JoinError::Charter(_) | JoinError::Aimless(_) | _ => Code::InvalidArgument,
        };
        Self::new(code, &error)
    }
}

/// A frame does not read.
impl From<DecodeError> for Failure {
    fn from(error: DecodeError) -> Self {
        Self::new(Code::InvalidArgument, &error)
    }
}

/// What was laid out as text is none.
impl From<Utf8Error> for Failure {
    fn from(error: Utf8Error) -> Self {
        Self::new(Code::InvalidArgument, &error)
    }
}

/// A value does not read.
impl From<ValueBinaryError> for Failure {
    fn from(error: ValueBinaryError) -> Self {
        Self::new(Code::InvalidArgument, &error)
    }
}

/// What a label is to be called is no name.
impl From<BadName> for Failure {
    fn from(error: BadName) -> Self {
        Self::new(Code::InvalidArgument, &error)
    }
}

/// An answer is too long to lay out.
impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        Self::new(Code::Internal, &error)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_client::Error as ClientError;
    use oleaph_codec::DecodeError;
    use oleaph_data::PropertyId;
    use oleaph_graph::{Failure as Unapplied, GlobalVertexId, Refusal, Vgp};
    use oleaph_join::Error as JoinError;
    use oleaph_query::{
        Broken, Error as CatalogError, Fault, Name, NotStored, Refused, Unanswered, Undeclared,
        Unfit, Unindexed, Unnamed, Why,
    };
    use oleaph_shard::NamespaceId;
    use oleaph_storage::{Abort, Failure as Held, Unsettled};

    use super::{Code, Failure};

    #[test]
    fn every_language_lists_the_same_codes() {
        let named: Vec<&str> = Code::ALL.iter().map(|code| code.as_str()).collect();
        for (source, before) in [
            (include_str!("../../napi/ts/error.ts"), "| \""),
            (include_str!("../../python/oleaph/errors.py"), "code = \""),
        ] {
            let listed: Vec<&str> = source
                .lines()
                .filter_map(|line| line.trim().strip_prefix(before))
                .filter_map(|rest| rest.split('"').next())
                .collect();
            assert_eq!(listed, named, "each after `{before}`");
        }
    }

    #[test]
    fn what_the_graph_refuses_names_its_kind() {
        let vgp = Vgp::new(1);
        let vertex = GlobalVertexId::from_bits(1).unwrap();
        let failed = |failure| Refusal::Failed { vgp, failure };
        for (refusal, code) in [
            (Refusal::Unheld(vgp), Code::NodeNotFound),
            (Refusal::Ghost(vertex), Code::NodeNotFound),
            (failed(Unapplied::Missing), Code::NodeNotFound),
            (failed(Unapplied::Mistyped), Code::TypeMismatch),
            (failed(Unapplied::Full), Code::LimitExceeded),
            (failed(Unapplied::Damaged), Code::Internal),
            (failed(Unapplied::Declined), Code::Rejected),
            (Refusal::ReservedLabel, Code::InvalidArgument),
            (Refusal::ReservedProperty, Code::InvalidArgument),
            (Refusal::Crowded(vertex), Code::Rejected),
        ] {
            assert_eq!(Failure::from(refusal), Failure::new(code, &refusal));
        }
    }

    #[test]
    fn what_a_query_comes_to_names_its_kind() {
        let client = || ClientError::Unanswered;
        let ages = || Name::new("ages").unwrap();
        let taken = Unnamed::Taken {
            number: 1,
            name: "a".parse().unwrap(),
        };
        let refusal = Refusal::Unheld(Vgp::new(1));
        let property = PropertyId::new(1);
        let breach = |why| Unanswered::Breach {
            why,
            told: "why".to_owned(),
        };
        for (unanswered, code) in [
            (Broken::Unread(client()).into(), Code::Unavailable),
            (Broken::Graph(refusal).into(), Code::NodeNotFound),
            (Broken::Fault(Fault::NotAList).into(), Code::QueryFailed),
            (Broken::Fault(Fault::Taken).into(), Code::AlreadyExists),
            (Broken::TooMany.into(), Code::QueryFailed),
            (breach(Why::Null(property)), Code::ConstraintViolation),
            (breach(Why::Undeclared(property)), Code::ConstraintViolation),
            (breach(Why::Ends), Code::ConstraintViolation),
            (breach(Why::Leaving), Code::ConstraintViolation),
            (
                breach(Why::Value(property, NotStored::Mistyped)),
                Code::TypeMismatch,
            ),
            (Undeclared::Exists(ages()).into(), Code::AlreadyExists),
            (Undeclared::Busy(ages()).into(), Code::Conflict),
            (
                Undeclared::Occupied(ages()).into(),
                Code::ConstraintViolation,
            ),
            (Undeclared::Needed(ages()).into(), Code::ConstraintViolation),
            (Undeclared::Missing(ages()).into(), Code::InvalidArgument),
            (Unindexed::Alike(ages()).into(), Code::AlreadyExists),
            (Unindexed::Full.into(), Code::LimitExceeded),
            (Unindexed::Untimely(ages()).into(), Code::Conflict),
            (Unindexed::Unknown(ages()).into(), Code::InvalidArgument),
            (Broken::Lost.into(), Code::Internal),
            (
                Unfit::Refused(Refused::Unsupported("it".to_owned())).into(),
                Code::InvalidArgument,
            ),
            (CatalogError::Client(client()).into(), Code::Unavailable),
            (CatalogError::Unnamed(taken).into(), Code::AlreadyExists),
            (
                CatalogError::Unnamed(Unnamed::Full).into(),
                Code::LimitExceeded,
            ),
            (Unanswered::Unheard, Code::ResultLost),
            (
                CatalogError::Unnamed(Unnamed::Reserved(9)).into(),
                Code::InvalidArgument,
            ),
            (
                CatalogError::Malformed(DecodeError::Invalid).into(),
                Code::Internal,
            ),
        ] {
            let unanswered: Unanswered = unanswered;
            let what = unanswered.to_string();
            assert_eq!(Failure::from(unanswered).code, code, "{what}");
        }
    }

    #[test]
    fn what_a_client_says_names_its_kind() {
        let key = b"k".to_vec();
        for (error, code) in [
            (ClientError::Unanswered, Code::Unavailable),
            (
                ClientError::Unmapped(NamespaceId::DEFAULT),
                Code::NamespaceNotFound,
            ),
            (ClientError::Outdated, Code::Conflict),
            (ClientError::Uncertain, Code::UnknownResult),
            (ClientError::Contended, Code::Conflict),
            (ClientError::Scattered, Code::CrossShard),
            (ClientError::Overread, Code::QueryFailed),
            (
                ClientError::Unsettled(Unsettled::Forgotten),
                Code::SnapshotExpired,
            ),
            (ClientError::Failed("why".to_owned()), Code::Internal),
            (ClientError::Refused(Abort::Crowded), Code::Rejected),
            (failed(Held::Taken(key.clone())), Code::AlreadyExists),
            (failed(Held::NotInteger(key.clone())), Code::NotAnInteger),
            (failed(Held::Overflow(key.clone())), Code::OutOfRange),
            (failed(Held::OutOfBounds(key.clone())), Code::OutOfRange),
            (failed(Held::NotANumber(key)), Code::Rejected),
        ] {
            let message = error.to_string();
            assert_eq!(Failure::from(error), Failure { code, message });
        }
    }

    fn failed(held: Held) -> ClientError {
        ClientError::Refused(Abort::Failed(held))
    }

    #[test]
    fn what_joining_says_names_its_kind() {
        for (error, code) in [
            (JoinError::Io(std::io::Error::other("why")), Code::Io),
            (JoinError::Unreached, Code::Unavailable),
            (
                JoinError::NoNamespace("a".parse().unwrap()),
                Code::NamespaceNotFound,
            ),
            (
                JoinError::Unanchored("a".parse().unwrap()),
                Code::MissingCharter,
            ),
            (JoinError::Aimless("a".into()), Code::InvalidArgument),
        ] {
            assert_eq!(Failure::from(error).code, code, "{code:?}");
        }
    }
}
