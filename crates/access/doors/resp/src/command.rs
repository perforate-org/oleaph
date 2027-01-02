//! Commands: what each request asks, typed. [`crate::grammar`] reads
//! them from a request's words.

pub use oleaph_client::{Ask, Place};
pub use oleaph_storage::Order;
pub use oleaph_storage::{Beat, Bounds, Ends, Lives, Renew, Score, Side, When};

pub use oleaph_storage::Access;

use oleaph_passes::Password;

use crate::pattern::Pattern;
use crate::reply::Protocol;
use std::time::Duration;

/// What `SET` answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Answer {
    /// `OK`, or nil when it did not write.
    Done,
    /// The value the key held before: `GET`.
    Old,
}

/// What a command that reads a key's lifetime tells of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Told {
    /// The time it has left, in seconds rounded: `TTL`.
    SecondsLeft,
    /// The time it has left, in milliseconds: `PTTL`.
    MillisLeft,
    /// When it ends, in seconds since the Unix epoch: `EXPIRETIME`.
    SecondsAt,
    /// When it ends, in milliseconds since the Unix epoch:
    /// `PEXPIRETIME`.
    MillisAt,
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

/// A command that runs others as one: a transaction of the connection's.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Multi {
    /// `MULTI`: queue the commands that follow, up to `EXEC`.
    Begin,
    /// `EXEC`: run the queued commands as one.
    Exec,
    /// `DISCARD`: drop the queued commands.
    Discard,
    /// `WATCH key ...`: run the next `EXEC` only if none of these keys
    /// was written meanwhile.
    Watch(Vec<Vec<u8>>),
    /// `UNWATCH`: forget the keys watched.
    Unwatch,
}

/// What a client shows to say who it is.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(clippy::exhaustive_structs, reason = "`AUTH` takes these two")]
pub struct Credentials {
    /// The name of the user, unless only a password is given.
    pub user: Option<Vec<u8>>,
    /// A password, or a pass.
    pub password: Password,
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
        /// What shows who the client is, if given.
        credentials: Option<Credentials>,
    },
    /// `AUTH [username] password`.
    Auth(Credentials),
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
    /// `CLIENT TRACKING ON [OPTIN | OPTOUT]`, or `OFF`, which names nothing:
    /// tell the client when a key that it read may hold another value.
    Tracking(Option<Tracked>),
    /// `CLIENT CACHING YES | NO`.
    Caching(Caching),
    /// `CLIENT TRACKINGINFO`.
    TrackingInfo,
    /// `CLIENT GETREDIR`.
    Redirected,
    /// `COMMAND [COUNT | DOCS ...]`.
    Catalog(Catalog),
    /// `CONFIG GET ...`: no parameters are shown.
    ConfigGet,
    /// `INFO [section ...]`.
    Info,
    /// `CLUSTER ...`: what the gateways of the cluster are.
    Cluster(Asked),
    /// `READONLY`, `READWRITE` and `ASKING`, which change nothing: every
    /// gateway reads and writes the slots it owns, and none moves a slot
    /// a key at a time.
    Routing,
    /// `TIME`: the server's clock, or in a script the moment its shard
    /// applies it at, which every replica reads alike.
    Time,
}

impl Command {
    /// Whether a client may ask it before it showed who it is, as in Redis.
    pub(crate) const fn introduces(&self) -> bool {
        matches!(
            self,
            Self::Control(
                Control::Auth(_) | Control::Hello { .. } | Control::Quit | Control::Reset
            )
        )
    }

    /// Whether what `CLIENT CACHING` said before it holds for the command
    /// after it.
    pub(crate) const fn leaves_caching(&self) -> bool {
        matches!(
            self,
            Self::Multi(Multi::Begin)
                | Self::Control(
                    Control::SetName(_)
                        | Control::GetName
                        | Control::ClientId
                        | Control::SetInfo
                        | Control::Tracking(_)
                        | Control::Caching(_)
                        | Control::TrackingInfo
                        | Control::Redirected
                )
        )
    }
}

