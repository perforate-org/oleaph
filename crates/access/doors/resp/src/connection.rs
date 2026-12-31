//! One client's connection: the version of the protocol it speaks, its
//! name, and how each command it sends runs on the keys.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::{Duration, Instant};

mod eval;
mod hub;
mod indexed;
mod listen;
mod local;
mod plan;
mod settle;
mod tracking;

pub use self::local::Local;
use futures_util::future::join_all;
use oleaph_client::{Error, Ranking, Watched};
use oleaph_doors::listening::Relay;
use oleaph_storage::{
    Abort, Answer as Said, Deadline, End, Failure, Lifetime, Script, Span, group,
};
use parking_lot::Mutex;

use self::hub::Hub;
use self::listen::Listens;
use self::plan::{Alone, Plan, Read};
use self::tracking::{Tracking, Tracks};
use crate::command::{
    Ask, Blocking, Catalog, Channel, Combine, Command, Control, Eval, Gathered, List, Many, Multi,
    Reading, Taking, Told, Tracked, Whole,
};
use crate::keyspace::Keyspace;
use crate::part;
use crate::pattern::Pattern;
use crate::refusal::Refusal;
use crate::reply::{Protocol, Reply};

/// The most cursors a server keeps: past them, it forgets the oldest.
const MOST_CURSORS: usize = 1 << 16;

/// The most pages `KEYS` reads, about a gigabyte of keys and values:
/// past them it refuses, and the client should page with `SCAN`.
const MOST_PAGES: usize = 1 << 10;

/// The most keys and operations a row of commands run together takes:
/// past them, the rest of the row runs as another.
const MOST_ROW: usize = 256;

/// Commands in a row, waiting to run: plans that run together, then reads
/// that came after them, which run at once, each in a round trip of its
/// own. A plan that comes after reads runs once they ran.
#[derive(Debug, Default)]
struct Row {
    plans: Vec<Plan>,
    reads: Vec<Read>,
    /// The names of what the client keeps of what they read.
    kept: Vec<Vec<u8>>,
}

/// The version of Redis this server answers as, for clients that choose
/// what to send by it.
const REDIS_VERSION: &str = "7.4.0";

/// The most bytes of what a connection heard that it sends at once.
const MOST_HEARD: usize = 64 << 10;

/// What a server holds for all its connections: where each scan stands,
/// who listens on which channel, and where else what is published goes.
#[derive(Debug, Default)]
pub struct Server {
    cursors: Cursors,
    hub: Hub,
    tracking: Tracking,
    scripts: eval::Scripts,
    relay: Option<Arc<dyn Relay>>,
}

impl Server {
    /// A server that hands on what its clients publish through `relay`.
    #[must_use]
    pub fn relaying(relay: Arc<dyn Relay>) -> Self {
        Self {
            relay: Some(relay),
            ..Self::default()
        }
    }

    /// Runs `eval`, a command about Lua scripts, on `keyspace`, once
    /// `routed` finds a script's keys on one shard.
    async fn eval(
        &self,
        keyspace: &impl Keyspace,
        eval: Eval,
        routed: impl Fn(&[Vec<u8>]) -> Result<(), Refusal>,
    ) -> Result<Reply, Refusal> {
        self.scripts.eval(keyspace, eval, routed).await
    }

    /// Hands `message`, published on `channel` at another server, to the
    /// connections that listen on it here.
    pub fn hear(&self, channel: &[u8], message: &[u8]) {
        let _reached = self.hub.publish(channel, message);
    }

    /// A cursor for a scan that goes on at `start`.
    fn cursor(&self, start: Vec<u8>) -> u64 {
        self.cursors.keep(start)
    }

    /// Where the scan `cursor` names goes on, if this server gave it and
    /// still holds it.
    fn resumed(&self, cursor: u64) -> Option<Vec<u8>> {
        self.cursors.start(cursor)
    }

    /// Stops connection `id`, which listens on `listens`, listening on
    /// anything, and being told of what it read.
    fn quiet(&self, listens: &mut Listens, id: u64) {
        self.tracking.forget(id);
        listens.quiet(&self.hub, id);
    }

    /// Runs `channel`, a command about channels, for connection `id`,
    /// which listens on `listens`.
    fn channel(&self, listens: &mut Listens, id: u64, channel: Channel) -> Reply {
        let hub = &self.hub;
        match channel {
            Channel::Subscribe(listened, names) => listens.subscribe((hub, id), listened, names),
            Channel::Unsubscribe(listened, names) => {
                listens.unsubscribe((hub, id), listened, names)
            }
            Channel::Publish(channel, message) => Reply::count(self.publish(&channel, &message)),
            Channel::Channels(pattern) => Reply::Array(
                hub.channels(pattern.as_ref())
                    .into_iter()
                    .map(Reply::Bulk)
                    .collect(),
            ),
            Channel::NumSub(channels) => Reply::Map(
                channels
                    .into_iter()
                    .map(|name| {
                        let count = hub.listening(&name);
                        (Reply::Bulk(name), Reply::count(count))
                    })
                    .collect(),
            ),
            Channel::NumPat => Reply::count(hub.patterns()),
        }
    }

    /// Hands `message`, published on `channel` by a client, to the
    /// connections that listen on it here, and on through the relay: how
    /// many it reached here.
    fn publish(&self, channel: &[u8], message: &[u8]) -> usize {
        if let Some(relay) = &self.relay {
            relay.relay(channel, message);
        }
        self.hub.publish(channel, message)
    }
}

/// Where each `SCAN` a server answered stands: the key the next page
/// starts at, by cursor. A scan may go on over any connection, as with
/// Redis, so the cursors belong to the server.
#[derive(Debug, Default)]
struct Cursors {
    held: Mutex<Held>,
}

