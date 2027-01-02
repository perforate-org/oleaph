//! Why a request failed, in the words Redis uses, so that clients that
//! match on them behave as they would with Redis.

use std::fmt::Write as _;

use oleaph_client::Error;
use oleaph_passes::Invalid;
use oleaph_statements::Ended;
use oleaph_storage::{Abort, Failure};

use crate::frame::Malformed;

/// Why a request failed. Each is written as an error reply: a code in
/// capitals, then a message.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Refusal {
    /// No command of that name.
    #[error("ERR unknown command '{name}', with args beginning with: {args}")]
    Unknown {
        /// The name, as the client gave it.
        name: String,
        /// The first arguments, each quoted.
        args: String,
    },
    /// The command takes another number of arguments.
    #[error("ERR wrong number of arguments for '{0}' command")]
    Arity(&'static str),
    /// The arguments do not make sense together.
    #[error("ERR syntax error")]
    Syntax,
    /// A number is not one, or out of range.
    #[error("ERR value is not an integer or out of range")]
    NotInteger,
    /// A score is not a float, or is NaN.
    #[error("ERR value is not a valid float")]
    NotFloat,
    /// The timeout of a blocking pop, which is no number of seconds.
    #[error("ERR timeout is not a float or out of range")]
    Timeout,
    /// The timeout of a blocking pop, below zero.
    #[error("ERR timeout is negative")]
    NegativeTimeout,
    /// A bound on scores, as `ZCOUNT` and `ZRANGEBYSCORE` take, that is
    /// not a float.
    #[error("ERR min or max is not a float")]
    NotFloatBound,
    /// `ZADD INCR` with more than one score and member.
    #[error("ERR INCR option supports a single increment-element pair")]
    IncrPair,
    /// An add to a score that would make it NaN: infinities of opposite
    /// signs.
    #[error("ERR resulting score is not a number (NaN)")]
    NotANumber,
    /// The key's new number would not fit 64 bits.
    #[error("ERR increment or decrement would overflow")]
    Overflow,
    /// A count of keys that is not positive, or more than the keys given.
    #[error("ERR numkeys should be greater than 0")]
    NumKeys,
    /// A negative count where it must not be: `SPOP`.
    #[error("ERR value is out of range, must be positive")]
    Positive,
    /// A negative count of this option where it must not be: `LIMIT`,
    /// `COUNT`, `MAXLEN`.
    #[error("ERR {0} can't be negative")]
    Negative(&'static str),
    /// `LPOS ... RANK 0`.
    #[error(
        "ERR RANK can't be zero: use 1 to start from the first match, 2 from the second ... or use negative to start from the end of the list"
    )]
    Rank,
    /// `LSET` past either end of the list.
    #[error("ERR index out of range")]
    IndexRange,
    /// `LSET` of a list that is not there.
    #[error("ERR no such key")]
    NoSuchKey,
    /// A cursor this server did not give, or forgot.
    #[error("ERR invalid cursor")]
    Cursor,
    /// A database the server does not serve: which space each number
    /// names is chosen when the server starts.
    #[error("ERR DB index is out of range")]
    Database,
    /// `SELECT` of another database while keys are watched.
    #[error("ERR SELECT of another database while keys are watched: UNWATCH first")]
    SelectWatched,
    /// A command other than those about listening, `PING`, `QUIT` and
    /// `RESET`, from a connection that listens on channels in RESP2.
    #[error(
        "ERR Can't execute this command: only (P|S)SUBSCRIBE / (P|S)UNSUBSCRIBE / PING / QUIT / RESET are allowed in this context"
    )]
    Listening,
    /// A version of the protocol this server does not speak.
    #[error("NOPROTO unsupported protocol version")]
    Protocol,
    /// A password, which this server does not take.
    #[error(
        "ERR AUTH <password> called without any password configured for the default user. Are you sure your configuration is correct?"
    )]
    Password,
    /// A command of a client that is yet to show who it is.
    #[error("NOAUTH Authentication required.")]
    Unauthenticated,
    /// `HELLO` of a client that is yet to show who it is, and does not.
    #[error(
        "NOAUTH HELLO must be called with the client already authenticated, otherwise the HELLO <proto> AUTH <user> <pass> option can be used to authenticate the client and select the RESP protocol version at the same time"
    )]
    HelloFirst,
    /// A password that is none of those this server takes, or of another
    /// user than was said.
    #[error("WRONGPASS invalid username-password pair or user is disabled.")]
    WrongPassword,
    /// A pass that is not good.
    #[error("WRONGPASS {0}")]
    WrongPass(Invalid),
    /// A command on a database that is not open to who asks it.
    #[error("NOPERM this user has no rights to this database")]
    Closed,
    /// A command that changes something, of who may only read there.
    #[error("NOPERM this user may only read this database")]
    OnlyReads,
    /// Anything from a client whom others on the way can read, where that is
    /// not allowed.
    #[error("ERR this server is reached over TLS alone: connect with rediss://")]
    Unencrypted,
    /// An expiry that is not a time: not positive where it must be, or
    /// past what milliseconds since the Unix epoch can count.
    #[error("ERR invalid expire time in '{0}' command")]
    Expiry(&'static str),
    /// Options that exclude each other.
    #[error("ERR {0} options at the same time are not compatible")]
    Exclusive(&'static str),
    /// `KEYS` would read more than this many pages.
    #[error("ERR KEYS would read more than {0} pages of keys; use SCAN")]
    TooManyKeys(usize),
    /// The bytes are not a request.
    #[error("ERR Protocol error: {0}")]
    Malformed(#[from] Malformed),
    /// The server has no room for what the client sent, or for what it asks
    /// to read, or gave too much of it to where this comes from.
    #[error("OOM the server has no room for this now: ask for less at once, or try again")]
    Crowded,
    /// `CLIENT TRACKING` from a connection that cannot be told of anything.
    #[error("ERR CLIENT TRACKING needs RESP3: send HELLO 3 first")]
    TracksUntold,
    /// `CLIENT TRACKING` with an option that this server does not have.
    #[error("ERR CLIENT TRACKING takes no BCAST, PREFIX, NOLOOP or REDIRECT here")]
    TracksPlainly,
    /// `CLIENT TRACKING ON` in another mode than the one that is on.
    #[error(
        "ERR You can't switch OPTIN/OPTOUT mode before disabling tracking for this client, and then re-enabling it with a different mode."
    )]
    TracksOtherwise,
    /// `CLIENT CACHING` without tracking of which it changes anything.
    #[error(
        "ERR CLIENT CACHING can be called only when the client is in tracking mode with OPTIN or OPTOUT mode enabled"
    )]
    CachesNothing,
    /// `CLIENT CACHING YES` where all is kept but for what is ruled out.
    #[error("ERR CLIENT CACHING YES is only valid when tracking is enabled in OPTIN mode.")]
    CachesYes,
    /// `CLIENT CACHING NO` where nothing is kept but for what is chosen.
    #[error("ERR CLIENT CACHING NO is only valid when tracking is enabled in OPTOUT mode.")]
    CachesNo,
    /// `MULTI` inside `MULTI`.
    #[error("ERR MULTI calls can not be nested")]
    Nested,
    /// `EXEC` or `DISCARD` with no `MULTI` before.
    #[error("ERR {0} without MULTI")]
    WithoutMulti(&'static str),
    /// `WATCH` inside `MULTI`.
    #[error("ERR WATCH inside MULTI is not allowed")]
    WatchInside,
    /// A command that runs on its own, such as `SCAN`, inside `MULTI`:
    /// it is not queued, and the transaction is discarded at `EXEC`.
    #[error("ERR this command cannot run inside MULTI")]
    Unqueued,
    /// `EXEC` after a command of the transaction was refused.
    #[error("EXECABORT Transaction discarded because of previous errors.")]
    ExecAbort,
    /// What a command read kept changing under it, so its write never
    /// stood: the client may try again.
    #[error("TRYAGAIN the keys changed while the command ran")]
    TryAgain,
    /// The keys a transaction or `WATCH` touches lie on several shards.
    #[error("CROSSSLOT Keys in request don't hash to the same slot")]
    CrossSlot,
    /// An add inside `MULTI` would leave its bounds (`MIN`, `MAX`):
    /// nothing of the transaction was written.
    #[error("ERR increment or decrement would leave its bounds")]
    OutOfBounds,
    /// A command on one kind of value, such as a hash, named a key that
    /// holds another, such as a string.
    #[error("WRONGTYPE Operation against a key holding the wrong kind of value")]
    WrongType,
    /// The key's slot belongs to another gateway: the client should ask
    /// it, `at` there.
    #[error("MOVED {slot} {at}")]
    Moved {
        /// The slot.
        slot: oleaph_storage::group::Slot,
        /// Where the gateway that owns it serves Redis clients.
        at: crate::keyspace::Endpoint,
    },
    /// `CLUSTER` of a gateway that serves its keys as one Redis server.
    #[error("ERR This instance has cluster support disabled")]
    NoCluster,
    /// A command a script may not run, such as `MULTI` or a blocking
    /// pop, where the keys are.
    #[error("ERR This Redis command is not allowed from script")]
    NotFromScript,
    /// A count of keys of `EVAL` past the words that follow it.
    #[error("ERR Number of keys can't be greater than number of args")]
    KeysPastArgs,
    /// `EVALSHA` of a script the server does not keep.
    #[error("NOSCRIPT No matching script. Please use EVAL.")]
    NoScript,
    /// A script touched a key of a name it did not declare in `KEYS`.
    #[error("ERR Script attempted to access a key not declared in KEYS")]
    Undeclared,
    /// The server runs no Lua scripts: its nodes were built without them.
    #[error("ERR this server runs no Lua scripts")]
    NoLua,
    /// `FCALL` of a function no library registers.
    #[error("ERR Function not found")]
    NoFunction,
    /// `FUNCTION DELETE` of a library there is not.
    #[error("ERR Library not found")]
    NoLibrary,
    /// `FUNCTION LOAD` of a library there is, without `REPLACE`.
    #[error("ERR Library '{0}' already exists")]
    LibraryExists(String),
    /// `FUNCTION LOAD` of a library that registers a function another
    /// library registers.
    #[error("ERR Function {0} already exists")]
    FunctionExists(String),
    /// A script that must write nothing wrote.
    #[error("ERR Write commands are not allowed from read-only scripts.")]
    ReadOnlyScript,
    /// `FCALL_RO` of a function without the flag `no-writes`.
    #[error("ERR Can not execute a script with write flag using *_ro command.")]
    WritingFunction,
    /// A script failed, or replied an error of its own: the whole error,
    /// its code first.
    #[error("{0}")]
    Scripted(String),
    /// The cluster failed the command.
    #[error("ERR {0}")]
    Store(Error),
}