/// The reads of which `CLIENT TRACKING` tells a client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Tracked {
    /// Every one.
    Every,
    /// Those that `CLIENT CACHING YES` came before: `OPTIN`.
    Chosen,
    /// Those that `CLIENT CACHING NO` did not come before: `OPTOUT`.
    Others,
}

/// Whether the client keeps what its next command reads, as `CLIENT CACHING`
/// says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Caching {
    /// It does.
    Yes,
    /// It does not.
    No,
}

/// What `CLUSTER` asks about the cluster.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Asked {
    /// `CLUSTER SLOTS`: each run of slots and its gateway.
    Slots,
    /// `CLUSTER SHARDS`: each gateway and the slots it owns.
    Shards,
    /// `CLUSTER NODES`: each gateway and its slots, a line each.
    Nodes,
    /// `CLUSTER INFO`.
    Info,
    /// `CLUSTER MYID`: the id of the gateway asked.
    MyId,
    /// `CLUSTER KEYSLOT key`: the slot the key falls in.
    KeySlot(Vec<u8>),
}

/// What `HSET` and `HMSET` answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Added {
    /// How many fields it added: `HSET`.
    Count,
    /// `OK`: `HMSET`.
    Done,
}

/// What a command that reads a whole hash answers of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Whole {
    /// Each field and its value: `HGETALL`.
    Pairs,
    /// The fields: `HKEYS`.
    Fields,
    /// The values: `HVALS`.
    Values,
}

/// A command on a hash: a key that holds fields, each with a value.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Hash {
    /// `HSET key field value ...` and `HMSET`.
    Set {
        /// The key.
        key: Vec<u8>,
        /// Each field and its new value.
        pairs: Vec<(Vec<u8>, Vec<u8>)>,
        /// What to answer.
        added: Added,
    },
    /// `HSETNX key field value`.
    SetNx {
        /// The key.
        key: Vec<u8>,
        /// The field.
        field: Vec<u8>,
        /// Its value, if it has none.
        value: Vec<u8>,
    },
    /// `HGET key field`.
    Get {
        /// The key.
        key: Vec<u8>,
        /// The field.
        field: Vec<u8>,
    },
    /// `HMGET key field ...`.
    MGet {
        /// The key.
        key: Vec<u8>,
        /// The fields.
        fields: Vec<Vec<u8>>,
    },
    /// `HEXISTS key field`.
    Exists {
        /// The key.
        key: Vec<u8>,
        /// The field.
        field: Vec<u8>,
    },
    /// `HSTRLEN key field`.
    Strlen {
        /// The key.
        key: Vec<u8>,
        /// The field.
        field: Vec<u8>,
    },
    /// `HLEN key`.
    Len(Vec<u8>),
    /// `HDEL key field ...`.
    Del {
        /// The key.
        key: Vec<u8>,
        /// The fields.
        fields: Vec<Vec<u8>>,
    },
    /// `HINCRBY key field by [MIN n] [MAX n]`, the bounds Oleaph DB's own
    /// as for [`Command::IncrBy`].
    IncrBy {
        /// The key.
        key: Vec<u8>,
        /// The field.
        field: Vec<u8>,
        /// How much to add.
        by: i64,
        /// The range the sum must stay in.
        within: Bounds,
    },
    /// `HGETALL`, `HKEYS` and `HVALS`.
    All(Vec<u8>, Whole),
}

/// What `ZADD` counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Tally {
    /// The members it added.
    Added,
    /// The members it added or gave a new score: `CH`.
    Changed,
}

/// What a read of members answers of each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Shown {
    /// Its name.
    Names,
    /// Its name and score: `WITHSCORES`, `WITHSCORE`.
    Scores,
}

/// What a read of a sorted set by rank or score answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Reading {
    /// The members of a window: `ZRANGE` and its kin.
    Window(Shown),
    /// How many members score within bounds: `ZCOUNT`.
    Count,
    /// A member's rank, counted in this order: `ZRANK`, `ZREVRANK`.
    Rank(Order, Shown),
}

