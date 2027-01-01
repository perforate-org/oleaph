//! What went wrong, by the code the languages tell errors apart by.

use std::fmt;
use std::io;

use oleaph_client::{Client, Error as ClientError, Mismatch, Reach, Time, Unheard};
use oleaph_codec::DecodeError;
use oleaph_data::{KeyPart as _, KeyReader};
use oleaph_join::Error as JoinError;
use oleaph_query::{
    Broken, Cause, Error as CatalogError, Misread, Missing, Unanswered, Undeclared, Ungranted,
    Unindexed,
};
use oleaph_sdk::Error as SdkError;
use oleaph_storage::{Abort, Barred, Failure as Held, Unsettled};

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
    /// The client and the nodes are of releases that do not talk to one
    /// another.
    IncompatibleRelease = "incompatible-release",
    /// A node does not know the client's key, or holds another than the
    /// address given for it says.
    Unauthenticated = "unauthenticated",
    /// The cluster has no such space.
    SpaceNotFound = "space-not-found",
    /// The space is Byzantine fault tolerant, and no charter given
    /// leads to it.
    MissingCharter = "missing-charter",
    /// An insert found its key taken, a constraint found another node with
    /// a value that only one may have, or an index has the name.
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
    /// The part of the graph a node lies in, the node, or the space
    /// holds no more, or a transaction is too large.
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

    /// That of whoever did not show that they may ask, which `why` explains.
    #[must_use]
    pub fn unauthenticated(why: &impl fmt::Display) -> Self {
        Self::new(Code::Unauthenticated, why)
    }

    /// That of what makes no sense to ask, which `why` explains.
    #[must_use]
    pub fn invalid(why: &impl fmt::Display) -> Self {
        Self::new(Code::InvalidArgument, why)
    }

    /// That of what whoever asks may not do, which `why` explains.
    #[must_use]
    pub fn rejected(why: &impl fmt::Display) -> Self {
        Self::new(Code::Rejected, why)
    }

    /// That of what should not happen, which `why` explains.
    #[must_use]
    pub fn internal(why: &impl fmt::Display) -> Self {
        Self::new(Code::Internal, why)
    }

    /// Whether no node, or no leader of the shard, answered.
    const fn is_unanswered(&self) -> bool {
        matches!(self.code, Code::Unavailable)
    }

    /// Whether a read that failed so may do when it is run again: something was
    /// in its way, or nobody answered for now.
    pub(crate) const fn is_passing(&self) -> bool {
        matches!(
            self.code,
            Code::Unavailable | Code::Conflict | Code::SnapshotExpired
        )
    }

    /// How a read failed. Where the shard has moved on since it began, or
    /// another is in the way, that is a `conflict`: running it again may do.
    pub(crate) fn of_read(error: ClientError) -> Self {
        let again = matches!(
            error,
            ClientError::Misrouted(_)
                | ClientError::Unsettled(Unsettled::Forgotten)
                | ClientError::Refused(
                    Abort::Unreadable(_)
                        | Abort::Locked { .. }
                        | Abort::Held { .. }
                        | Abort::Crowded
                        | Abort::Starting
                        | Abort::Undrawn
                )
        );
        if again {
            Self::new(Code::Conflict, &error)
        } else {
            error.into()
        }
    }

    /// How a query failed, as [`Self::of_read`] says of what it read.
    pub(crate) fn of_query(unanswered: Unanswered) -> Self {
        match unanswered {
            Unanswered::Broken(Broken::Unread(error))
            | Unanswered::Catalog(CatalogError::Client(error)) => Self::of_read(error),
            other @ (Unanswered::Unfit(_) | _) => other.into(),
        }
    }

    /// The same, or what keeps the nodes from talking to `client` if that is
    /// why nobody answered: a charter leads to a space without a word from
    /// them, and a node may be of another release once it starts again.
    pub(crate) async fn explained(self, client: &Client<impl Reach, impl Time>) -> Self {
        if self.is_unanswered()
            && let Some(why) = client.barred().await
        {
            return JoinError::from(why).into();
        }
        self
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
            ClientError::Unmapped(_) => Code::SpaceNotFound,
            ClientError::Refused(Abort::Failed(held)) => match held {
                Held::Taken(_) => Code::AlreadyExists,
                Held::NotInteger(_) => Code::NotAnInteger,
                Held::Overflow(_) | Held::OutOfBounds(_) => Code::OutOfRange,
                Held::NotANumber(_) | _ => Code::Rejected,
            },
            ClientError::Refused(Abort::Full | Abort::Barred(Barred::Full | Barred::Unpaid)) => {
                Code::LimitExceeded
            }
            ClientError::Refused(_) => Code::Rejected,
            ClientError::Uncertain => Code::UnknownResult,
            ClientError::Scattered => Code::CrossShard,
            ClientError::Unsettled(_) => Code::SnapshotExpired,
            ClientError::Overread => Code::QueryFailed,
            ClientError::TooLarge => Code::LimitExceeded,
            ClientError::Unjudged
            | ClientError::Recorded(_)
            | ClientError::Unmixed(_)
            | ClientError::Misrouted(_)
            | ClientError::Failed(_)
            | ClientError::Unheld { .. }
            | _ => Code::Internal,
        };
        Self::new(code, &named(&error))
    }
}