impl From<Error> for Refusal {
    /// The refusal Redis gives where a script could not run on what its
    /// key held; otherwise that the cluster failed.
    fn from(error: Error) -> Self {
        let Error::Refused(Abort::Failed(failure)) = &error else {
            return Self::Store(error);
        };
        match failure {
            Failure::NotInteger(_) => Self::NotInteger,
            Failure::OutOfBounds(_) => Self::OutOfBounds,
            Failure::Taken(_) => Self::WrongType,
            Failure::NotANumber(_) => Self::NotANumber,
            Failure::TooMuch(_) => Self::Crowded,
            Failure::Overflow(_) | _ => Self::Overflow,
        }
    }
}

impl Refusal {
    /// How a command that it refuses ended, for the node's logs, which tell
    /// nothing of the keys and values that a client gave.
    pub(crate) fn ended(&self) -> Ended {
        // The client got the command wrong, or goes on to do what this tells
        // it to.
        if matches!(
            self,
            Self::Unknown { .. }
                | Self::Arity(_)
                | Self::Syntax
                | Self::Malformed(_)
                | Self::Moved { .. }
                | Self::NoScript
                | Self::Unauthenticated
                | Self::HelloFirst
        ) {
            return Ended::Refused;
        }
        Ended::Failed(if let Self::WrongPass(invalid) = self {
            format!("WRONGPASS {}", invalid.gist()).into()
        } else if let Self::Scripted(error) = self {
            let code = error.split(' ').next().unwrap_or_default();
            let is_code = !code.is_empty() && code.bytes().all(|byte| byte.is_ascii_uppercase());
            let code = if is_code { code } else { "ERR" };
            format!("{code} a script failed").into()
        } else if matches!(self, Self::Store(Error::Refused(_) | Error::Failed(_))) {
            "ERR the shard refused it, or failed".into()
        } else {
            self.to_string().into()
        })
    }