/// A command on a sorted set: a key that holds members, each with a
/// score, read in score order.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Sorted {
    /// `ZADD key [NX | XX] [GT | LT] [CH] score member ...`.
    Add {
        /// The key.
        key: Vec<u8>,
        /// Each score and member.
        pairs: Vec<(Score, Vec<u8>)>,
        /// When to write, by whether the member is there: `NX` is
        /// [`When::Absent`], `XX` [`When::Present`].
        when: When,
        /// Which scores replace one a member holds: `GT`, `LT`.
        beat: Beat,
        /// What to count.
        tally: Tally,
    },
    /// `ZINCRBY key by member`, and `ZADD ... INCR by member` with its
    /// conditions: the new score, or nil when they held it back.
    Incr {
        /// The key.
        key: Vec<u8>,
        /// The member.
        member: Vec<u8>,
        /// How much to add.
        by: Score,
        /// When to write, by whether the member is there.
        when: When,
        /// Which scores replace the one it holds.
        beat: Beat,
    },
    /// `ZREM key member ...`.
    Rem {
        /// The key.
        key: Vec<u8>,
        /// The members.
        members: Vec<Vec<u8>>,
    },
    /// `ZSCORE key member` and `ZMSCORE key member ...`.
    Scores {
        /// The key.
        key: Vec<u8>,
        /// The members.
        members: Vec<Vec<u8>>,
        /// Whether to answer one score or an array: `ZMSCORE`.
        many: Many,
    },
    /// `ZCARD key`.
    Card(Vec<u8>),
    /// `ZRANGE`, `ZCOUNT`, `ZRANK` and their kin: a read by rank or
    /// score.
    Read {
        /// The key.
        key: Vec<u8>,
        /// What to ask of the set.
        ask: Ask,
        /// What to answer.
        reading: Reading,
    },
}

/// Whether a command answers of one or of many.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Many {
    /// One: a value.
    One,
    /// Many: an array.
    Many,
}

/// A command the server runs.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Command {
    /// About the connection or the server.
    Control(Control),
    /// `MULTI`, `EXEC`, `DISCARD`, `WATCH` and `UNWATCH`.
    Multi(Multi),
    /// `GET key`.
    Get(Vec<u8>),
    /// `SET key value [NX | XX] [GET] [EX s | PX ms | EXAT s | PXAT ms |
    /// KEEPTTL]`, and `GETSET`, `SETEX`, `PSETEX`.
    Set {
        /// The key.
        key: Vec<u8>,
        /// Its new value.
        value: Vec<u8>,
        /// When to write: `NX` is [`When::Absent`], `XX`
        /// [`When::Present`].
        when: When,
        /// What to answer.
        answer: Answer,
        /// How long the value lives: lasting unless an expiry says
        /// otherwise, `KEEPTTL` as the value before.
        lives: Lives,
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
    /// `INCR`, `DECR`, `INCRBY` and `DECRBY`: add `by`, if the sum stays
    /// `within`. The bounds, `MIN n` and `MAX n` after the arguments, are
    /// Oleaph DB's own: a sum outside them writes nothing and answers nil,
    /// so `DECRBY stamina 10 MIN 0` spends only what is there.
    IncrBy {
        /// The key.
        key: Vec<u8>,
        /// How much to add.
        by: i64,
        /// The range the sum must stay in.
        within: Bounds,
    },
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
        /// The type of keys to answer, if not all.
        kind: Option<Vec<u8>>,
    },
    /// `KEYS pattern`.
    Keys(Pattern),
    /// `EXPIRE`, `PEXPIRE`, `EXPIREAT` and `PEXPIREAT`, with `NX`, `XX`,
    /// `GT` or `LT`; and `PERSIST`, which ends never, for a key that
    /// expires.
    Expire {
        /// The key.
        key: Vec<u8>,
        /// When its value's new lifetime ends.
        ends: Ends,
        /// When to give it.
        when: Renew,
    },
    /// `TTL`, `PTTL`, `EXPIRETIME` and `PEXPIRETIME`.
    Lifetime(Vec<u8>, Told),
    /// `GETEX key [EX s | PX ms | EXAT s | PXAT ms | PERSIST]`: the value,
    /// and a new lifetime if one is given.
    GetEx(Vec<u8>, Option<Ends>),
    /// A command on a hash.
    Hash(Hash),
    /// A command on a sorted set.
    Sorted(Sorted),
    /// A command on a set, which keeps its members in no order.
    Unsorted(Unsorted),
    /// A command on a list.
    List(List),
    /// A pop from lists that waits while they are empty.
    Blocking(Blocking),
    /// A command about channels, which carry messages to whoever
    /// listens and keep none.
    Channel(Channel),
    /// A command about Lua scripts.
    Eval(Eval),
}

