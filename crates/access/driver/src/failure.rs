//! What went wrong, by the code the languages tell errors apart by.

use std::fmt;
use std::io;
use std::str::Utf8Error;

use leaph_gql::value::ValueBinaryError;
use oleaph_client::Error as ClientError;
use oleaph_codec::DecodeError;
use oleaph_graph::{Failure as Unapplied, Refusal, TooMany};
use oleaph_join::Error as JoinError;
use oleaph_query::{BadName, Broken, Error as CatalogError, Unanswered, Unindexed, Unnamed};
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
    Invalid = "invalid",
    /// The client was closed.
    Closed = "closed",
    /// A file could not be read or written, or no socket opened.
    Io = "io",
    /// No node, or no leader of the shard, answered in time.
    Unanswered = "unanswered",
    /// The cluster has no such namespace.
    NoNamespace = "no-namespace",
    /// The namespace is Byzantine fault tolerant, and no charter given
    /// leads to it.
    Unanchored = "unanchored",
    /// An insert found its key taken, or a label its name or its number.
    Taken = "taken",
    /// A counter does not hold an integer.
    NotAnInteger = "not-an-integer",
    /// A sum would not fit in 64 bits.
    Overflow = "overflow",
    /// A sum would leave its bounds.
    OutOfBounds = "out-of-bounds",
    /// What was read changed before the write came.
    Outdated = "outdated",
    /// Other writes came first, every time it was tried.
    Contended = "contended",
    /// The keys lie on several shards, and must lie on one.
    Scattered = "scattered",
    /// A node of the graph is not there.
    NoNode = "no-node",
    /// A property, or the edges of a label, hold values of another type.
    Mistyped = "mistyped",
    /// The part of the graph a node lies in, or the node, holds no more.
    Full = "full",
    /// A shard no longer knows what it held at a snapshot's moment: a new
    /// snapshot may do.
    Unsettled = "unsettled",
    /// A query failed over the values it found, or came to too many rows,
    /// or read too much to change anything.
    Faulted = "faulted",
    /// The write may or may not have applied.
    Uncertain = "uncertain",
    /// The query's changes are made, and what it answers was lost.
    Unheard = "unheard",
    /// The shard refused, as it does a client that may not write.
    Refused = "refused",
    /// The shard failed, or answered what it should not.
    Failed = "failed",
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
            ClientError::Outdated | ClientError::Refused(Abort::Watched(_)) => Code::Outdated,
            ClientError::Unanswered => Code::Unanswered,
            ClientError::Unmapped(_) => Code::NoNamespace,
            ClientError::Refused(Abort::Failed(held)) => match held {
                Held::Taken(_) => Code::Taken,
                Held::NotInteger(_) => Code::NotAnInteger,
                Held::Overflow(_) => Code::Overflow,
                Held::OutOfBounds(_) => Code::OutOfBounds,
                Held::NotANumber(_) | _ => Code::Refused,
            },
            ClientError::Refused(_) => Code::Refused,
            ClientError::Uncertain => Code::Uncertain,
            ClientError::Contended => Code::Contended,
            ClientError::Scattered => Code::Scattered,
            ClientError::Unsettled(_) => Code::Unsettled,
            ClientError::Overread => Code::Faulted,
            ClientError::Unjudged
            | ClientError::Recorded(_)
            | ClientError::Unmixed(_)
            | ClientError::Misrouted(_)
            | ClientError::Failed(_)
            | ClientError::Unheld { .. }
            | _ => Code::Failed,
        };
        Self::new(code, &error)
    }
}

impl From<Refusal> for Failure {
    fn from(refusal: Refusal) -> Self {
        let code = match refusal {
            Refusal::Unheld(_) | Refusal::Ghost(_) => Code::NoNode,
            Refusal::ReservedLabel | Refusal::ReservedProperty => Code::Invalid,
            Refusal::Failed { failure, .. } => match failure {
                Unapplied::Missing => Code::NoNode,
                Unapplied::Mistyped => Code::Mistyped,
                Unapplied::Full => Code::Full,
                Unapplied::Damaged => Code::Failed,
                Unapplied::Declined | _ => Code::Refused,
            },
            Refusal::Held(_)
            | Refusal::Absent
            | Refusal::Scattered(_)
            | Refusal::Crowded(_)
            | _ => Code::Refused,
        };
        Self::new(code, &refusal)
    }
}

impl From<TooMany> for Failure {
    fn from(error: TooMany) -> Self {
        Self::new(Code::Failed, &error)
    }
}

impl From<Unanswered> for Failure {
    fn from(unanswered: Unanswered) -> Self {
        let code = match unanswered {
            Unanswered::Catalog(error) => return error.into(),
            Unanswered::Broken(Broken::Unread(error)) => return error.into(),
            Unanswered::Broken(Broken::Graph(refusal)) => return refusal.into(),
            Unanswered::Broken(Broken::Fault(_) | Broken::TooMany) => Code::Faulted,
            Unanswered::Unfit(_) => Code::Invalid,
            Unanswered::Unheard => Code::Unheard,
            Unanswered::Broken(_) | _ => Code::Failed,
        };
        Self::new(code, &unanswered)
    }
}

