//! Commands: what each request asks, typed. [`crate::grammar`] reads
//! them from a request's words.

use crate::pattern::Pattern;
use crate::reply::Protocol;

/// When `SET` writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum When {
    /// Always.
    Always,
    /// Only when the key is not there: `NX`.
    Absent,
    /// Only when the key is there: `XX`.
    Present,
}

/// What `SET` answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Answer {
    /// `OK`, or nil when it did not write.
    Done,
    /// The value the key held before: `GET`.
    Old,
}

/// What `COMMAND` asks about the commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Catalog {
    /// Each one, described: none are.
    List,
    /// How many there are.
    Count,
    /// Their documents, as a map: none are given.
    Docs,
}

/// A command about the connection or the server, which touches no key.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Control {
    /// `PING [message]`.
    Ping(Option<Vec<u8>>),
    /// `ECHO message`.
    Echo(Vec<u8>),
    /// `HELLO [protover [AUTH user pass] [SETNAME name]]`.
    Hello {
        /// The version to speak from now on, if named.
        protocol: Option<Protocol>,
        /// The connection's new name, if given.
        name: Option<Vec<u8>>,
    },
    /// `AUTH ...`, which this server refuses: it takes no passwords.
    Auth,
    /// `SELECT index`.
    Select(i64),
    /// `QUIT`: answer, then close.
    Quit,
    /// `RESET`: back to RESP2, unnamed.
    Reset,
    /// `CLIENT SETNAME name`.
    SetName(Vec<u8>),
    /// `CLIENT GETNAME`.
    GetName,
    /// `CLIENT ID`.
    ClientId,
    /// `CLIENT SETINFO ...`, which is noted and ignored.
    SetInfo,
    /// `COMMAND [COUNT | DOCS ...]`.
    Catalog(Catalog),
    /// `CONFIG GET ...`: no parameters are shown.
    ConfigGet,
    /// `INFO [section ...]`.
    Info,
}

/// A command the server runs.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Command {
    /// About the connection or the server.
    Control(Control),
    /// `GET key`.
    Get(Vec<u8>),
    /// `SET key value [NX | XX] [GET]`, and `SETNX`, `GETSET`.
    Set {
        /// The key.
        key: Vec<u8>,
        /// Its new value.
        value: Vec<u8>,
        /// When to write.
        when: When,
        /// What to answer.
        answer: Answer,
    },
    /// `SETNX key value`: `SET NX`, answering 1 or 0.
    SetNx(Vec<u8>, Vec<u8>),
    /// `GETDEL key`.
    GetDel(Vec<u8>),
    /// `DEL key ...` and `UNLINK key ...`.
    Del(Vec<Vec<u8>>),
    /// `EXISTS key ...`.
    Exists(Vec<Vec<u8>>),
    /// `MGET key ...`.
    MGet(Vec<Vec<u8>>),
    /// `MSET key value ...`.
    MSet(Vec<(Vec<u8>, Vec<u8>)>),
    /// `INCR`, `DECR`, `INCRBY` and `DECRBY`: add this much.
    IncrBy(Vec<u8>, i64),
    /// `APPEND key value`.
    Append(Vec<u8>, Vec<u8>),
    /// `STRLEN key`.
    Strlen(Vec<u8>),
    /// `TYPE key`.
    Type(Vec<u8>),
    /// `SCAN cursor [MATCH pattern] [COUNT count] [TYPE type]`.
    Scan {
        /// Where the scan stands: 0 to start.
        cursor: u64,
        /// The keys to answer, if not all.
        pattern: Option<Pattern>,
        /// The type of keys to answer, if not all: only strings are kept.
        kind: Option<Vec<u8>>,
    },
    /// `KEYS pattern`.
    Keys(Pattern),
}