/// A pop from lists that waits, up to its timeout, while they are empty:
/// `BLPOP`, `BRPOP`, `BLMOVE` and `BRPOPLPUSH`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Blocking {
    /// What it takes.
    pub taking: Taking,
    /// How long it waits at most: for ever when `None`.
    pub timeout: Option<Duration>,
}

/// What a [`Blocking`] pop takes.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Taking {
    /// `BLPOP` and `BRPOP key [key ...] timeout`: a value from the end
    /// `side` of the first list that holds one, answered with its key.
    Pop {
        /// The keys, tried in order.
        keys: Vec<Vec<u8>>,
        /// The end to take from.
        side: Side,
    },
    /// `BLMOVE source destination LEFT | RIGHT LEFT | RIGHT timeout` and
    /// `BRPOPLPUSH source destination timeout`: as `LMOVE`.
    Move {
        /// The list it takes from.
        source: Vec<u8>,
        /// The list it puts the value in.
        destination: Vec<u8>,
        /// The end of `source` to take from.
        from: Side,
        /// The end of `destination` to put it at.
        to: Side,
    },
}

/// What a connection listens on: a channel by name, or every channel a
/// pattern matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Listened {
    /// A channel: `SUBSCRIBE`.
    Channel,
    /// A pattern of channels: `PSUBSCRIBE`.
    Pattern,
}

/// A command about channels.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Channel {
    /// `SUBSCRIBE channel ...` and `PSUBSCRIBE pattern ...`: listen.
    Subscribe(Listened, Vec<Vec<u8>>),
    /// `UNSUBSCRIBE [channel ...]` and `PUNSUBSCRIBE [pattern ...]`:
    /// stop listening, on every one if none is named.
    Unsubscribe(Listened, Vec<Vec<u8>>),
    /// `PUBLISH channel message`.
    Publish(Vec<u8>, Vec<u8>),
    /// `PUBSUB CHANNELS [pattern]`: the channels someone listens on.
    Channels(Option<Pattern>),
    /// `PUBSUB NUMSUB [channel ...]`: how many listen on each.
    NumSub(Vec<Vec<u8>>),
    /// `PUBSUB NUMPAT`: how many patterns are listened on.
    NumPat,
}

/// A command about Lua scripts.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Eval {
    /// `EVAL script numkeys [key ...] [arg ...]` and `EVAL_RO`: run the
    /// script on the keys, given the arguments.
    Body {
        /// The script.
        body: Vec<u8>,
        /// The names of the keys it touches.
        keys: Vec<Vec<u8>>,
        /// What it is given.
        args: Vec<Vec<u8>>,
        /// Whether it may write: not by `EVAL_RO`.
        access: Access,
    },
    /// `EVALSHA sha1 numkeys [key ...] [arg ...]` and `EVALSHA_RO`: run
    /// the script of that digest, `None` when the words name no digest.
    Digest {
        /// The script's digest.
        digest: Option<oleaph_storage::Digest>,
        /// The names of the keys it touches.
        keys: Vec<Vec<u8>>,
        /// What it is given.
        args: Vec<Vec<u8>>,
        /// Whether it may write: not by `EVALSHA_RO`.
        access: Access,
    },
    /// `SCRIPT LOAD script`: keep the script, and answer its digest.
    Load(Vec<u8>),
    /// `SCRIPT EXISTS sha1 ...`: whether each script is kept.
    Exists(Vec<Option<oleaph_storage::Digest>>),
    /// `SCRIPT FLUSH [ASYNC | SYNC]`: keep none.
    Flush,
    /// A command about libraries of functions.
    Function(Function),
}