#[derive(Debug, Default)]
struct Held {
    /// The last cursor given.
    last: u64,
    starts: BTreeMap<u64, Vec<u8>>,
}

impl Cursors {
    /// A cursor for a scan that goes on at `start`.
    fn keep(&self, start: Vec<u8>) -> u64 {
        let mut held = self.held.lock();
        // Zero starts a scan, so it is never given.
        held.last = held.last.checked_add(1).unwrap_or(1);
        let cursor = held.last;
        let _replaced = held.starts.insert(cursor, start);
        if held.starts.len() > MOST_CURSORS {
            let _forgotten = held.starts.pop_first();
        }
        cursor
    }

    /// Where the scan `cursor` names goes on, if this server gave it and
    /// still holds it.
    fn start(&self, cursor: u64) -> Option<Vec<u8>> {
        if cursor == 0 {
            return Some(Vec::new());
        }
        self.held.lock().starts.get(&cursor).cloned()
    }
}

/// Whether a connection goes on after a reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum After {
    /// It reads the next request.
    Open,
    /// It closes, once the reply is sent.
    Close,
}

/// One client's connection to the keys `K`.
#[derive(Debug)]
pub struct Connection<'server, K> {
    /// The keys of the database it selected.
    keyspace: &'server K,
    /// The number of that database.
    database: u32,
    /// The databases it may select.
    selectable: Selectable<'server, K>,
    server: &'server Server,
    id: u64,
    protocol: Protocol,
    name: Option<Vec<u8>>,
    /// The commands queued since `MULTI`, if one is under way.
    queued: Option<Queue>,
    /// The keys `WATCH` named since the last `EXEC`, and the version they
    /// were watched at.
    watched: Option<Watched>,
    /// The channels and patterns it listens on.
    listens: Listens,
    /// Whether it is told of changes of what it reads.
    tracks: Tracks,
}

/// The keyspaces `SELECT` chooses among: database 0, which every client
/// starts in, and any others, each under its own number.
#[derive(Debug)]
pub struct Databases<K> {
    first: K,
    more: BTreeMap<NonZeroU32, K>,
}

impl<K> Databases<K> {
    /// Database 0 alone: `first`.
    #[must_use]
    pub const fn new(first: K) -> Self {
        Self {
            first,
            more: BTreeMap::new(),
        }
    }

    /// These databases and `keys` as database `number`, in place of any
    /// that had that number.
    #[must_use]
    pub fn numbered(mut self, number: NonZeroU32, keys: K) -> Self {
        drop(self.more.insert(number, keys));
        self
    }

    /// Database `number`, if there is one.
    #[must_use]
    pub fn get(&self, number: u32) -> Option<&K> {
        NonZeroU32::new(number).map_or(Some(&self.first), |number| self.more.get(&number))
    }
}

impl<K: Keyspace> Databases<K> {
    /// The connection numbered `id` to these databases, one of
    /// `server`'s, in database 0 until it selects another, as
    /// [`Connection::new`] is to one keyspace.
    #[must_use]
    pub fn connect<'server>(
        &'server self,
        server: &'server Server,
        id: u64,
    ) -> Connection<'server, K> {
        Connection::selecting(Selectable::Among(self), &self.first, server, id)
    }
}

/// The databases a connection may select.
#[derive(Debug)]
enum Selectable<'server, K> {
    /// Database 0 alone.
    Only(&'server K),
    /// These.
    Among(&'server Databases<K>),
}

impl<'server, K> Selectable<'server, K> {
    /// Database `number`, if there is one.
    fn get(&self, number: u32) -> Option<&'server K> {
        match *self {
            Self::Only(keyspace) => (number == 0).then_some(keyspace),
            Self::Among(databases) => databases.get(number),
        }
    }
}

/// How long a blocked client waits for a write before it tries its pop
/// again, at most: less than its gateway waits for a node to answer.
const MOST_WAIT: Duration = Duration::from_secs(2);

/// The pops a blocking pop tries in turn, and how it answers.
#[derive(Debug)]
struct Tries {
    /// The lists it takes from, in order.
    sources: Vec<Vec<u8>>,
    /// The pop from each.
    commands: Vec<Command>,
    /// How it answers.
    answer: Took,
}

/// How a blocking pop answers.
#[derive(Debug, Clone, Copy)]
enum Took {
    /// With the key a value came from and the value, or a nil array:
    /// `BLPOP`.
    Keyed,
    /// With the value, or nil: `BLMOVE`.
    Value,
}

impl Took {
    /// What it answers once a pop from `source` replied `reply`.
    fn took(self, source: &[u8], reply: Reply) -> Reply {
        match (self, reply) {
            (Self::Keyed, Reply::Bulk(value)) => {
                Reply::Array(vec![Reply::Bulk(source.to_vec()), Reply::Bulk(value)])
            }
            (Self::Keyed | Self::Value, reply) => reply,
        }
    }

    /// What it answers once its timeout passed.
    const fn timed_out(self) -> Reply {
        match self {
            Self::Keyed => Reply::NilArray,
            Self::Value => Reply::Nil,
        }
    }
}

impl Tries {
    fn of(taking: Taking) -> Self {
        match taking {
            Taking::Pop { keys, side } => Self {
                commands: keys
                    .iter()
                    .map(|key| {
                        Command::List(List::Pop {
                            key: key.clone(),
                            side,
                            count: Many::One,
                            take: 1,
                        })
                    })
                    .collect(),
                sources: keys,
                answer: Took::Keyed,
            },
            Taking::Move {
                source,
                destination,
                from,
                to,
            } => Self {
                commands: vec![Command::List(List::Move {
                    source: source.clone(),
                    destination,
                    from,
                    to,
                })],
                sources: vec![source],
                answer: Took::Value,
            },
        }
    }
}