/// What `error` says, with the key that it is about spelled as the program
/// wrote it.
fn named(error: &ClientError) -> String {
    let said = error.to_string();
    let ClientError::Refused(abort) = error else {
        return said;
    };
    match key_of(abort).and_then(|key| Some((key, parts(key)?))) {
        Some((key, parts)) => said.replace(&format!("`{}`", key.escape_ascii()), &parts),
        None => said,
    }
}

/// The key that kept a transaction from being made, if one did.
fn key_of(abort: &Abort) -> Option<&[u8]> {
    if let Abort::Failed(
        Held::NotInteger(key)
        | Held::Overflow(key)
        | Held::OutOfBounds(key)
        | Held::Taken(key)
        | Held::NotANumber(key),
    )
    | Abort::Conflict { key, .. }
    | Abort::Locked { key, .. } = abort
    {
        Some(key)
    } else {
        None
    }
}

/// `key` as its parts, the name of its map first: `("scores", "alice", \x01)`.
/// The bytes do not say of what types the parts are, so from the first that is
/// no text on they stay bytes. `None` when it does not start with a text.
fn parts(key: &[u8]) -> Option<String> {
    let mut rest = KeyReader::new(key);
    let mut parts = vec![format!("{:?}", String::read(&mut rest).ok()?)];
    while !rest.is_done() {
        let mut ahead = rest.clone();
        if let Ok(text) = String::read(&mut ahead) {
            parts.push(format!("{text:?}"));
            rest = ahead;
        } else {
            parts.push(rest.rest().escape_ascii().to_string());
            break;
        }
    }
    Some(format!("({})", parts.join(", ")))
}

impl From<Cause> for Code {
    fn from(cause: Cause) -> Self {
        match cause {
            Cause::Unfit => Self::InvalidArgument,
            Cause::Taken => Self::AlreadyExists,
            Cause::Missing => Self::NodeNotFound,
            Cause::Mistyped => Self::TypeMismatch,
            Cause::Undeclared => Self::ConstraintViolation,
            Cause::Full => Self::LimitExceeded,
            Cause::Failed => Self::QueryFailed,
            Cause::Refused => Self::Rejected,
            Cause::Damaged | _ => Self::Internal,
        }
    }
}