impl Eval {
    /// The names of the keys that the script or function it runs touches.
    pub(crate) fn keys(&self) -> &[Vec<u8>] {
        match self {
            Self::Body { keys, .. }
            | Self::Digest { keys, .. }
            | Self::Function(Function::Call { keys, .. }) => keys,
            Self::Load(_) | Self::Exists(_) | Self::Flush | Self::Function(_) => &[],
        }
    }
}

/// A command about libraries of functions, as Redis 7 keeps them.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Function {
    /// `FCALL function numkeys [key ...] [arg ...]` and `FCALL_RO`: run
    /// the function a library registers on the keys, given the
    /// arguments.
    Call {
        /// The function's name.
        name: Vec<u8>,
        /// The names of the keys it touches.
        keys: Vec<Vec<u8>>,
        /// What it is given.
        args: Vec<Vec<u8>>,
        /// Whether it may write.
        access: Access,
    },
    /// `FUNCTION LOAD [REPLACE] code`: keep the library, and answer its
    /// name.
    Load {
        /// The library's code.
        code: Vec<u8>,
        /// What becomes of a library of the same name.
        kept: Kept,
    },
    /// `FUNCTION DELETE library`: keep the library no more.
    Delete(Vec<u8>),
    /// `FUNCTION LIST [LIBRARYNAME pattern] [WITHCODE]`: the libraries
    /// whose names match, and their functions.
    List {
        /// What their names match, or all.
        matching: Option<Pattern>,
        /// Whether their code shows.
        code: Listed,
    },
    /// `FUNCTION FLUSH [ASYNC | SYNC]`: keep no library.
    Flush,
}

/// What becomes of a library of the name of one `FUNCTION LOAD` loads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Kept {
    /// It stays, and the load fails.
    Stays,
    /// The load replaces it: `REPLACE`.
    Replaced,
}

/// Whether `FUNCTION LIST` shows each library's code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Listed {
    /// It does not.
    Bare,
    /// It does: `WITHCODE`.
    WithCode,
}

/// How a command on several sets combines them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Combine {
    /// The members of every set: `SINTER`.
    Inter,
    /// The members of any set: `SUNION`.
    Union,
    /// The members of the first set that no other holds: `SDIFF`.
    Diff,
}

/// What a command that reads sets answers of them.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Gathered {
    /// The members: `SMEMBERS`, `SINTER`, `SUNION` and `SDIFF`.
    Members,
    /// How many members, counting no further than the limit, if any:
    /// `SINTERCARD`.
    Count(Option<u64>),
    /// A page of members, and the cursor of the next: `SSCAN`. A set is
    /// read whole, so the next cursor is 0.
    Page(Option<Pattern>),
    /// Members drawn at random: `SRANDMEMBER`.
    Sample(Sample),
}

/// How many members `SRANDMEMBER` draws, and whether one may come twice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Sample {
    /// One, as a value, or nil from an empty set: no count.
    One,
    /// As many different ones, or every one if there are fewer: a
    /// count of 0 or more.
    Distinct(u64),
    /// As many, each drawn anew: a negative count.
    Repeated(u64),
}

/// A command on a set: a key that holds members, each at most once, in
/// no order.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Unsorted {
    /// `SADD key member ...`.
    Add {
        /// The key.
        key: Vec<u8>,
        /// The members to add.
        members: Vec<Vec<u8>>,
    },
    /// `SREM key member ...`.
    Rem {
        /// The key.
        key: Vec<u8>,
        /// The members to remove.
        members: Vec<Vec<u8>>,
    },
    /// `SISMEMBER key member` and `SMISMEMBER key member ...`.
    Has {
        /// The key.
        key: Vec<u8>,
        /// The members asked about.
        members: Vec<Vec<u8>>,
        /// One answer or an array of them.
        many: Many,
    },
    /// `SCARD key`.
    Card(Vec<u8>),
    /// `SINTERSTORE`, `SUNIONSTORE` and `SDIFFSTORE`: the sets `keys`
    /// name, combined, written to `destination` in place of what it held.
    Store {
        /// Where the result goes.
        destination: Vec<u8>,
        /// The sets to combine, which lie in one slot with it.
        keys: Vec<Vec<u8>>,
        /// How to combine them.
        combine: Combine,
    },
    /// `SMOVE source destination member`.
    Move {
        /// The set it leaves.
        source: Vec<u8>,
        /// The set it joins.
        destination: Vec<u8>,
        /// The member.
        member: Vec<u8>,
    },
    /// `SPOP key [count]`: members removed at random.
    Pop {
        /// The key.
        key: Vec<u8>,
        /// One, answered as a value: or this many, answered as an array.
        count: Many,
        /// How many to remove.
        take: u64,
    },
    /// `SMEMBERS`, `SSCAN`, `SINTER`, `SUNION`, `SDIFF` and `SINTERCARD`:
    /// the sets `keys` name, read whole, and combined.
    Read {
        /// The keys, which lie in one slot.
        keys: Vec<Vec<u8>>,
        /// How to combine them.
        combine: Combine,
        /// What to answer.
        gathered: Gathered,
    },
}