/// The commands a transaction queued.
#[derive(Debug)]
enum Queue {
    /// Every one so far, to run at `EXEC`.
    Sound(Vec<Plan>),
    /// One was refused: `EXEC` discards the transaction.
    Spoiled,
}

/// Refuses `command` unless a script may run it where the keys are: a
/// command that touches keys, or reads a value whole. What waits, pages
/// through every key, speaks of the connection or listens on channels
/// runs only at a gateway.
fn scripted(command: &Command) -> Result<(), Refusal> {
    match Plan::of(command.clone()) {
        Ok(_)
        | Err(
            Alone::Read(_) | Alone::Store(..) | Alone::Move(..) | Alone::Control(Control::Time),
        ) => Ok(()),
        Err(
            Alone::Control(_)
            | Alone::Multi(_)
            | Alone::Scan { .. }
            | Alone::Keys(_)
            | Alone::Channel(_)
            | Alone::Eval(_)
            | Alone::Blocking(_),
        ) => Err(Refusal::NotFromScript),
    }
}

impl<'server, K: Keyspace> Connection<'server, K> {
    /// The connection numbered `id` to `keyspace`, database 0 and the
    /// only one it may select, one of `server`'s, which holds its scans
    /// and channels. Each connection of a server has an id of its own. It
    /// speaks RESP2 until `HELLO 3`.
    #[must_use]
    pub fn new(keyspace: &'server K, server: &'server Server, id: u64) -> Self {
        Self::selecting(Selectable::Only(keyspace), keyspace, server, id)
    }

    fn selecting(
        selectable: Selectable<'server, K>,
        keyspace: &'server K,
        server: &'server Server,
        id: u64,
    ) -> Self {
        Self {
            keyspace,
            database: 0,
            selectable,
            server,
            id,
            protocol: Protocol::Resp2,
            name: None,
            queued: None,
            watched: None,
            listens: Listens::default(),
            tracks: Tracks::Off,
        }
    }

    /// Waits until the connection hears something on a channel it
    /// listens on, which is never while it listens on none, then appends
    /// what it heard, and what else waits, as pushes. Whether it goes
    /// on: it closes when it fell too far behind.
    pub async fn heard(&mut self, out: &mut Vec<u8>) -> After {
        let Some(first) = self.listens.heard().await else {
            return After::Close;
        };
        first.encode(self.protocol, out);
        while out.len() < MOST_HEARD {
            match self.listens.ready() {
                Ok(Some(reply)) => reply.encode(self.protocol, out),
                Ok(None) => break,
                Err(_behind) => return After::Close,
            }
        }
        After::Open
    }

    /// The version of the protocol it speaks.
    #[must_use]
    pub const fn protocol(&self) -> Protocol {
        self.protocol
    }