impl From<CatalogError> for Failure {
    fn from(error: CatalogError) -> Self {
        let code = match error {
            CatalogError::Client(error) => return error.into(),
            CatalogError::Unnamed(Unnamed::Taken { .. })
            | CatalogError::Unindexed(Unindexed::Named(_) | Unindexed::Alike(_)) => Code::Taken,
            CatalogError::Unnamed(Unnamed::Full) | CatalogError::Unindexed(Unindexed::Full) => {
                Code::Full
            }
            CatalogError::Unnamed(Unnamed::Reserved(_)) | CatalogError::Unindexed(_) => {
                Code::Invalid
            }
            CatalogError::Malformed(_) | CatalogError::Encode(_) | _ => Code::Failed,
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
        Self::new(Code::Failed, &error)
    }
}

impl From<JoinError> for Failure {
    fn from(error: JoinError) -> Self {
        let code = match &error {
            JoinError::Io(_) | JoinError::Net(_) => Code::Io,
            JoinError::Unreached => Code::Unanswered,
            JoinError::NoNamespace(_) => Code::NoNamespace,
            JoinError::Unanchored(_) => Code::Unanchored,
            JoinError::Charter(_) | JoinError::Aimless(_) | _ => Code::Invalid,
        };
        Self::new(code, &error)
    }
}

/// A frame does not read.
impl From<DecodeError> for Failure {
    fn from(error: DecodeError) -> Self {
        Self::new(Code::Invalid, &error)
    }
}

/// What was laid out as text is none.
impl From<Utf8Error> for Failure {
    fn from(error: Utf8Error) -> Self {
        Self::new(Code::Invalid, &error)
    }
}

/// A value does not read.
impl From<ValueBinaryError> for Failure {
    fn from(error: ValueBinaryError) -> Self {
        Self::new(Code::Invalid, &error)
    }
}

/// What a label is to be called is no name.
impl From<BadName> for Failure {
    fn from(error: BadName) -> Self {
        Self::new(Code::Invalid, &error)
    }
}

/// An answer is too long to lay out.
impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        Self::new(Code::Failed, &error)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_client::Error as ClientError;
    use oleaph_codec::DecodeError;
    use oleaph_graph::{Failure as Unapplied, GlobalVertexId, Refusal, Vgp};
    use oleaph_join::Error as JoinError;
    use oleaph_query::{Broken, Error as CatalogError, Fault, Refused, Unanswered, Unfit, Unnamed};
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
            (Refusal::Unheld(vgp), Code::NoNode),
            (Refusal::Ghost(vertex), Code::NoNode),
            (failed(Unapplied::Missing), Code::NoNode),
            (failed(Unapplied::Mistyped), Code::Mistyped),
            (failed(Unapplied::Full), Code::Full),
            (failed(Unapplied::Damaged), Code::Failed),
            (failed(Unapplied::Declined), Code::Refused),
            (Refusal::ReservedLabel, Code::Invalid),
            (Refusal::ReservedProperty, Code::Invalid),
            (Refusal::Crowded(vertex), Code::Refused),
        ] {
            assert_eq!(Failure::from(refusal), Failure::new(code, &refusal));
        }
    }

    #[test]
    fn what_a_query_comes_to_names_its_kind() {
        let client = || ClientError::Unanswered;
        let taken = Unnamed::Taken {
            number: 1,
            name: "a".parse().unwrap(),
        };
        let refusal = Refusal::Unheld(Vgp::new(1));
        for (unanswered, code) in [
            (Broken::Unread(client()).into(), Code::Unanswered),
            (Broken::Graph(refusal).into(), Code::NoNode),
            (Broken::Fault(Fault::NotAList).into(), Code::Faulted),
            (Broken::TooMany.into(), Code::Faulted),
            (Broken::Lost.into(), Code::Failed),
            (
                Unfit::Refused(Refused::Unsupported("it".to_owned())).into(),
                Code::Invalid,
            ),
            (Unanswered::Unheard, Code::Unheard),
            (CatalogError::Client(client()).into(), Code::Unanswered),
            (CatalogError::Unnamed(taken).into(), Code::Taken),
            (CatalogError::Unnamed(Unnamed::Full).into(), Code::Full),
            (
                CatalogError::Unnamed(Unnamed::Reserved(9)).into(),
                Code::Invalid,
            ),
            (
                CatalogError::Malformed(DecodeError::Invalid).into(),
                Code::Failed,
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
            (ClientError::Unanswered, Code::Unanswered),
            (
                ClientError::Unmapped(NamespaceId::DEFAULT),
                Code::NoNamespace,
            ),
            (ClientError::Outdated, Code::Outdated),
            (ClientError::Uncertain, Code::Uncertain),
            (ClientError::Contended, Code::Contended),
            (ClientError::Scattered, Code::Scattered),
            (ClientError::Overread, Code::Faulted),
            (
                ClientError::Unsettled(Unsettled::Forgotten),
                Code::Unsettled,
            ),
            (ClientError::Failed("why".to_owned()), Code::Failed),
            (ClientError::Refused(Abort::Crowded), Code::Refused),
            (failed(Held::Taken(key.clone())), Code::Taken),
            (failed(Held::NotInteger(key.clone())), Code::NotAnInteger),
            (failed(Held::Overflow(key.clone())), Code::Overflow),
            (failed(Held::OutOfBounds(key.clone())), Code::OutOfBounds),
            (failed(Held::NotANumber(key)), Code::Refused),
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
            (JoinError::Unreached, Code::Unanswered),
            (
                JoinError::NoNamespace("a".parse().unwrap()),
                Code::NoNamespace,
            ),
            (
                JoinError::Unanchored("a".parse().unwrap()),
                Code::Unanchored,
            ),
            (JoinError::Aimless("a".into()), Code::Invalid),
        ] {
            assert_eq!(Failure::from(error).code, code, "{code:?}");
        }
    }
}