/// Where `LPOS` looks for a value, and how many it answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Seek {
    /// Which match to answer first: the first is 1, the last -1 (`RANK`).
    pub rank: i64,
    /// How many matches to answer as an array, 0 for all; one as a value
    /// when `None` (`COUNT`).
    pub count: Option<u64>,
    /// How many values to look through at most, 0 for all (`MAXLEN`).
    pub most: u64,
}

/// A command on a list: a key that holds values in order, which may
/// repeat.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum List {
    /// `LPUSH`, `RPUSH`, `LPUSHX` and `RPUSHX key value ...`.
    Push {
        /// The key.
        key: Vec<u8>,
        /// The end to push at.
        side: Side,
        /// The values, pushed in turn.
        values: Vec<Vec<u8>>,
        /// When to push: [`When::Present`] for `LPUSHX`, only to a list
        /// that is there.
        when: When,
    },
    /// `LPOP` and `RPOP key [count]`.
    Pop {
        /// The key.
        key: Vec<u8>,
        /// The end to take from.
        side: Side,
        /// One, answered as a value: or many, answered as an array.
        count: Many,
        /// How many to take.
        take: u64,
    },
    /// `LLEN key`.
    Len(Vec<u8>),
    /// `LINDEX key index` and `LRANGE key start stop`: the values from
    /// `first` to `last`, counted back from the end when negative.
    Range {
        /// The key.
        key: Vec<u8>,
        /// The first index.
        first: i64,
        /// The last index.
        last: i64,
        /// One value, `LINDEX`, or an array of them, `LRANGE`.
        many: Many,
    },
    /// `LSET key index value`.
    Set {
        /// The key.
        key: Vec<u8>,
        /// Where, counted back from the end when negative.
        index: i64,
        /// The new value.
        value: Vec<u8>,
    },
    /// `LINSERT key BEFORE | AFTER pivot value`.
    Insert {
        /// The key.
        key: Vec<u8>,
        /// Before the pivot, [`Side::Front`], or after it.
        side: Side,
        /// The value to put it beside: the first that matches.
        pivot: Vec<u8>,
        /// The value.
        value: Vec<u8>,
    },
    /// `LREM key count value`.
    Rem {
        /// The key.
        key: Vec<u8>,
        /// How many to remove, from the front, or from the back when
        /// negative: 0 removes every one.
        count: i64,
        /// The value.
        value: Vec<u8>,
    },
    /// `LTRIM key start stop`.
    Trim {
        /// The key.
        key: Vec<u8>,
        /// The first index kept.
        start: i64,
        /// The last index kept.
        stop: i64,
    },
    /// `LMOVE source destination LEFT | RIGHT LEFT | RIGHT` and
    /// `RPOPLPUSH source destination`.
    Move {
        /// The list it leaves.
        source: Vec<u8>,
        /// The list it joins.
        destination: Vec<u8>,
        /// The end of the source to take from.
        from: Side,
        /// The end of the destination to push at.
        to: Side,
    },
    /// `LPOS key value [RANK rank] [COUNT count] [MAXLEN len]`.
    Pos {
        /// The key.
        key: Vec<u8>,
        /// The value looked for.
        value: Vec<u8>,
        /// Where to look, and how many to answer.
        seek: Seek,
    },
}