    /// The keys of the database it selected.
    pub(crate) const fn keyspace(&self) -> &'server K {
        self.keyspace
    }

    /// Runs `command`: its reply, and whether the connection goes on.
    pub async fn run(&mut self, command: Command) -> (Reply, After) {
        let mut replies = self.run_all(vec![Ok(command)]).await;
        replies
            .pop()
            .unwrap_or_else(|| (Reply::from(unexpected(None)), After::Open))
    }

    /// Runs `commands`, which came in a row, in their order: the reply to
    /// each, and whether the connection goes on after it. None runs after
    /// one that closes the connection. A request that could not be read
    /// as a command is refused in its place.
    ///
    /// Commands in a row that touch keys run together, as one: when they
    /// only read, they read their keys at one version of each shard;
    /// otherwise their operations run in one script, in order, where their
    /// keys lie on one shard. When they cannot, as when their keys lie on
    /// several shards or an operation fails, each runs on its own. Reads
    /// of values other than strings in a row, as `SMEMBERS`, each take a
    /// round trip of their own, all at once.
    pub async fn run_all(
        &mut self,
        commands: Vec<Result<Command, Refusal>>,
    ) -> Vec<(Reply, After)> {
        let mut replies = Vec::with_capacity(commands.len());
        let mut row = Row::default();
        for command in commands {
            if self.step(command, &mut row, &mut replies).await == After::Close {
                return replies;
            }
        }
        self.run_row(&mut row, &mut replies).await;
        replies
    }

    /// Takes `command`, the next of a row: adds it to `row` when it can
    /// run with the others, or runs the row and then it. Whether the
    /// connection goes on.
    async fn step(
        &mut self,
        command: Result<Command, Refusal>,
        row: &mut Row,
        replies: &mut Vec<(Reply, After)>,
    ) -> After {
        if self.queued.is_some() {
            self.run_row(row, replies).await;
            let (reply, after) = self.in_multi(command).await;
            replies.push((reply, after));
            if self.queued.is_none() {
                self.tracks = self.tracks.after();
            }
            return after;
        }
        let command = match self.heed(command) {
            Ok(command) => command,
            Err(reply) => {
                self.run_row(row, replies).await;
                replies.push((reply, After::Open));
                return After::Open;
            }
        };
        let tracks = self.tracks;
        // What `CLIENT CACHING` said holds for a whole transaction, and
        // `CLIENT` asks about it.
        if !matches!(&command, Ok(command) if command.leaves_caching()) {
            self.tracks = tracks.after();
        }
        match command.map(Plan::of) {
            Ok(Ok(plan)) => {
                self.take(plan, tracks, row, replies).await;
                After::Open
            }
            Ok(Err(Alone::Read(read))) => {
                if tracks.has_next() {
                    row.kept.extend(read.names().map(<[u8]>::to_vec));
                }
                row.reads.push(read);
                After::Open
            }
            Err(refusal) => {
                self.run_row(row, replies).await;
                replies.push((Reply::from(refusal), After::Open));
                After::Open
            }
            Ok(Err(alone)) => {
                self.run_row(row, replies).await;
                if let Alone::Eval(eval) = &alone
                    && tracks.has_next()
                {
                    self.keep(eval.keys().to_vec()).await;
                }
                let (reply, after) = self.alone(alone).await;
                replies.push((reply, after));
                after
            }
        }
    }

    /// Adds `plan` to `row`, once the reads before it ran, or refuses it
    /// once the row ran when its keys lie elsewhere.
    async fn take(
        &self,
        plan: Plan,
        tracks: Tracks,
        row: &mut Row,
        replies: &mut Vec<(Reply, After)>,
    ) {
        if let Err(refusal) = self.routed(plan.keys()) {
            self.run_row(row, replies).await;
            replies.push((Reply::from(refusal), After::Open));
            return;
        }
        if !row.reads.is_empty() {
            self.run_row(row, replies).await;
        }
        let width: usize = row.plans.iter().map(Plan::width).sum();
        if width.saturating_add(plan.width()) > MOST_ROW {
            self.run_row(row, replies).await;
        }
        if tracks.has_next() {
            row.kept.extend(plan.read_names());
        }
        row.plans.push(plan);
    }

    /// Has the client told once any of `names`, which it is about to read
    /// and keep, changes.
    async fn keep(&self, names: Vec<Vec<u8>>) {
        if let Some(inbox) = self.listens.inbox()
            && !names.is_empty()
        {
            let place = (self.database, self.keyspace);
            self.server
                .tracking
                .read((self.id, inbox), place, names)
                .await;
        }
    }

    /// Runs the commands of `row`, emptying it, and adds their replies to
    /// `replies`: its plans together, then its reads at once, at most
    /// [`MOST_ROW`] at a time.
    async fn run_row(&self, row: &mut Row, replies: &mut Vec<(Reply, After)>) {
        self.keep(std::mem::take(&mut row.kept)).await;
        self.run_plans(&mut row.plans, replies).await;
        for reads in std::mem::take(&mut row.reads).chunks(MOST_ROW) {
            let answered = join_all(reads.iter().map(|read| self.read(read.clone()))).await;
            replies.extend(answered.into_iter().map(|reply| (reply, After::Open)));
        }
    }

    /// Runs `plans` together, emptying them, and adds their replies to
    /// `replies`.
    async fn run_plans(&self, plans: &mut Vec<Plan>, replies: &mut Vec<(Reply, After)>) {
        let plans = std::mem::take(plans);
        let answered = match plans.as_slice() {
            [] => Vec::new(),
            [plan] => vec![self.run_one(plan).await],
            [..] => self.run_together(&plans).await,
        };
        replies.extend(answered.into_iter().map(|reply| (reply, After::Open)));
    }

    /// Runs `plans`, two or more: on each shard they lie on at once, as
    /// a pipeline asks nothing more of them, rather than as one
    /// transaction across the shards.
    async fn run_together(&self, plans: &[Plan]) -> Vec<Reply> {
        let Some(places) = plan::by_shard(plans, |key| self.keyspace.shard(key)) else {
            return self.run_as_one(plans).await;
        };
        let ran = join_all(places.into_values().map(|on_shard| async move {
            let group: Vec<Plan> = on_shard
                .iter()
                .filter_map(|&place| plans.get(place).cloned())
                .collect();
            let replies = match group.as_slice() {
                [plan] => vec![self.run_one(plan).await],
                [..] => self.run_as_one(&group).await,
            };
            on_shard.into_iter().zip(replies)
        }))
        .await;
        let mut answered: Vec<(usize, Reply)> = ran.into_iter().flatten().collect();
        answered.sort_by_key(|&(place, _)| place);
        answered.into_iter().map(|(_, reply)| reply).collect()
    }

    /// Runs `plans`, two or more, as one: each on its own when they
    /// cannot.
    async fn run_as_one(&self, plans: &[Plan]) -> Vec<Reply> {
        let ran = if let Some(keys) = plan::reads(plans) {
            self.keyspace
                .get_all(&keys)
                .await
                .map(|values| plan::replies_read(plans, values))
        } else if let Some(batch) = plan::writes(plans) {
            self.keyspace
                .write(batch)
                .await
                .map(|()| plan::replies_ran(plans, &[]))
        } else {
            let script = plans
                .iter()
                .flat_map(Plan::ops)
                .fold(Script::new(), Script::then);
            self.keyspace
                .run(script)
                .await
                .map(|answers| plan::replies_ran(plans, &answers))
        };
        match ran {
            Ok(replies) => replies
                .into_iter()
                .map(|reply| reply.unwrap_or_else(Reply::from))
                .collect(),
            // Nothing was written: each runs on its own.
            Err(Error::Scattered | Error::Refused(Abort::Failed(_))) => {
                let mut replies = Vec::with_capacity(plans.len());
                for plan in plans {
                    replies.push(self.run_one(plan).await);
                }
                replies
            }
            Err(error) => plans
                .iter()
                .map(|_| Reply::from(Refusal::from(error.clone())))
                .collect(),
        }
    }

    /// Runs `plan` on its own.
    async fn run_one(&self, plan: &Plan) -> Reply {
        let alone = std::slice::from_ref(plan);
        let replied = if let Some(keys) = plan::reads(alone) {
            match self.keyspace.get_all(&keys).await {
                Ok(values) => plan.reply_read(values),
                Err(error) => Err(error.into()),
            }
        } else if let Some(batch) = plan::writes(alone) {
            match self.keyspace.write(batch).await {
                Ok(()) => plan.reply_ran(&[]),
                Err(error) => Err(error.into()),
            }
        } else {
            let ops = plan.ops();
            let script = ops.iter().cloned().fold(Script::new(), Script::then);
            match self.keyspace.run(script).await {
                Ok(answers) => plan.reply_ran(&answers),
                // A command alone that would leave its bounds wrote
                // nothing, as `SET NX` on a key that holds one.
                Err(Error::Refused(Abort::Failed(Failure::OutOfBounds(_)))) => Ok(Reply::Nil),
                Err(Error::Scattered) => self.scattered(plan).await,
                Err(error) => Err(error.into()),
            }
        };
        replied.unwrap_or_else(Reply::from)
    }

    /// Runs `plan`, whose operations touch keys on several shards: the
    /// part on each Redis key on its own, as `DEL` of several keys does.
    async fn scattered(&self, plan: &Plan) -> Result<Reply, Refusal> {
        let Some(parts) = plan.parts() else {
            return Err(Refusal::CrossSlot);
        };
        let mut answers = Vec::with_capacity(plan.width());
        for part in parts {
            let script = part.iter().cloned().fold(Script::new(), Script::then);
            answers.extend(self.keyspace.run(script).await?);
        }
        plan.reply_ran(&answers)
    }

    /// Takes `command`, which came while a transaction is under way:
    /// queues a command that touches keys, and runs those that end the
    /// transaction or are about it.
    async fn in_multi(&mut self, command: Result<Command, Refusal>) -> (Reply, After) {
        let queued = || Reply::Status(Cow::Borrowed("QUEUED"));
        let reply = match command {
            Ok(Command::Multi(Multi::Begin)) => Refusal::Nested.into(),
            Ok(Command::Multi(Multi::Watch(_))) => Refusal::WatchInside.into(),
            Ok(Command::Multi(Multi::Exec)) => self.exec().await,
            Ok(Command::Multi(Multi::Discard)) => {
                self.queued = None;
                self.watched = None;
                Reply::OK
            }
            // As in Redis, it changes nothing once the transaction began.
            Ok(Command::Multi(Multi::Unwatch)) => queued(),
            Ok(Command::Control(Control::Quit)) => return (Reply::OK, After::Close),
            Ok(Command::Control(Control::Reset)) => self.control(Control::Reset),
            Ok(command) => match Plan::of(command) {
                Ok(plan) => {
                    // One slot for the whole transaction, as Redis Cluster
                    // asks.
                    let refused = match &self.queued {
                        Some(Queue::Sound(before)) => {
                            let keys = before.iter().flat_map(Plan::keys).chain(plan.keys());
                            self.routed(keys).err()
                        }
                        Some(Queue::Spoiled) | None => None,
                    };
                    if let Some(refusal) = refused {
                        return (self.spoil(refusal), After::Open);
                    }
                    if let Some(Queue::Sound(plans)) = &mut self.queued {
                        plans.push(plan);
                    }
                    queued()
                }
                Err(_) => self.spoil(Refusal::Unqueued),
            },
            Err(refusal) => self.spoil(refusal),
        };
        (reply, After::Open)
    }

    /// Refuses a command of the transaction under way, which `EXEC` then
    /// discards.
    fn spoil(&mut self, refusal: Refusal) -> Reply {
        self.queued = Some(Queue::Spoiled);
        refusal.into()
    }

    /// Runs the transaction under way: its commands as one script on the
    /// shard that holds their keys, which runs only if the keys watched
    /// still read as they did. Each command's reply, in order; nil when
    /// what was watched changed. Where an operation fails, as `INCR` on a
    /// value that is no number, nothing is written and `EXEC` fails:
    /// Redis would run the others.
    async fn exec(&mut self) -> Reply {
        let watched = self.watched.take();
        let plans = match self.queued.take() {
            Some(Queue::Sound(plans)) => plans,
            Some(Queue::Spoiled) | None => return Refusal::ExecAbort.into(),
        };
        // With nothing queued, what was watched may still have changed: a
        // client that read ahead of `MULTI` learns here whether it read
        // everything as of one moment.
        if plans.is_empty() && watched.is_none() {
            return Reply::Array(Vec::new());
        }
        if self.tracks.has_next() {
            let names = plans.iter().flat_map(Plan::read_names).collect();
            self.keep(names).await;
        }
        let script = plans
            .iter()
            .flat_map(Plan::ops)
            .fold(Script::new(), Script::then);
        let ran = match watched {
            Some(watched) => self.keyspace.run_watching(script, watched).await,
            None => self.keyspace.run(script).await,
        };
        match ran {
            Ok(answers) => Reply::Array(
                plan::replies_ran(&plans, &answers)
                    .into_iter()
                    .map(|reply| reply.unwrap_or_else(Reply::from))
                    .collect(),
            ),
            Err(error) if error.is_outdated() => Reply::NilArray,
            Err(Error::Scattered) => Refusal::CrossSlot.into(),
            Err(error) => Refusal::from(error).into(),
        }
    }

    /// Runs a command about transactions outside one.
    async fn multi(&mut self, multi: Multi) -> Result<Reply, Refusal> {
        match multi {
            Multi::Begin => {
                self.queued = Some(Queue::Sound(Vec::new()));
                Ok(Reply::OK)
            }
            Multi::Exec => Err(Refusal::WithoutMulti("EXEC")),
            Multi::Discard => Err(Refusal::WithoutMulti("DISCARD")),
            Multi::Watch(names) => {
                // A write to a hash's field writes its head too.
                let keys: Vec<_> = names.iter().flat_map(|name| part::kinds(name)).collect();
                self.routed(keys.iter().map(Vec::as_slice))?;
                let now = self.watch(&keys).await?;
                self.watched = Some(match self.watched.take() {
                    Some(before) => before.and(now),
                    None => now,
                });
                Ok(Reply::OK)
            }
            Multi::Unwatch => {
                self.watched = None;
                Ok(Reply::OK)
            }
        }
    }

    /// Runs a command that touches no key, or reads a page at a time.
    async fn alone(&mut self, alone: Alone) -> (Reply, After) {
        let reply = match alone {
            Alone::Control(Control::Quit) => return (Reply::OK, After::Close),
            Alone::Control(control) => Ok(self.control(control)),
            Alone::Multi(multi) => self.multi(multi).await,
            Alone::Scan {
                cursor,
                pattern,
                kind,
            } => self.scan(cursor, pattern.as_ref(), kind.as_deref()).await,
            Alone::Keys(pattern) => self.keys(&pattern).await,
            Alone::Read(read) => Ok(self.read(read).await),
            Alone::Channel(channel) => Ok(self.server.channel(&mut self.listens, self.id, channel)),
            Alone::Eval(asked) => {
                let routed = |names: &[Vec<u8>]| {
                    let prefixes: Vec<_> = names.iter().map(|name| group::prefix(name)).collect();
                    self.routed(prefixes.iter().map(Vec::as_slice))
                };
                self.server.eval(self.keyspace, asked, routed).await
            }
            Alone::Blocking(blocking) => self.block(blocking).await,
            Alone::Store(destination, names, combine) => {
                let every = std::iter::once(&destination).chain(&names);
                let prefixes: Vec<_> = every.map(|name| group::prefix(name)).collect();
                match self.routed(prefixes.iter().map(Vec::as_slice)) {
                    Ok(()) => self.store(&destination, &names, combine).await,
                    Err(refusal) => Err(refusal),
                }
            }
            Alone::Move(source, destination, member) => {
                let prefixes = [group::prefix(&source), group::prefix(&destination)];
                match self.routed(prefixes.iter().map(Vec::as_slice)) {
                    Ok(()) => self.moved(&source, &destination, &member).await,
                    Err(refusal) => Err(refusal),
                }
            }
        };
        (reply.unwrap_or_else(Reply::from), After::Open)
    }

    /// Runs `blocking`: tries its pop, and while the lists are empty waits
    /// for a write to them and tries again, until it takes a value or its
    /// timeout passes.
    async fn block(&self, blocking: Blocking) -> Result<Reply, Refusal> {
        let tries = Tries::of(blocking.taking);
        let prefixes: Vec<_> = tries
            .sources
            .iter()
            .map(|name| group::prefix(name))
            .collect();
        self.routed(prefixes.iter().map(Vec::as_slice))?;
        // Each write that changes a list writes its head, which counts its
        // values.
        let heads: Vec<_> = tries
            .sources
            .iter()
            .map(|name| part::list(name).head().to_vec())
            .collect();
        let now = Instant::now();
        let until = blocking
            .timeout
            .map(|timeout| now.checked_add(timeout).unwrap_or(now));
        loop {
            if let Some(reply) = self.try_pops(&tries).await {
                return Ok(reply);
            }
            let within = match until {
                None => MOST_WAIT,
                Some(until) => match until.saturating_duration_since(Instant::now()) {
                    Duration::ZERO => return Ok(tries.answer.timed_out()),
                    left => left.min(MOST_WAIT),
                },
            };
            self.keyspace.blocked(&heads, within).await?;
        }
    }

    /// Tries each pop of `tries` in turn: the reply of the first that took
    /// a value or failed, or `None` when every list was empty.
    async fn try_pops(&self, tries: &Tries) -> Option<Reply> {
        for (source, command) in tries.sources.iter().zip(&tries.commands) {
            let reply = match Plan::of(command.clone()) {
                Ok(plan) => self.run_one(&plan).await,
                Err(_) => Refusal::Unqueued.into(),
            };
            if reply != Reply::Nil {
                return Some(tries.answer.took(source, reply));
            }
        }
        None
    }

    /// Runs `read`, in a round trip of its own.
    async fn read(&self, read: Read) -> Reply {
        let prefixes: Vec<_> = read.names().map(group::prefix).collect();
        if let Err(refusal) = self.routed(prefixes.iter().map(Vec::as_slice)) {
            return refusal.into();
        }
        let replied = match read {
            Read::Whole(name, whole) => self.whole(&name, whole).await,
            Read::Ranking(name, ask, reading) => self.ranking(&name, ask, reading).await,
            Read::Gather(names, combine, gathered) => self.gather(&names, combine, gathered).await,
            Read::Index(name, first, last, many) => {
                indexed::index(self.keyspace, &name, (first, last), many).await
            }
            Read::Seek(name, value, seek) => {
                indexed::seek(self.keyspace, &name, &value, seek).await
            }
        };
        replied.unwrap_or_else(Reply::from)
    }

    /// `command`, as a connection that listens on channels in RESP2
    /// takes it, or the reply in its place: there, it takes only the
    /// commands about listening, `QUIT` and `RESET`, and `PING` answers
    /// as an array.
    fn heed(&self, command: Result<Command, Refusal>) -> Result<Result<Command, Refusal>, Reply> {
        if self.protocol == Protocol::Resp3 || self.listens.count() == 0 {
            return Ok(command);
        }
        match command {
            Ok(Command::Control(Control::Ping(message))) => Err(Reply::Array(vec![
                Reply::text("pong"),
                Reply::Bulk(message.unwrap_or_default()),
            ])),
            Ok(
                Command::Channel(Channel::Subscribe(..) | Channel::Unsubscribe(..))
                | Command::Control(Control::Quit | Control::Reset),
            )
            | Err(_) => Ok(command),
            Ok(_other) => Err(Refusal::Listening.into()),
        }
    }

    /// Selects database `number`, for the commands after. Not while keys
    /// of another are watched: a transaction runs in one database, and
    /// could not see them change.
    fn select(&mut self, asked: i64) -> Result<(), Refusal> {
        let number = u32::try_from(asked).map_err(|_| Refusal::Database)?;
        let keyspace = self.selectable.get(number).ok_or(Refusal::Database)?;
        if number != self.database && self.watched.is_some() {
            return Err(Refusal::SelectWatched);
        }
        self.keyspace = keyspace;
        self.database = number;
        Ok(())
    }

    /// Runs a command about the connection or the server, which touches
    /// no key.
    fn control(&mut self, control: Control) -> Reply {
        match control {
            Control::Ping(None) => Reply::Status(Cow::Borrowed("PONG")),
            Control::Ping(Some(message)) | Control::Echo(message) => Reply::Bulk(message),
            Control::Hello { protocol, name } => {
                if let Some(protocol) = protocol {
                    self.speak(protocol);
                }
                if name.is_some() {
                    self.name = name;
                }
                self.hello()
            }
            Control::Auth => Refusal::Password.into(),
            Control::Select(number) => self.select(number).map_or_else(Reply::from, |()| Reply::OK),
            Control::SetInfo | Control::Quit | Control::Routing => Reply::OK,
            Control::Tracking(None) => {
                self.untrack();
                Reply::OK
            }
            Control::Tracking(Some(tracked)) => self.track(tracked).unwrap_or_else(Reply::from),
            Control::Caching(caching) => match self.tracks.caching(caching) {
                Ok(tracks) => {
                    self.tracks = tracks;
                    Reply::OK
                }
                Err(refusal) => refusal.into(),
            },
            Control::TrackingInfo => self.tracks.info(),
            Control::Redirected => self.tracks.redirected(),
            Control::Time => {
                let now = self.keyspace.time();
                Reply::Array(vec![
                    Reply::Bulk(now.as_secs().to_string().into_bytes()),
                    Reply::Bulk(now.subsec_micros().to_string().into_bytes()),
                ])
            }
            Control::Reset => {
                self.untrack();
                self.server.quiet(&mut self.listens, self.id);
                if let Some(first) = self.selectable.get(0) {
                    self.keyspace = first;
                    self.database = 0;
                }
                self.protocol = Protocol::Resp2;
                self.name = None;
                self.queued = None;
                self.watched = None;
                Reply::Status(Cow::Borrowed("RESET"))
            }
            Control::SetName(name) => {
                self.name = Some(name);
                Reply::OK
            }
            Control::GetName => Reply::value(self.name.clone()),
            Control::ClientId => Reply::Integer(i64::try_from(self.id).unwrap_or(i64::MAX)),
            Control::Catalog(Catalog::List) => Reply::Array(Vec::new()),
            Control::Catalog(Catalog::Count) => Reply::Integer(0),
            Control::Catalog(Catalog::Docs) | Control::ConfigGet => Reply::Map(Vec::new()),
            Control::Info => Reply::text(&format!(
                "# Server\r\nredis_version:{REDIS_VERSION}\r\nserver_name:oleaph\r\nredis_mode:{}\r\n\
                 \r\n# Cluster\r\ncluster_enabled:{}\r\n",
                self.mode(),
                u8::from(self.keyspace.cluster().is_some())
            )),
            Control::Cluster(asked) => self.keyspace.cluster().map_or_else(
                || Refusal::NoCluster.into(),
                |cluster| cluster.answer(&asked),
            ),
        }
    }

    /// Tells the client from now on of changes of what it reads, as `tracked`
    /// says.
    fn track(&mut self, tracked: Tracked) -> Result<Reply, Refusal> {
        if self.protocol == Protocol::Resp2 {
            return Err(Refusal::TracksUntold);
        }
        self.tracks = self.tracks.on(tracked)?;
        let _inbox = self.listens.open();
        Ok(Reply::OK)
    }

    /// Speaks `protocol` from now on, which may have no way to tell the
    /// client of changes.
    fn speak(&mut self, protocol: Protocol) {
        self.protocol = protocol;
        if protocol == Protocol::Resp2 {
            self.untrack();
        }
    }

    /// Tells the client no more of changes of what it read.
    fn untrack(&mut self) {
        self.tracks = Tracks::Off;
        self.server.tracking.forget(self.id);
    }

    /// Whether its gateway serves the keys as one Redis server or as a
    /// node of a Redis Cluster, as `INFO` and `HELLO` name it.
    fn mode(&self) -> &'static str {
        if self.keyspace.cluster().is_some() {
            "cluster"
        } else {
            "standalone"
        }
    }

    /// Whether this gateway takes a command on `keys`: refused when they
    /// fall in several slots, or their slot belongs to another gateway,
    /// where its gateway is a node of a cluster.
    fn routed<'key>(&self, keys: impl IntoIterator<Item = &'key [u8]>) -> Result<(), Refusal> {
        let Some(cluster) = self.keyspace.cluster() else {
            return Ok(());
        };
        let mut slots = keys.into_iter().filter_map(group::slot);
        let Some(slot) = slots.next() else {
            return Ok(());
        };
        if slots.any(|other| other != slot) {
            return Err(Refusal::CrossSlot);
        }
        cluster.moved(slot).map_or(Ok(()), Err)
    }

    /// What `HELLO` answers: who the server is, and how the connection
    /// speaks to it.
    fn hello(&self) -> Reply {
        let id = i64::try_from(self.id).unwrap_or(i64::MAX);
        Reply::Map(vec![
            (Reply::text("server"), Reply::text("oleaph")),
            (Reply::text("version"), Reply::text(REDIS_VERSION)),
            (Reply::text("proto"), Reply::Integer(self.protocol.number())),
            (Reply::text("id"), Reply::Integer(id)),
            (Reply::text("mode"), Reply::text(self.mode())),
            (Reply::text("role"), Reply::text("master")),
            (Reply::text("modules"), Reply::Array(Vec::new())),
        ])
    }

    async fn scan(
        &self,
        cursor: u64,
        pattern: Option<&Pattern>,
        kind: Option<&[u8]>,
    ) -> Result<Reply, Refusal> {
        let start = self.server.resumed(cursor).ok_or(Refusal::Cursor)?;
        let (entries, next) = self.keyspace.page(&start).await?.into_parts();
        let keys = names(entries)
            .filter(|(name, held)| {
                kind.is_none_or(|kind| kind.eq_ignore_ascii_case(held.name().as_bytes()))
                    && pattern.is_none_or(|pattern| pattern.matches(name))
            })
            .map(|(name, _)| Reply::Bulk(name))
            .collect();
        let next = next.map_or(0, |next| self.server.cursor(next));
        Ok(Reply::Array(vec![
            Reply::text(&next.to_string()),
            Reply::Array(keys),
        ]))
    }

    /// `HGETALL` and its kin: every key of the Redis key `name`, read as
    /// one range at one version, so its kinds and fields agree.
    async fn whole(&self, name: &[u8], whole: Whole) -> Result<Reply, Refusal> {
        let fields = self.members(name, part::Kind::Hash).await?.into_iter();
        Ok(match whole {
            Whole::Pairs => Reply::Map(
                fields
                    .map(|(field, value)| (Reply::Bulk(field), Reply::Bulk(value)))
                    .collect(),
            ),
            Whole::Fields => Reply::Array(fields.map(|(field, _)| Reply::Bulk(field)).collect()),
            Whole::Values => Reply::Array(fields.map(|(_, value)| Reply::Bulk(value)).collect()),
        })
    }

    /// `SMEMBERS` and its kin: the sets `names` name, each read whole,
    /// combined as `combine` says, refused when a name holds another
    /// kind.
    async fn gather(
        &self,
        names: &[Vec<u8>],
        combine: Combine,
        gathered: Gathered,
    ) -> Result<Reply, Refusal> {
        let mut sets = Vec::with_capacity(names.len());
        for name in names {
            let members = self.members(name, part::Kind::Set).await?;
            sets.push(members.into_iter().map(|(member, _)| member).collect());
        }
        Ok(plan::reply_gathered(
            plan::combined(combine, sets),
            gathered,
        ))
    }

    /// Each member of what `name` holds of `kind`, a kind with a head,
    /// and its value, read as a range at one version: none when `name`
    /// holds nothing, refused when it holds another kind.
    async fn members(
        &self,
        name: &[u8],
        kind: part::Kind,
    ) -> Result<Vec<(Vec<u8>, Vec<u8>)>, Refusal> {
        let span = Span::new(group::prefix(name), End::Before(group::end(name)))
            .ok_or_else(|| unexpected(None))?;
        let entries = match self.keyspace.range(&span).await {
            Err(Error::Scattered) => return Err(Refusal::CrossSlot),
            other => other?,
        };
        let members = kind.members(name).ok_or_else(|| unexpected(None))?;
        let others: Vec<_> = part::others(name, kind).collect();
        if entries.iter().any(|(key, _)| others.contains(key)) {
            return Err(Refusal::WrongType);
        }
        if !entries.iter().any(|(key, _)| key == members.head()) {
            return Ok(Vec::new());
        }
        Ok(entries
            .into_iter()
            .filter_map(|(key, value)| {
                let member = key.strip_prefix(members.prefix())?.to_vec();
                Some((member, value))
            })
            .collect())
    }

    /// `ZRANGE` and its kin: a read of the sorted set `name` names by rank
    /// or score, at one version, refused when `name` holds another kind.
    async fn ranking(&self, name: &[u8], ask: Ask, reading: Reading) -> Result<Reply, Refusal> {
        let others = part::others(name, part::Kind::Sorted);
        let ranking = Ranking::new(part::scores(name), ask).refusing(others);
        let found = match self.keyspace.rank(&ranking).await {
            Err(Error::Scattered) => return Err(Refusal::CrossSlot),
            other => other?,
        };
        plan::reply_found(found, reading)
    }

    async fn keys(&self, pattern: &Pattern) -> Result<Reply, Refusal> {
        let mut keys = Vec::new();
        let mut start = Vec::new();
        for _ in 0..MOST_PAGES {
            let (entries, next) = self.keyspace.page(&start).await?.into_parts();
            keys.extend(
                names(entries)
                    .filter(|(name, _)| pattern.matches(name))
                    .map(|(name, _)| Reply::Bulk(name)),
            );
            let Some(next) = next else {
                return Ok(Reply::Array(keys));
            };
            start = next;
        }
        Err(Refusal::TooManyKeys(MOST_PAGES))
    }
}

