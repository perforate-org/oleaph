//! One client's connection: the version of the protocol it speaks, its
//! name, and how each command it sends runs on the keys.

use std::borrow::Cow;
use std::collections::{BTreeMap, VecDeque};
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::{Duration, Instant};

mod eval;
mod hub;
mod listen;
mod local;
mod plan;
mod run;
mod standing;
mod tracking;

pub use self::local::Local;
pub(crate) use self::standing::Standing;
use self::standing::{Before, allowed};
pub use self::standing::{Guests, Known};
use oleaph_client::{Error, Watched};
use oleaph_doors::Load;
use oleaph_doors::listening::Relay;
use oleaph_storage::{Answer as Said, Deadline, Lifetime, group};
use parking_lot::Mutex;

use self::hub::Hub;
use self::listen::Listens;
use self::plan::{Alone, Plan};
pub(crate) use self::run::Answered;
use self::run::{Fetch, Job, Row, Runner};
use self::tracking::{Tracking, Tracks};
use crate::command::{
    Access, Catalog, Channel, Command, Control, Credentials, Eval, List, Many, Multi, Taking, Told,
    Tracked,
};
use crate::keyspace::Keyspace;
use crate::part;
use crate::refusal::Refusal;
use crate::reply::{Protocol, Reply};

/// The most cursors a server keeps: past them, it forgets the oldest.
const MOST_CURSORS: usize = 1 << 16;

/// How many bytes of replies are gathered, about, before they are sent: what
/// is sent makes room for the next.
const ENOUGH: usize = 1_048_576;