impl From<Unanswered> for Failure {
    fn from(unanswered: Unanswered) -> Self {
        let code = match unanswered {
            Unanswered::Catalog(error) => return error.into(),
            Unanswered::Unchanged(ref unchanged) => {
                return CatalogError::Undeclared(unchanged.why().clone()).into();
            }
            Unanswered::Broken(Broken::Unread(error))
            | Unanswered::Ungranted(Ungranted::Client(error)) => return error.into(),
            Unanswered::Broken(ref broken) => broken.why(|_unread| Cause::Damaged).into(),
            Unanswered::Breach { ref why, .. } => Cause::from(why).into(),
            Unanswered::Taken(_) => Cause::Taken.into(),
            Unanswered::Unfit(ref unfit) => Cause::from(unfit).into(),
            Unanswered::Denied(_) => Cause::Refused.into(),
            Unanswered::Missing(missing) => return missing.into(),
            Unanswered::Unheard => Code::ResultLost,
            Unanswered::Ungranted(Ungranted::Mistaken(_)) => Code::InvalidArgument,
            Unanswered::Ungranted(_) | Unanswered::Undone | _ => Code::Internal,
        };
        Self::new(code, &unanswered)
    }
}

impl From<CatalogError> for Failure {
    fn from(error: CatalogError) -> Self {
        let code = match error {
            CatalogError::Client(error) => return error.into(),
            CatalogError::Unnamed(ref unnamed) => Cause::from(unnamed).into(),
            CatalogError::Unindexed(Unindexed::Named(_))
            | CatalogError::Undeclared(
                Undeclared::Exists(_) | Undeclared::ColumnExists(_) | Undeclared::IndexExists(_),
            ) => Code::AlreadyExists,
            CatalogError::Unindexed(Unindexed::Full) => Code::LimitExceeded,
            CatalogError::Unindexed(Unindexed::Untimely(_))
            | CatalogError::Undeclared(Undeclared::Busy(_)) => Code::Conflict,
            CatalogError::Undeclared(
                Undeclared::Occupied(_)
                | Undeclared::Needed(_)
                | Undeclared::Referred(..)
                | Undeclared::Computing(_)
                | Undeclared::Typed(..)
                | Undeclared::Confined(_),
            ) => Code::ConstraintViolation,
            CatalogError::Unindexed(_) | CatalogError::Undeclared(_) => Code::InvalidArgument,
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
        // Every key and value is bytes here, on one space.
        Self::new(Code::Internal, &error)
    }
}

impl From<JoinError> for Failure {
    fn from(error: JoinError) -> Self {
        let code = match &error {
            JoinError::Io(_) => Code::Io,
            #[cfg(not(target_arch = "wasm32"))]
            JoinError::Net(_) => Code::Io,
            JoinError::Unreached(Unheard::Mismatched { why, .. }) => match why {
                Mismatch::Release => Code::IncompatibleRelease,
                Mismatch::Stranger | Mismatch::Impostor | _ => Code::Unauthenticated,
            },
            JoinError::Unreached(_) => Code::Unavailable,
            JoinError::NoSpace(_) => Code::SpaceNotFound,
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

/// A frame asks for no statement.
impl From<Misread> for Failure {
    fn from(error: Misread) -> Self {
        Self::new(Code::InvalidArgument, &error)
    }
}

/// A statement was to change a node that is not there.
impl From<Missing> for Failure {
    fn from(error: Missing) -> Self {
        Self::new(Code::NodeNotFound, &error)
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
    use oleaph_client::{Error as ClientError, Mismatch, Unheard};
    use oleaph_codec::DecodeError;
    use oleaph_data::{Key as _, PropertyId};
    use oleaph_graph::{Refusal, Vgp};
    use oleaph_join::Error as JoinError;
    use oleaph_query::{
        Broken, Cause, Error as CatalogError, Fault, Missing, Mistaken, Name, NotStored, Refused,
        Unanswered, Undeclared, Unfit, Ungranted, Unindexed, Unnamed, Why,
    };
    use oleaph_shard::SpaceId;
    use oleaph_storage::{Abort, Barred, Failure as Held, Unsettled};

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
    fn a_key_is_told_by_its_parts() {
        let refused = |key: Vec<u8>| {
            Failure::from(ClientError::Refused(Abort::Failed(Held::Taken(key)))).message
        };
        let mut key = Vec::new();
        ("coins".to_owned(), "al\"ice".to_owned()).encode(&mut key);
        let text = r#"refused: ("coins", "al\"ice") holds a value already"#;
        assert_eq!(refused(key.clone()), text);
        1_i64.encode(&mut key);
        let number = r#"refused: ("coins", "al\"ice", \x80\x00\x00\x00\x00\x00\x00\x01) holds a value already"#;
        assert_eq!(refused(key), number);
        let raw = "refused: `raw` holds a value already";
        assert_eq!(refused(b"raw".to_vec()), raw, "of no map");
    }

    #[test]
    fn every_abort_that_names_a_key_tells_it_by_its_parts() {
        let mut key = Vec::new();
        ("coins".to_owned(), "alice".to_owned()).encode(&mut key);
        for abort in [
            Abort::Failed(Held::NotInteger(key.clone())),
            Abort::Failed(Held::Overflow(key.clone())),
            Abort::Failed(Held::OutOfBounds(key.clone())),
            Abort::Failed(Held::NotANumber(key.clone())),
        ] {
            let told = Failure::from(ClientError::Refused(abort)).message;
            assert!(told.contains(r#"("coins", "alice")"#), "{told}");
        }
    }

    #[test]
    fn a_cause_names_its_kind() {
        for (cause, code) in [
            (Cause::Unfit, Code::InvalidArgument),
            (Cause::Taken, Code::AlreadyExists),
            (Cause::Missing, Code::NodeNotFound),
            (Cause::Mistyped, Code::TypeMismatch),
            (Cause::Undeclared, Code::ConstraintViolation),
            (Cause::Full, Code::LimitExceeded),
            (Cause::Failed, Code::QueryFailed),
            (Cause::Refused, Code::Rejected),
            (Cause::Damaged, Code::Internal),
        ] {
            assert_eq!(Code::from(cause), code);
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
            about: Box::default(),
        };
        for (unanswered, code) in [
            (Broken::Unread(client()).into(), Code::Unavailable),
            (Broken::Graph(refusal).into(), Code::NodeNotFound),
            (Broken::Fault(Fault::NotAList).into(), Code::QueryFailed),
            (
                Broken::Fault(Fault::Taken(None)).into(),
                Code::AlreadyExists,
            ),
            (Unanswered::Taken(Box::default()), Code::AlreadyExists),
            (Broken::TooMany.into(), Code::QueryFailed),
            (breach(Why::Null(property)), Code::ConstraintViolation),
            (breach(Why::Unlabelled(property)), Code::TypeMismatch),
            (breach(Why::Undeclared(property)), Code::ConstraintViolation),
            (breach(Why::Fixed(property)), Code::ConstraintViolation),
            (breach(Why::Ends), Code::ConstraintViolation),
            (breach(Why::Leaving), Code::ConstraintViolation),
            (breach(Why::Kept), Code::ConstraintViolation),
            (breach(Why::Unmatched(0)), Code::ConstraintViolation),
            (breach(Why::Named(0)), Code::ConstraintViolation),
            (breach(Why::Unmet(0)), Code::ConstraintViolation),
            (
                breach(Why::Value(property, NotStored::Mistyped)),
                Code::TypeMismatch,
            ),
            (Undeclared::Exists(ages()).into(), Code::AlreadyExists),
            (Undeclared::IndexExists(ages()).into(), Code::AlreadyExists),
            (Undeclared::Busy(ages()).into(), Code::Conflict),
            (
                Undeclared::Occupied(ages()).into(),
                Code::ConstraintViolation,
            ),
            (Undeclared::Needed(ages()).into(), Code::ConstraintViolation),
            (Undeclared::Missing(ages()).into(), Code::InvalidArgument),
            (Unindexed::Named(ages()).into(), Code::AlreadyExists),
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
            (Ungranted::Client(client()).into(), Code::Unavailable),
            (
                Ungranted::Mistaken(Mistaken::Unheld).into(),
                Code::InvalidArgument,
            ),
            (
                Ungranted::Malformed(DecodeError::Invalid).into(),
                Code::Internal,
            ),
            (Unanswered::Missing(Missing), Code::NodeNotFound),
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
            (ClientError::Unmapped(SpaceId::DEFAULT), Code::SpaceNotFound),
            (ClientError::Outdated, Code::Conflict),
            (ClientError::Uncertain, Code::UnknownResult),
            (ClientError::Contended, Code::Conflict),
            (ClientError::Scattered, Code::CrossShard),
            (ClientError::Overread, Code::QueryFailed),
            (ClientError::TooLarge, Code::LimitExceeded),
            (
                ClientError::Unsettled(Unsettled::Forgotten),
                Code::SnapshotExpired,
            ),
            (ClientError::Failed("why".to_owned()), Code::Internal),
            (ClientError::Refused(Abort::Crowded), Code::Rejected),
            (ClientError::Refused(Barred::Spent.into()), Code::Rejected),
            (
                ClientError::Refused(Barred::Full.into()),
                Code::LimitExceeded,
            ),
            (
                ClientError::Refused(Barred::Unpaid.into()),
                Code::LimitExceeded,
            ),
            (ClientError::Refused(Abort::Full), Code::LimitExceeded),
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

    fn mismatched(why: Mismatch) -> JoinError {
        let addr = "127.0.0.1:7001".parse().unwrap();
        Unheard::Mismatched { addr, why }.into()
    }

    #[test]
    fn a_node_that_a_client_cannot_talk_to_is_named() {
        let said = Failure::from(mismatched(Mismatch::Stranger)).message;
        let expected = "the node at 127.0.0.1:7001 does not let this client's key in";
        assert_eq!(said, expected);
    }

    //= docs/install.md#which-versions-go-together
    //# Otherwise a client fails with `incompatible-release`.
    #[test]
    fn what_joining_says_names_its_kind() {
        for (error, code) in [
            (JoinError::Io(std::io::Error::other("why")), Code::Io),
            (JoinError::Unreached(Unheard::Silent), Code::Unavailable),
            (mismatched(Mismatch::Release), Code::IncompatibleRelease),
            (mismatched(Mismatch::Stranger), Code::Unauthenticated),
            (mismatched(Mismatch::Impostor), Code::Unauthenticated),
            (
                JoinError::NoSpace("a".parse().unwrap()),
                Code::SpaceNotFound,
            ),
            (
                JoinError::Unanchored("a".parse().unwrap()),
                Code::MissingCharter,
            ),
            (JoinError::Aimless("a".into()), Code::InvalidArgument),
            (JoinError::Nowhere, Code::InvalidArgument),
        ] {
            assert_eq!(Failure::from(error).code, code, "{code:?}");
        }
    }

    #[test]
    fn a_read_refused_is_run_again_and_one_unanswered_is_not() {
        for abort in [Abort::Crowded, Abort::Undrawn] {
            let refused = Failure::of_read(ClientError::Refused(abort));
            assert_eq!(refused.code(), "conflict");
        }
        let unanswered = Failure::of_read(ClientError::Unanswered);
        assert_eq!(unanswered.code(), "unavailable");
    }

    #[test]
    fn what_may_pass_is_waited_for() {
        for code in Code::ALL {
            let passes = matches!(
                code.as_str(),
                "unavailable" | "conflict" | "snapshot-expired"
            );
            assert_eq!(Failure::new(*code, &"why").is_passing(), passes, "{code:?}");
        }
    }
}