/// The Redis keys `entries` of a page tell of, in their order, and what
/// each holds.
fn names(entries: Vec<(Vec<u8>, Vec<u8>)>) -> impl Iterator<Item = (Vec<u8>, part::Kind)> {
    entries.into_iter().filter_map(|(key, _)| part::named(&key))
}

/// What a command that reads a lifetime answers of `lifetime`, read at
/// `now`, as `told` asks: -2 when the key holds nothing, -1 when it lasts.
/// The time left in seconds rounds, as Redis rounds it.
fn telling(lifetime: Option<Lifetime>, now: Deadline, told: Told) -> i64 {
    let Some(lifetime) = lifetime else {
        return -2;
    };
    let Some(deadline) = lifetime.deadline().map(Deadline::millis) else {
        return -1;
    };
    let left = deadline.saturating_sub(now.millis());
    let told = match told {
        Told::SecondsLeft => left.saturating_add(500).div_euclid(1000),
        Told::MillisLeft => left,
        Told::SecondsAt => deadline.div_euclid(1000),
        Told::MillisAt => deadline,
    };
    i64::try_from(told).unwrap_or(i64::MAX)
}

/// That a script answered `answer`, which its operation does not.
fn unexpected(answer: Option<&Said>) -> Refusal {
    Refusal::Store(Error::Failed(format!("unexpected answer {answer:?}")))
}

impl<K> Drop for Connection<'_, K> {
    fn drop(&mut self) {
        self.server.quiet(&mut self.listens, self.id);
    }
}

#[cfg(test)]
mod tests;