    /// That no command is named `name`, given `args`.
    #[must_use]
    pub fn unknown(name: &[u8], args: &[Vec<u8>]) -> Self {
        let args = args.iter().take(8).fold(String::new(), |mut shown, arg| {
            let _infallible = write!(shown, "'{}' ", String::from_utf8_lossy(arg));
            shown
        });
        Self::Unknown {
            name: String::from_utf8_lossy(name).into_owned(),
            args,
        }
    }
}

#[cfg(test)]
mod tests {
    use oleaph_client::Error;
    use oleaph_statements::Ended;
    use oleaph_storage::{Abort, Failure};

    use super::Refusal;

    #[test]
    fn failed_scripts_are_refused_in_redis_words() {
        let failed = |failure| Refusal::from(Error::Refused(Abort::Failed(failure)));
        assert_eq!(
            failed(Failure::NotInteger(b"k".to_vec())),
            Refusal::NotInteger,
            "text"
        );
        assert_eq!(
            failed(Failure::Overflow(b"k".to_vec())),
            Refusal::Overflow,
            "overflow"
        );
        assert_eq!(
            failed(Failure::OutOfBounds(b"k".to_vec())),
            Refusal::OutOfBounds,
            "bounds"
        );
        assert_eq!(
            failed(Failure::Taken(b"k".to_vec())),
            Refusal::WrongType,
            "another kind"
        );
        assert_eq!(
            Refusal::from(Error::Contended),
            Refusal::Store(Error::Contended),
            "the rest"
        );
    }