/// What a name that a connection keeps, of a key or a channel, holds beside
/// its bytes, about.
const EACH: usize = 256;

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

    /// Runs `eval`, a command about Lua scripts, on the keys of `fetch`, those
    /// of database `number`, once `routed` finds a script's keys on one shard.
    async fn eval(
        &self,
        (fetch, number): (&mut Fetch<'_, impl Keyspace>, u32),
        eval: Eval,
        routed: impl Fn(&[Vec<u8>]) -> Result<(), Refusal>,
    ) -> Result<Reply, Refusal> {
        self.scripts.eval((fetch, number), eval, routed).await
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
    /// What it may do there.
    standing: Standing<'server>,
    server: &'server Server,
    id: u64,
    protocol: Protocol,
    name: Option<Vec<u8>>,
    /// The commands queued since `MULTI`, if one is under way.
    queued: Option<Queue>,
    /// The keys `WATCH` named since the last `EXEC`, and the version they
    /// were watched at.
    watched: Option<Watching>,
    /// The channels and patterns it listens on.
    listens: Listens,
    /// Whether it is told of changes of what it reads.
    tracks: Tracks,
    /// Counts what it keeps from one request to the next.
    kept: Load,
}

/// What a connection watches.
#[derive(Debug)]
struct Watching {
    watched: Watched,
    /// About how much it holds.
    weight: usize,
}

/// Commands that came in a row, and are to run in their order.
#[derive(Debug)]
pub(crate) struct Asked {
    commands: VecDeque<Result<Command, Refusal>>,
    /// The first of them that may run at once.
    row: Row,
    /// The names of what the client keeps of what those read, until they
    /// are minded.
    copied: Vec<Vec<u8>>,
    /// The one after them, which does not run beside them.
    next: Option<Due>,
}

impl Asked {
    /// `commands`, none of which ran. A request that could not be read as a
    /// command is refused in its place.
    pub(crate) fn new(commands: Vec<Result<Command, Refusal>>) -> Self {
        Self {
            commands: commands.into(),
            row: Row::default(),
            copied: Vec::new(),
            next: None,
        }
    }

    /// Whether all of them were answered.
    fn is_empty(&self) -> bool {
        self.commands.is_empty() && self.row.is_empty() && self.next.is_none()
    }
}

/// How a command runs, as the connection stands when it comes.
///
/// Beside a command are the names of what the client keeps of what it reads.
#[derive(Debug)]
enum Due {
    /// Beside others.
    Job(Job, Vec<Vec<u8>>),
    /// On its own.
    Alone(Alone, Vec<Vec<u8>>),
    /// Not: this is the reply.
    Answered(Reply),
    /// As a part of the transaction under way.
    Queued(Result<Command, Refusal>),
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

    /// Tries to take, with `fetch`, and while the lists are empty waits for
    /// a write to them and tries again, until it takes a value or `timeout`
    /// passes.
    async fn take<K: Keyspace>(
        &self,
        fetch: &mut Fetch<'_, K>,
        timeout: Option<Duration>,
    ) -> Result<Reply, Refusal> {
        // Each write that changes a list writes its head, which counts its
        // values.
        let heads: Vec<_> = self
            .sources
            .iter()
            .map(|name| part::list(name).head().to_vec())
            .collect();
        let now = Instant::now();
        let until = timeout.map(|timeout| now.checked_add(timeout).unwrap_or(now));
        loop {
            if let Some(reply) = self.once(fetch).await? {
                return Ok(reply);
            }
            let within = match until {
                None => MOST_WAIT,
                Some(until) => match until.saturating_duration_since(Instant::now()) {
                    Duration::ZERO => return Ok(self.answer.timed_out()),
                    left => left.min(MOST_WAIT),
                },
            };
            fetch.blocked(&heads, within).await?;
        }
    }

    /// Tries each pop in turn: the reply of the first that took a value, or
    /// `None` when every list was empty.
    async fn once<K: Keyspace>(&self, fetch: &mut Fetch<'_, K>) -> Result<Option<Reply>, Refusal> {
        for (source, command) in self.sources.iter().zip(&self.commands) {
            let plan = Plan::of(command.clone()).map_err(|_alone| Refusal::Unqueued)?;
            let reply = run::plan_alone(fetch, &plan).await?;
            if reply != Reply::Nil {
                return Ok(Some(self.answer.took(source, reply)));
            }
        }
        Ok(None)
    }
}

/// The commands a transaction queued.
#[derive(Debug)]
enum Queue {
    /// Every one so far, to run at `EXEC`, and about how much they hold.
    Sound(Vec<Plan>, usize),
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
            standing: Standing::Trusted,
            server,
            id,
            protocol: Protocol::Resp2,
            name: None,
            queued: None,
            watched: None,
            listens: Listens::default(),
            tracks: Tracks::Off,
            kept: Load::from(None),
        }
    }

    /// Counts what it keeps, and what it reads, for the client that `load`
    /// counts for, which is this machine otherwise.
    #[must_use]
    pub(crate) fn counted_by(mut self, load: &Load) -> Self {
        self.kept = load.another();
        self
    }

    /// Does no more than `standing` lets it, which is everything otherwise.
    #[must_use]
    pub(crate) fn standing(mut self, standing: Standing<'server>) -> Self {
        self.standing = standing;
        self
    }

    /// Whether its client is still to show who it is.
    pub(crate) const fn is_awaited(&self) -> bool {
        self.standing.is_awaited()
    }

    /// Waits until the connection hears something on a channel it
    /// listens on, which is never while it listens on none, then appends
    /// what it heard, and what else waits, as pushes. Whether it goes
    /// on: it closes when it fell too far behind, or its client may listen no
    /// more.
    pub async fn heard(&mut self, out: &mut Vec<u8>) -> After {
        let Some(first) = self.listens.heard().await else {
            return After::Close;
        };
        if self.standing.is_over() {
            return After::Close;
        }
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
    /// several shards, an operation fails, or they read more than there is
    /// room for, fewer run at once, down to each on its own. Reads of values
    /// other than strings in a row, as `SMEMBERS`, each take a round trip of
    /// their own, all at once.
    pub async fn run_all(
        &mut self,
        commands: Vec<Result<Command, Refusal>>,
    ) -> Vec<(Reply, After)> {
        let mut asked = Asked::new(commands);
        let mut replies = Vec::new();
        loop {
            let answered = self.answer(&mut asked).await;
            if answered.is_empty() {
                return replies;
            }
            let answered = answered.into_iter().map(Answered::into_parts);
            replies.extend(answered.map(|(reply, after, _load)| (reply, after)));
        }
    }

    /// Runs some of what is `asked`, as [`Connection::run_all`] does: what
    /// was answered to the first of it that was not answered yet. Nothing
    /// once all of it is, or one closed the connection.
    ///
    /// It gives them back as soon as they are [`ENOUGH`] to be sent, for what
    /// the rest reads may need the room.
    pub(crate) async fn answer(&mut self, asked: &mut Asked) -> Vec<Answered> {
        if self.standing.is_over() && !asked.is_empty() {
            *asked = Asked::new(Vec::new());
            let over = Refusal::Unauthenticated.into();
            return vec![Answered::plain(over, After::Close)];
        }
        let mut answered = Vec::new();
        let mut weight = 0_usize;
        while weight < ENOUGH {
            let before = answered.len();
            let due = if asked.row.is_empty() {
                self.next(asked)
            } else {
                None
            };
            let more = match due {
                Some(due) => vec![self.settle(due).await],
                None => self.advance(asked).await,
            };
            if more.is_empty() {
                break;
            }
            weight = more.iter().fold(weight, |weight, one| {
                weight.saturating_add(one.reply().weight())
            });
            let closing = more.iter().position(|one| one.after() == After::Close);
            answered.extend(more);
            if let Some(closing) = closing {
                *asked = Asked::new(Vec::new());
                answered.truncate(before.saturating_add(closing).saturating_add(1));
                return answered;
            }
        }
        answered
    }

    /// Runs some of the row of `asked`: what was answered to the first of it.
    async fn advance(&mut self, asked: &mut Asked) -> Vec<Answered> {
        self.mind(std::mem::take(&mut asked.copied)).await;
        self.runner().advance(&mut asked.row).await
    }

    /// The next of `asked`, whose row ran, unless it runs beside others:
    /// then they are the row.
    fn next(&mut self, asked: &mut Asked) -> Option<Due> {
        loop {
            let due = match asked.next.take() {
                Some(due) => due,
                None => self.due(asked.commands.pop_front()?),
            };
            let due = match due {
                Due::Job(job, copied) => match asked.row.push(job) {
                    Ok(()) => {
                        asked.copied.extend(copied);
                        continue;
                    }
                    Err(job) => Due::Job(job, copied),
                },
                due @ (Due::Alone(..) | Due::Answered(_) | Due::Queued(_)) => due,
            };
            if asked.row.is_empty() {
                return Some(due);
            }
            asked.next = Some(due);
            return None;
        }
    }

    /// How `command` runs. Only one that runs on its own changes how those
    /// after it do.
    fn due(&mut self, command: Result<Command, Refusal>) -> Due {
        if self.is_awaited() && command.as_ref().is_ok_and(|command| !command.introduces()) {
            return Due::Answered(Refusal::Unauthenticated.into());
        }
        if self.queued.is_some() {
            return Due::Queued(command);
        }
        match self.heed(command) {
            Err(reply) => Due::Answered(reply),
            Ok(Err(refusal)) => Due::Answered(refusal.into()),
            Ok(Ok(command)) => {
                let tracks = self.tracks;
                // What `CLIENT CACHING` said holds for a whole transaction,
                // and `CLIENT` asks about it.
                if !command.leaves_caching() {
                    self.tracks = tracks.after();
                }
                self.runs(command, tracks)
            }
        }
    }

    /// How `command`, which no transaction queues, runs, and what the client
    /// keeps of what it reads as `tracks` says.
    fn runs(&self, command: Command, tracks: Tracks) -> Due {
        match Plan::of(command) {
            Ok(plan) => match self.runner().routed(plan.keys()) {
                Ok(()) => {
                    let copied = tracks.copied(|| plan.read_names());
                    Due::Job(Job::Plan(plan), copied)
                }
                Err(refusal) => Due::Answered(refusal.into()),
            },
            Err(Alone::Read(read)) => {
                let copied = tracks.copied(|| read.names().map(<[u8]>::to_vec));
                Due::Job(Job::Read(read), copied)
            }
            Err(Alone::Eval(eval)) => {
                let copied = tracks.copied(|| eval.keys().to_vec());
                Due::Alone(Alone::Eval(eval), copied)
            }
            Err(alone) => Due::Alone(alone, Vec::new()),
        }
    }

    /// Has the client told once any of `names`, which it is about to read
    /// and keep, changes.
    async fn mind(&mut self, names: Vec<Vec<u8>>) {
        if names.is_empty() || self.standing.access(self.database).is_none() {
            return;
        }
        let has_room = self.keep(weighed(&names)).is_ok();
        let Some(inbox) = self.listens.inbox() else {
            return;
        };
        if has_room {
            let place = (self.database, self.keyspace);
            let tracking = &self.server.tracking;
            tracking.read((self.id, inbox), place, names).await;
        } else {
            tracking::untold(inbox, names);
        }
    }

    /// Runs `due`, on its own.
    async fn settle(&mut self, due: Due) -> Answered {
        let answered = match due {
            Due::Answered(reply) => return Answered::plain(reply, After::Open),
            // A row that is empty takes any job.
            Due::Job(..) => return Answered::plain(unexpected(None).into(), After::Open),
            Due::Alone(alone, copied) => {
                self.mind(copied).await;
                self.alone(alone).await
            }
            Due::Queued(command) => {
                let answered = self.in_multi(command).await;
                if self.queued.is_none() {
                    self.tracks = self.tracks.after();
                }
                answered
            }
        };
        // It may have let go of what the connection kept: less always fits.
        let keeps = self.keeps();
        let _less = self.kept.hold(keeps.min(self.kept.held()));
        answered
    }

    /// Runs commands on the keys, counted for the client.
    fn runner(&self) -> Runner<'_, K> {
        let access = self.standing.access(self.database);
        Runner::new((self.keyspace, access), &self.kept)
    }

    /// About how many bytes it keeps from one request to the next.
    fn keeps(&self) -> usize {
        let queued = match self.queued {
            Some(Queue::Sound(_, weight)) => weight,
            Some(Queue::Spoiled) | None => 0,
        };
        let watched = self.watched.as_ref().map_or(0, |watched| watched.weight);
        queued
            .saturating_add(watched)
            .saturating_add(self.listens.weight())
            .saturating_add(self.server.tracking.weight(self.id))
    }

    /// Makes room to keep `more`, or refuses it.
    fn keep(&mut self, more: usize) -> Result<(), Refusal> {
        let keeps = self.keeps().saturating_add(more);
        self.kept.hold(keeps).map_err(|_full| Refusal::Crowded)
    }

    /// Takes `command`, which came while a transaction is under way:
    /// queues a command that touches keys, and runs those that end the
    /// transaction or are about it.
    async fn in_multi(&mut self, command: Result<Command, Refusal>) -> Answered {
        let queued = || Reply::Status(Cow::Borrowed("QUEUED"));
        let mut after = After::Open;
        let reply = match command {
            Ok(Command::Multi(Multi::Begin)) => Refusal::Nested.into(),
            Ok(Command::Multi(Multi::Watch(_))) => Refusal::WatchInside.into(),
            Ok(Command::Multi(Multi::Exec)) => return self.exec().await,
            Ok(Command::Multi(Multi::Discard)) => {
                self.queued = None;
                self.watched = None;
                Reply::OK
            }
            // As in Redis, it changes nothing once the transaction began.
            Ok(Command::Multi(Multi::Unwatch)) => queued(),
            Ok(Command::Control(Control::Quit)) => {
                after = After::Close;
                Reply::OK
            }
            Ok(Command::Control(Control::Reset)) => self.control(Control::Reset),
            Ok(command) => match Plan::of(command) {
                Ok(plan) => match self.queue(plan) {
                    Ok(()) => queued(),
                    Err(refusal) => self.spoil(refusal),
                },
                Err(_) => self.spoil(Refusal::Unqueued),
            },
            Err(refusal) => self.spoil(refusal),
        };
        Answered::plain(reply, after)
    }

    /// Queues `plan` for `EXEC`, unless the transaction is discarded anyway.
    fn queue(&mut self, plan: Plan) -> Result<(), Refusal> {
        let Some(Queue::Sound(before, _)) = &self.queued else {
            return Ok(());
        };
        // One slot for the whole transaction, as Redis Cluster asks. Those
        // before it are in one.
        let first = before.first().into_iter().flat_map(Plan::keys);
        self.runner().routed(first.chain(plan.keys()))?;
        let more = plan.weight();
        self.keep(more)?;
        if let Some(Queue::Sound(plans, weight)) = &mut self.queued {
            plans.push(plan);
            *weight = weight.saturating_add(more);
        }
        Ok(())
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
    async fn exec(&mut self) -> Answered {
        let watched = self.watched.take();
        let plans = match self.queued.take() {
            Some(Queue::Sound(plans, _)) => plans,
            Some(Queue::Spoiled) | None => {
                return Answered::plain(Refusal::ExecAbort.into(), After::Open);
            }
        };
        // With nothing queued, what was watched may still have changed: a
        // client that read ahead of `MULTI` learns here whether it read
        // everything as of one moment.
        if plans.is_empty() && watched.is_none() {
            return Answered::plain(Reply::Array(Vec::new()), After::Open);
        }
        let names = || plans.iter().flat_map(Plan::read_names);
        self.mind(self.tracks.copied(names)).await;
        let mut fetch = self.runner().fetch();
        let watched = watched.map(|watching| watching.watched);
        let reply = run::transaction(&mut fetch, &plans, watched).await;
        Answered::holding(reply, &Arc::new(fetch.into_load()))
    }

    /// Runs a command about transactions outside one.
    async fn multi(&mut self, multi: Multi) -> Result<Reply, Refusal> {
        match multi {
            Multi::Begin => {
                self.queued = Some(Queue::Sound(Vec::new(), 0));
                Ok(Reply::OK)
            }
            Multi::Exec => Err(Refusal::WithoutMulti("EXEC")),
            Multi::Discard => Err(Refusal::WithoutMulti("DISCARD")),
            Multi::Watch(names) => {
                // A write to a hash's field writes its head too.
                let keys: Vec<_> = names.iter().flat_map(|name| part::kinds(name)).collect();
                self.runner().routed(keys.iter().map(Vec::as_slice))?;
                let more = weighed(&keys);
                self.keep(more)?;
                let now = self.runner().fetch().watch(&keys).await?;
                self.watched = Some(match self.watched.take() {
                    Some(before) => Watching {
                        watched: before.watched.and(now),
                        weight: before.weight.saturating_add(more),
                    },
                    None => Watching {
                        watched: now,
                        weight: more,
                    },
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
    async fn alone(&mut self, alone: Alone) -> Answered {
        let reply = match alone {
            Alone::Control(Control::Quit) => return Answered::plain(Reply::OK, After::Close),
            Alone::Control(control) => {
                let reply = self.control(control);
                return Answered::plain(reply, self.standing.goes_on());
            }
            Alone::Multi(multi) => self.multi(multi).await,
            Alone::Channel(channel) => self.channel(channel),
            reading @ (Alone::Scan { .. }
            | Alone::Keys(_)
            | Alone::Read(_)
            | Alone::Store(..)
            | Alone::Move(..)
            | Alone::Eval(_)
            | Alone::Blocking(_)) => {
                let mut fetch = self.runner().fetch();
                let reply = self.read(&mut fetch, reading).await;
                let load = Arc::new(fetch.into_load());
                return Answered::holding(reply.unwrap_or_else(Reply::from), &load);
            }
        };
        Answered::plain(reply.unwrap_or_else(Reply::from), After::Open)
    }

    /// Runs `channel`, a command about channels. All databases share those, as
    /// in Redis, and they go by the rights to the first.
    fn channel(&mut self, channel: Channel) -> Result<Reply, Refusal> {
        let access = self.standing.access(0);
        match &channel {
            Channel::Unsubscribe(..) => {}
            Channel::Publish(..) => allowed(access, Access::Write)?,
            Channel::Subscribe(..)
            | Channel::Channels(_)
            | Channel::NumSub(_)
            | Channel::NumPat => allowed(access, Access::Read)?,
        }
        if let Channel::Subscribe(_, names) = &channel {
            self.keep(weighed(names))?;
        }
        Ok(self.server.channel(&mut self.listens, self.id, channel))
    }

    /// Runs `alone`, which reads keys with `fetch`.
    async fn read(&self, fetch: &mut Fetch<'_, K>, alone: Alone) -> Result<Reply, Refusal> {
        let routed = |names: &[Vec<u8>]| {
            let prefixes: Vec<_> = names.iter().map(|name| group::prefix(name)).collect();
            self.runner().routed(prefixes.iter().map(Vec::as_slice))
        };
        match alone {
            Alone::Scan {
                cursor,
                pattern,
                kind,
            } => {
                let start = self.server.resumed(cursor).ok_or(Refusal::Cursor)?;
                let (names, next) = run::page(fetch, &start, |name, held| {
                    let named = held.name().as_bytes();
                    kind.as_ref()
                        .is_none_or(|kind| kind.eq_ignore_ascii_case(named))
                        && pattern.as_ref().is_none_or(|pattern| pattern.matches(name))
                })
                .await?;
                let next = next.map_or(0, |next| self.server.cursor(next));
                Ok(Reply::Array(vec![
                    Reply::text(&next.to_string()),
                    Reply::Array(names),
                ]))
            }
            Alone::Keys(pattern) => run::keys(fetch, &pattern).await,
            Alone::Eval(asked) => {
                let fetch = (fetch, self.database);
                self.server.eval(fetch, asked, routed).await
            }
            Alone::Blocking(blocking) => {
                let tries = Tries::of(blocking.taking);
                routed(&tries.sources)?;
                tries.take(fetch, blocking.timeout).await
            }
            Alone::Store(destination, names, combine) => {
                let every: Vec<_> = std::iter::once(&destination)
                    .chain(&names)
                    .cloned()
                    .collect();
                routed(&every)?;
                run::store(fetch, &destination, &names, combine).await
            }
            Alone::Move(source, destination, member) => {
                routed(&[source.clone(), destination.clone()])?;
                run::moved(fetch, &source, &destination, &member).await
            }
            Alone::Read(_) | Alone::Control(_) | Alone::Multi(_) | Alone::Channel(_) => {
                Err(unexpected(None))
            }
        }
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

    /// Goes by `credentials` from now on, if they are good. What it was told of
    /// for who its client was before, it is told of no more.
    fn show(&mut self, credentials: &Credentials) -> Result<(), Refusal> {
        let now = self.keyspace.time();
        let now = Deadline::from_nanos(u64::try_from(now.as_nanos()).unwrap_or(u64::MAX));
        if self.standing.show(credentials, now)? == Before::Other {
            self.untrack();
            self.server.quiet(&mut self.listens, self.id);
        }
        Ok(())
    }

    /// Runs a command about the connection or the server, which touches
    /// no key.
    fn control(&mut self, control: Control) -> Reply {
        match control {
            Control::Ping(None) => Reply::Status(Cow::Borrowed("PONG")),
            Control::Ping(Some(message)) | Control::Echo(message) => Reply::Bulk(message),
            Control::Hello {
                protocol,
                name,
                credentials,
            } => {
                let shown = match credentials {
                    Some(credentials) => self.show(&credentials),
                    None if self.is_awaited() => Err(Refusal::HelloFirst),
                    None => Ok(()),
                };
                if let Err(refusal) = shown {
                    return refusal.into();
                }
                if let Some(protocol) = protocol {
                    self.speak(protocol);
                }
                if name.is_some() {
                    self.name = name;
                }
                self.hello()
            }
            Control::Auth(credentials) => self
                .show(&credentials)
                .map_or_else(Reply::from, |()| Reply::OK),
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
                self.standing.forget();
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
}

/// What the `names` that a connection keeps hold, about.
fn weighed(names: &[Vec<u8>]) -> usize {
    names.iter().fold(0, |weight, name| {
        weight.saturating_add(name.len()).saturating_add(EACH)
    })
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