    #[test]
    fn an_unknown_command_names_its_first_arguments() {
        let refusal = Refusal::unknown(b"FOO", &[b"a".to_vec(), b"b".to_vec()]);
        assert_eq!(
            refusal.to_string(),
            "ERR unknown command 'FOO', with args beginning with: 'a' 'b' ",
            "as Redis words it"
        );
    }

    //= docs/queries.md#see-each-one-that-is-slow-or-fails
    //# It holds no value
    #[test]
    fn a_log_tells_why_without_what_the_client_gave() {
        let failed = |why: &'static str| Ended::Failed(why.into());
        let scripted = |error: &str| Refusal::Scripted(error.to_owned());
        for (refusal, ended) in [
            (Refusal::unknown(b"FOO", &[]), Ended::Refused),
            (Refusal::NoScript, Ended::Refused),
            (
                Refusal::Overflow,
                failed("ERR increment or decrement would overflow"),
            ),
            (
                Error::Contended.into(),
                failed("ERR other writes came first"),
            ),
            (
                Error::Failed("the key k".to_owned()).into(),
                failed("ERR the shard refused it, or failed"),
            ),
            (scripted("OOPS the key k"), failed("OOPS a script failed")),
            (scripted("no k"), failed("ERR a script failed")),
            (scripted(""), failed("ERR a script failed")),
        ] {
            assert_eq!(refusal.ended(), ended, "{refusal}");
        }
    }
}
