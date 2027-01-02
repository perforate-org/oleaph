//! How a call runs: what of the shard it runs with ([`Kept`]), what a node
//! runs its language with ([`Interpret`]), and what it came to ([`Ran`]).

use std::borrow::Cow;
use std::ops::Bound;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use oleaph_codec::{DecodeError, Order, Reader, put_bytes};
use oleaph_data::{Format, Formats};
use oleaph_logs::{Entry, Level, Lines, Outcome, RequestId};
use oleaph_rates::Rules;
use oleaph_turns::Whose;

use self::keeping::given_by;
use crate::across::Deadline;
use crate::command::body::{Access, Card, Digest, Release};
use crate::command::call::{Call, Duty, Language};
use crate::command::install::{Allowance, Bodies, Candidate, Exceeds, Fuel, Heap, Measure, Sizes};
use crate::command::outcall::Response;
use crate::command::outcall::inbound::Incoming;
use crate::command::outcall::journal::{self, Noting};
use crate::command::script::asked::Asked;
use crate::command::script::graphing::{Graphing, Graphless};
use crate::command::script::library::Library;
use crate::command::script::seek::Searched;
use crate::command::script::worked::{Recalled, Worked};
use crate::command::script::{Entries, Holding, Session, Unread};
use crate::command::txn::{KvOp, ReadSet, WriteBatch};
use crate::error::{Error, Result};
use crate::lifetime::Lifetime;
use crate::outcome::{Abort, Interpreted};
use crate::span::{Spans, Window};

pub(crate) mod course;
pub(crate) mod keeping;
pub(crate) mod leaving;
pub(crate) mod log;
mod touches;

use self::log::{Logged, Logging};
use self::touches::Reading;
pub use self::touches::{Claims, Touches};
use crate::command::body::Chance;
pub use crate::command::outcall::awaited::UNSENT;
use crate::command::outcall::awaited::{Answers, Wanted};

/// The body of a script or component a call runs, with its digest, and
/// what it may use as it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Body<'body> {
    digest: Digest,
    bytes: &'body [u8],
    allowance: Allowance,
    awaited: Awaited,
    writing: Format,
    chance: Chance,
}

/// Who waits for a call to end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Awaited {
    /// Its shard, which applies nothing meanwhile.
    ByShard,
    /// Its caller alone: it runs on a copy of the shard's state, or away from
    /// its shards. Those who ask for more than runs at once take turns, by whose
    /// it is.
    ByCaller(Whose),
}

impl<'body> Body<'body> {
    /// The body `bytes`, of `digest`, run within `allowance`.
    #[must_use]
    pub const fn new(digest: Digest, bytes: &'body [u8], allowance: Allowance) -> Self {
        Self {
            digest,
            bytes,
            allowance,
            awaited: Awaited::ByShard,
            writing: Format::FIRST,
            chance: Chance::Call,
        }
    }

    /// The same, `awaited` so.
    #[must_use]
    pub const fn awaited_so(self, awaited: Awaited) -> Self {
        Self { awaited, ..self }
    }

    /// The same, of an app that writes its data in the format `writing`.
    #[must_use]
    pub const fn writing_in(self, writing: Format) -> Self {
        Self { writing, ..self }
    }

    /// The same, whose random values are made of `chance`.
    #[must_use]
    pub const fn drawing_from(self, chance: Chance) -> Self {
        Self { chance, ..self }
    }

    /// What the random values it draws are made of.
    #[must_use]
    pub const fn chance(&self) -> Chance {
        self.chance
    }

    /// The format that its app writes data in.
    #[must_use]
    pub const fn writing(&self) -> Format {
        self.writing
    }

    /// Who waits for its call to end.
    #[must_use]
    pub const fn awaited(&self) -> Awaited {
        self.awaited
    }

    /// How many instructions it may run: one that runs out fails.
    #[must_use]
    pub const fn fuel(&self) -> Fuel {
        self.allowance.fuel()
    }

    /// The same, of a call whose runs before this one burned `spent`.
    #[must_use]
    pub const fn having_burned(self, spent: u64) -> Self {
        let allowance = self.allowance.having_burned(spent);
        Self { allowance, ..self }
    }

    /// How much memory it may hold: one that asks for more is refused it.
    #[must_use]
    pub const fn heap(&self) -> Heap {
        self.allowance.heap()
    }

    /// How large the bodies of its requests and responses may be.
    #[must_use]
    pub const fn bodies(&self) -> Bodies {
        self.allowance.bodies()
    }

    /// Its digest.
    #[must_use]
    pub const fn digest(&self) -> Digest {
        self.digest
    }

    /// Its bytes.
    #[must_use]
    pub const fn bytes(&self) -> &'body [u8] {
        self.bytes
    }
}

/// What a shard keeps that a call runs with: the body of the version
/// it runs, if the shard has it, and what it may use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kept {
    body: Option<Arc<[u8]>>,
    allowance: Allowance,
    /// The version of the app a call of an app runs.
    release: Option<Release>,
    /// What it may do in the graph, if anything.
    graph: Option<Access>,
    awaited: Awaited,
    /// Where what an app's HTTP handler answers is noted, if anywhere.
    noting: Option<Noting>,
    /// The index of the shard to search.
    index: Searched,
    /// What the random values it draws are made of.
    chance: Chance,
    /// Where results of its calls are kept.
    worked: Worked,
    tracing: Tracing,
}

/// Whether what a call touches is noted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tracing {
    Untold,
    Told,
}

impl Kept {
    /// What the call may do in the graph, if anything.
    pub(crate) const fn granted(&self) -> Option<Access> {
        self.graph
    }

    /// Whether a call comes to the same with `other`: of a body both hold,
    /// that is looked at by where it lies, as it may be megabytes.
    pub(crate) fn is(&self, other: &Self) -> bool {
        let same_body = match (&self.body, &other.body) {
            (Some(one), Some(another)) => Arc::ptr_eq(one, another),
            (None, None) => true,
            (Some(_), None) | (None, Some(_)) => false,
        };
        let rest = |kept: &Self| {
            let may = (kept.allowance, kept.release, kept.graph, kept.awaited);
            (may, kept.chance)
        };
        let same_beside = self.index == other.index && self.worked == other.worked;
        same_body && rest(self) == rest(other) && same_beside
    }

    /// `body`, run within `allowance`.
    #[must_use]
    pub const fn new(body: Option<Arc<[u8]>>, allowance: Allowance) -> Self {
        Self {
            body,
            allowance,
            release: None,
            graph: None,
            awaited: Awaited::ByShard,
            noting: None,
            index: Searched::NONE,
            chance: Chance::Call,
            worked: Worked::NOWHERE,
            tracing: Tracing::Untold,
        }
    }

    /// The same, for a call whose random values are made of `chance`.
    #[must_use]
    pub fn drawing_from(self, chance: Chance) -> Self {
        Self { chance, ..self }
    }

    /// What the random values that the call draws are made of.
    pub(crate) const fn chance(&self) -> Chance {
        self.chance
    }

    /// The same, for a call that may reach the graph as `access` says.
    ///
    /// Whoever runs a call of an app away from its shards does not hold the
    /// app's grants, and lets it do all: each shard judges what it did
    /// before it prepares its part.
    #[must_use]
    pub fn reaching(self, access: Option<Access>) -> Self {
        Self {
            graph: access,
            ..self
        }
    }

    /// What a call of an app runs with: `body`, that of the version `release`
    /// of the app, if it is to be had, run within `allowance`. A
    /// transaction across shards runs a call ahead with the body this
    /// process keeps or fetches ([`module`](crate::module)).
    #[must_use]
    pub fn installed(
        body: Option<Arc<[u8]>>,
        allowance: Allowance,
        release: impl Into<Release>,
    ) -> Self {
        Self {
            release: Some(release.into()),
            ..Self::new(body, allowance)
        }
    }

    /// The same, for a call of an app whose answers are noted by `noting`.
    #[must_use]
    pub(crate) fn noted(self, noting: Noting) -> Self {
        Self {
            noting: Some(noting),
            ..self
        }
    }

    /// The same, for a call whose answer nobody gets, and is noted by
    /// `noting` at most.
    #[must_use]
    pub(crate) fn unseen(self, noting: Option<Noting>) -> Self {
        Self { noting, ..self }
    }

    /// The version that is to be tried on what is answered with this, before
    /// anybody gets it, if any.
    pub(crate) fn untried(&self) -> Option<Candidate> {
        self.noting.as_ref()?.untried()
    }

    /// Notes, where the app's answers are noted, that its handler answered
    /// `asked` within `took` as `answered` says: with what, and having
    /// printed what.
    fn note(
        &self,
        asked: journal::Asked<'_>,
        took: Duration,
        answered: (&mut Result<Response, Vec<u8>>, &Lines),
    ) {
        if let Some(noting) = &self.noting {
            noting.note(asked, took, answered);
        }
    }

    /// The same, for a call that is `whose`, and that its caller alone waits for.
    #[must_use]
    pub fn aside(self, whose: Whose) -> Self {
        Self {
            awaited: Awaited::ByCaller(whose),
            ..self
        }
    }

    /// The same, for a call of `access` that is `whose`, that its caller alone waits for and
    /// that goes through no log when it only reads: it may then burn
    /// [`Allowance::read_fuel`].
    #[must_use]
    pub fn answering(self, access: Access, whose: Whose) -> Self {
        let allowance = match access {
            Access::Read => self.allowance.of_read(),
            Access::Write => self.allowance,
        };
        Self { allowance, ..self }.aside(whose)
    }

    /// The same, for a call that its caller alone waits for: one that only
    /// reads may search `index`, which this node keeps of the shard.
    #[must_use]
    pub fn searching(self, index: Searched) -> Self {
        Self { index, ..self }
    }

    /// The same, for a call that its caller alone waits for: if it only reads,
    /// `worked` keeps its results.
    #[must_use]
    pub fn keeping(self, worked: Worked) -> Self {
        Self { worked, ..self }
    }

    /// The same, where what the call comes to tells what it touched.
    #[must_use]
    pub fn tracing(self) -> Self {
        let tracing = Tracing::Told;
        Self { tracing, ..self }
    }

    /// What is to be logged of `call`, which runs with this at `now`, if it wrote
    /// a key that it had only read when it sent a request that cannot be taken
    /// back, by when it had touched `held`.
    #[must_use]
    pub fn late(
        &self,
        (call, now): (&Call, Deadline),
        (touches, held): (&Touches, &Touches),
    ) -> Option<Entry> {
        let key = touches.unclaimed(held).next()?;
        let key = call
            .area()
            .and_then(|area| key.strip_prefix(area.as_slice()))
            .unwrap_or(key);
        let warning = format!(
            "{} was written only after a request that cannot be taken back was sent. Two calls at \
             once may both send theirs. Write it before the request, and the second waits for the \
             first",
            key.escape_ascii()
        );
        self.warning((call, now), &warning)
    }

    /// What is to be logged of `call` of an app that runs with this at `now`, to
    /// warn whoever wrote it of `text`.
    fn warning(&self, (call, now): (&Call, Deadline), text: &str) -> Option<Entry> {
        let logging = Logging::begun(self.digest()?, now)?;
        let (trigger, asked) = call.asked();
        let mut lines = Lines::NONE;
        lines.push(Level::Warn, text);
        let left = (Outcome::Done, lines, 0);
        let logged = logging.ended((trigger, &asked), left, || call.number(now));
        logged.entry().cloned()
    }

    /// Whose results a call `of` an app that runs with this finds and leaves:
    /// those of the same version of the app, which may read as much. `None` for
    /// a call of no app.
    #[must_use]
    pub fn worker(&self, of: &Call) -> Option<Vec<u8>> {
        let (area, digest) = of.area().zip(self.digest())?;
        let mut owner = [digest.bytes(), &[u8::from(self.graph.is_some())]].concat();
        for reached in of.shared().iter().chain([&area]) {
            let length = u64::try_from(reached.len()).unwrap_or(u64::MAX);
            owner.extend_from_slice(&length.to_be_bytes());
            owner.extend_from_slice(reached);
        }
        Some(owner)
    }

    /// `session`, with all that a call of `access` may reach beside its keys.
    /// One that only reads changes nothing in `graph`, whatever the app may
    /// do there. One that may write searches no index, and finds no results:
    /// it runs again as the shard applies it, where there are none.
    fn open<'held, H: Holding + ?Sized>(
        &'held self,
        session: Session<'held, H>,
        graph: &'held mut (dyn Graphing + Send + 'held),
        access: Access,
    ) -> Session<'held, H> {
        match access {
            Access::Read => {
                let granted = self.graph.map(|_granted| Access::Read);
                let session = session.beside(graph, granted, &self.index);
                session.keeping(&self.worked)
            }
            Access::Write => session.beside(graph, self.graph, &Searched::NONE),
        }
    }

    /// The body that a call which carries none runs.
    fn script(&self) -> Result<&[u8], Abort> {
        self.body().ok_or(Abort::Unscripted)
    }

    /// Notes what `call` reads, if anyone asks for that.
    fn reading(&self, call: &Call) -> Reading {
        match (call.duty(), self.tracing) {
            (None, Tracing::Untold) => Reading::default(),
            (Some(_), _) | (None, Tracing::Told) => Reading::noted(),
        }
    }

    /// What a call of an app runs, if it is one's and its body is kept.
    #[must_use]
    pub fn running(&self) -> Option<Body<'_>> {
        Some(self.body_of(self.digest()?, self.body()?))
    }

    /// The body `bytes`, of `digest`, as a call that has this runs it.
    fn body_of<'body>(&self, digest: Digest, bytes: &'body [u8]) -> Body<'body> {
        let writing = self.release.map_or(Format::FIRST, Release::writing);
        Body::new(digest, bytes, self.allowance)
            .awaited_so(self.awaited)
            .writing_in(writing)
            .drawing_from(self.chance)
    }

    /// The body, if kept.
    #[must_use]
    pub fn body(&self) -> Option<&[u8]> {
        self.body.as_deref()
    }

    /// The digest of the version of the app a call of an app runs, if it
    /// is one's.
    #[must_use]
    pub fn digest(&self) -> Option<Digest> {
        self.release.map(Release::digest)
    }

    /// The version of the app a call of an app runs, if it is one's, with the
    /// format that it writes.
    #[must_use]
    pub const fn release(&self) -> Option<Release> {
        self.release
    }

    /// What the call may use.
    #[must_use]
    pub const fn allowance(&self) -> Allowance {
        self.allowance
    }

    /// Runs `call` at `now` on the keys `holding` holds, with the
    /// process's interpreter: what it replied, what it writes, its body
    /// when it carries it, and why it comes to nothing, if it touched a key
    /// of no name it declares; or why it could not run. A script that
    /// failed writes only its body.
    ///
    /// A script's body lies among the keys, in [`Call::body_key`]; a Wasm
    /// component's lies beside them, and this holds the body of its
    /// digest that the shard keeps there, if it keeps one: what it ran to then
    /// keeps a body the call carries, and writes none. It runs within the
    /// fuel that this holds. It reaches no graph: see [`Kept::run_beside`].
    ///
    /// # Errors
    ///
    /// When `holding` fails.
    pub fn run<H>(
        &self,
        call: &Call,
        now: Deadline,
        holding: &mut H,
    ) -> Result<Result<Ran, Abort>, H::Error>
    where
        H: Holding + Send,
        H::Error: Send,
    {
        self.run_beside(call, now, (holding, &mut Graphless))
    }

    /// Runs `call` as [`Kept::run`] does, with `graph` beside its keys, as
    /// far as this says that it may reach it. What it changes there is for the
    /// caller to keep, or not: a call that failed or stopped changes nothing.
    ///
    /// # Errors
    ///
    /// When `holding` fails.
    pub fn run_beside<H>(
        &self,
        call: &Call,
        now: Deadline,
        (holding, graph): (&mut H, &mut (dyn Graphing + Send)),
    ) -> Result<Result<Ran, Abort>, H::Error>
    where
        H: Holding + Send,
        H::Error: Send,
    {
        let Some(language) = interpreter(call.language()) else {
            return Ok(Err(Abort::Uninterpreted));
        };
        let Some(digest) = call.digest().or_else(|| self.digest()) else {
            return Ok(Err(Abort::Uninstalled));
        };
        let beside = call.is_beside();
        if beside
            && call
                .body()
                .is_some_and(|body| !digest.names_component(body))
        {
            return Ok(Err(Abort::Misdigested));
        }
        let script = match (call.body(), beside) {
            // Lent and not copied: an app's body is megabytes.
            (Some(carried), _) => Cow::Borrowed(carried),
            (None, true) => match self.script() {
                Ok(kept) => Cow::Borrowed(kept),
                Err(abort) => return Ok(Err(abort)),
            },
            (None, false) => match holding.held(&call.body_key())? {
                Some((held, _lasting)) => Cow::Owned(held),
                None => return Ok(Err(Abort::Unscripted)),
            },
        };
        let here = call.duty().and_then(|_| graph.keys().cloned());
        let mut declared = Declared::new(call, here.clone(), (holding, self.reading(call)));
        let keys: &mut (dyn Holding<Error = Unread> + Send) = &mut declared;
        let mut session = self.open(Session::new(now, keys), graph, call.access());
        let logging = call.app_name();
        let logging = logging.and_then(|_app| Logging::begun(digest, now));
        let spent = call.answers().map_or(0, Answers::burned);
        let running = self.body_of(digest, &script).having_burned(spent);
        let came = Came::of(call, (language, running), &mut session);
        let burned = session.burned();
        let (batch, mut asked, mut by_graph, stopped, printed, wanted) = session.into_parts();
        let (failed, strayed, mut read) = declared.into_parts();
        if let Some(error) = failed {
            return Err(error);
        }
        let mut written = batch.ops().iter().map(KvOp::key);
        let undeclared = written
            .find(|key| !is_here(here.as_ref(), key) || !call.declares(key))
            .map(<[u8]>::to_vec);
        let astray = strayed.or(undeclared);
        let wanted = wanted.filter(|_| call.answers().is_some());
        if let (Some(wanted), None, None) = (wanted, &astray, &stopped) {
            let batch = by_graph.written_with(batch);
            read.add(&by_graph.into_read());
            let drawn = call.draws(now).unwrap_or_default();
            let touches = Touches::of(read, &batch);
            let wanted = wanted.of((drawn, self.chance, now), burned);
            return Ok(Ok(Ran::stopped_for((wanted, batch), touches)));
        }
        let (outcome, (interpreted, effect)) =
            came.noted(self, (digest, now, || call.number(now)), &printed);
        let logged = logging.map(|logging| {
            let (trigger, what) = call.asked();
            let left = (outcome, printed, burned);
            logging.ended((trigger, &what), left, || call.number(now))
        });
        let stopped = astray.map(|key| barred(call, key)).or(stopped);
        let (interpreted, stopped) = call.settling(interpreted, stopped);
        let mut writes = match (&interpreted, effect) {
            (Interpreted::Replied(_), Effect::Applied) => by_graph.written_with(batch),
            (Interpreted::Failed(_), _) | (_, Effect::Dropped) => {
                asked = Asked::default();
                WriteBatch::new()
            }
        };
        read.add(&by_graph.into_read());
        let touches = match self.tracing {
            Tracing::Told => Touches::of(read.clone(), &writes),
            Tracing::Untold => Touches::default(),
        };
        let mut keeps = None;
        match (call.body(), beside) {
            (Some(body), true) => keeps = Some(body.into()),
            (Some(body), false) => writes = writes.put(call.body_key(), body.to_vec()),
            (None, _) => {}
        }
        Ok(Ok(Ran {
            reply: interpreted,
            writes,
            keeps,
            stopped,
            asked,
            burned,
            read,
            logged: logged.unwrap_or_default(),
            touches,
            wanted: None,
        }))
    }
}

/// Why `call` came to nothing, which reached for a `key` that it may not. One
/// that it does declare is on another shard.
fn barred(call: &Call, key: Vec<u8>) -> Abort {
    if call.declares(&key) {
        Abort::Ungraphed
    } else {
        Abort::Undeclared(key)
    }
}

/// What a call that ran came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ran {
    reply: Interpreted,
    writes: WriteBatch,
    keeps: Option<Box<[u8]>>,
    stopped: Option<Abort>,
    asked: Asked,
    burned: u64,
    /// What it read of the keys that lie beside the graph, and all that a call
    /// which the shard has an app make read.
    read: ReadSet,
    /// What is to be logged of it.
    logged: Logged,
    touches: Touches,
    /// The requests whose answers it stopped for, and what it would have written
    /// until then.
    wanted: Option<(Wanted, WriteBatch)>,
}

impl Ran {
    /// One that stopped for the answers to `wanted`, and had touched `touches` and
    /// would have written `held`.
    fn stopped_for((wanted, held): (Wanted, WriteBatch), touches: Touches) -> Self {
        Self {
            reply: Interpreted::Failed(UNSENT.to_vec()),
            writes: WriteBatch::new(),
            keeps: None,
            stopped: Some(Abort::Wanting),
            asked: Asked::default(),
            burned: wanted.burned(),
            read: ReadSet::default(),
            logged: Logged::default(),
            touches,
            wanted: Some((wanted, held)),
        }
    }

    /// The requests whose answers it stopped for, if it did: then it
    /// [came to](Ran::into_parts) [`Abort::Wanting`].
    #[must_use]
    pub fn wanted(&self) -> Option<&Wanted> {
        self.wanted.as_ref().map(|(wanted, _)| wanted)
    }

    /// The same, with what it would have written until it stopped: for whoever
    /// holds that for it.
    #[must_use]
    pub const fn take_halted(&mut self) -> Option<(Wanted, WriteBatch)> {
        self.wanted.take()
    }

    /// The keys it touched, also where it stopped for answers: none unless it
    /// ran with what was to [tell](Kept::tracing) them.
    #[must_use]
    pub const fn touches(&self) -> &Touches {
        &self.touches
    }

    /// What is to be logged of the call, with [`log`](crate::log), by whoever
    /// takes what it came to: nothing when it is no app's, or there is
    /// nothing to learn from it.
    #[must_use]
    pub fn logged(&self) -> Option<&Entry> {
        self.logged.entry()
    }

    /// The fuel the interpreter burned running it.
    #[must_use]
    pub const fn burned(&self) -> u64 {
        self.burned
    }

    /// What it replied.
    pub(crate) const fn reply(&self) -> &Interpreted {
        &self.reply
    }

    /// Adds to `reads`, those of its call, what it read beside the graph or
    /// is only known to have read since it ran: a transaction that holds any
    /// of it holds the call back.
    pub(crate) fn add_reads(&self, reads: &mut ReadSet) {
        reads.add(&self.read);
    }

    /// What it writes, unless it stopped.
    pub(crate) fn written(&self) -> Option<&WriteBatch> {
        self.stopped.is_none().then_some(&self.writes)
    }

    /// Whether it did nothing but write keys and reply.
    pub(crate) const fn is_of_keys(&self) -> bool {
        self.stopped.is_none() && self.asked.is_empty() && self.keeps.is_none()
    }

    /// Whether what it did is done: one that failed changes nothing.
    pub(crate) const fn is_done(&self) -> bool {
        matches!(self.reply, Interpreted::Replied(_))
    }

    /// What it replied, what it writes, what else it asked for, nothing
    /// when it failed, and why it comes to nothing, if it reached for what
    /// it may not: a key of no name it declares ([`Abort::Undeclared`]), or
    /// a graph that is not granted it or not held where it ran. Then it may
    /// write, ask for and keep nothing.
    #[must_use]
    pub fn into_parts(self) -> (Interpreted, WriteBatch, Asked, Option<Abort>) {
        (self.reply, self.writes, self.asked, self.stopped)
    }

    /// The Wasm component's body it keeps beside the keys, if it carried
    /// one.
    #[must_use]
    pub fn keeps(&self) -> Option<&[u8]> {
        self.keeps.as_deref()
    }
}

/// The session a script runs on.
pub type Calling<'session, 'held> = Session<'held, dyn Holding<Error = Unread> + Send + 'session>;

/// What a node runs scripts of another language with.
pub trait Interpret: Send + Sync {
    /// Runs `body`, the script `call` names, on `session`, at the moment
    /// the session runs at: what it replies, in the form its gateway
    /// reads. Every replica runs it on the same keys at the same moment,
    /// so it must come to the same: it reads no clock, file or random
    /// source but the session and the call.
    fn interpret(&self, body: Body<'_>, call: &Call, session: &mut Calling<'_, '_>) -> Interpreted;

    /// Reads `code` as a library, as `FUNCTION LOAD` does: its name and
    /// the functions it registers, or the error that refuses it.
    ///
    /// # Errors
    ///
    /// When `code` is no library: what it says, its code first.
    fn register(&self, code: &[u8]) -> Result<Library, String>;

    /// The cards of the procedures `body` holds, by which a question may
    /// be answered: none unless it names some.
    ///
    /// # Errors
    ///
    /// When `body` holds no procedures of the language, or they could not
    /// say: what went wrong.
    fn catalog(&self, _body: Body<'_>) -> Result<Vec<Card>, String> {
        Ok(Vec::new())
    }

    /// Runs the HTTP handler of `body`, which `call` names, with
    /// `incoming` on `session`, as [`Interpret::interpret`] runs a
    /// procedure: the response it gives, or why it gave none, which the
    /// call replies as it failed. A language with no handlers gives none.
    /// Nothing that it wrote or asked for applies unless it gave a
    /// response, and one that is no server error.
    ///
    /// # Errors
    ///
    /// When the handler gave no response: what went wrong.
    fn visit(
        &self,
        _body: Body<'_>,
        _call: &Call,
        _incoming: Incoming,
        _session: &mut Calling<'_, '_>,
    ) -> Result<Response, Vec<u8>> {
        Err(b"ERR the language has no HTTP handlers".to_vec())
    }

    /// The formats of the data of the app that `body` is, which it has said
    /// if any changed: only the first unless the language says.
    ///
    /// # Errors
    ///
    /// When it could not say, or what it said makes no sense: why.
    fn formats(&self, _body: Body<'_>) -> Result<Formats, String> {
        Ok(Formats::default())
    }

    /// How often each of those who use the app that `body` is may ask it for
    /// something, as it says: as often as they like unless the language says.
    ///
    /// # Errors
    ///
    /// When it could not say, or what it said makes no sense: why.
    fn limits(&self, _body: Body<'_>) -> Result<Rules, String> {
        Ok(Rules::default())
    }

    /// Has `body` do its `duty`, which `call` tells more of, on `session`, as
    /// [`Interpret::interpret`] runs a procedure: `None` when it has nothing
    /// to do for it, as every body of a language with no apps.
    fn own(
        &self,
        _duty: Duty,
        _body: Body<'_>,
        _call: &Call,
        _session: &mut Calling<'_, '_>,
    ) -> Option<Interpreted> {
        None
    }

    /// Whether the modules `body` holds are within `sizes`, and it is of
    /// the language, read before an app of it is installed: so unless
    /// the language says.
    ///
    /// # Errors
    ///
    /// [`Unadmitted::Exceeds`] or [`Unadmitted::Unfit`]: why it may not
    /// be installed.
    fn admit(&self, _body: &[u8], _sizes: &Sizes) -> Result<(), Unadmitted> {
        Ok(())
    }

    /// Starts to make `body`, of `digest`, ready to run, apart from the
    /// caller, unless it is: how ready it is. A call of it waits on no
    /// more than what is left. Ready at once unless the language says.
    ///
    /// It must not change what any call of `body` comes to, only when.
    fn prepare(&self, _digest: Digest, _body: Arc<[u8]>) -> Readiness {
        Readiness::Ready
    }

    /// How ready the body of `digest` is, starting nothing, or `None` when
    /// it was never to be prepared here, as far as it knows. Ready unless
    /// the language says.
    fn readiness(&self, _digest: Digest) -> Option<Readiness> {
        Some(Readiness::Ready)
    }

    /// How `body` meets the web: by its procedures, unless it exports an
    /// HTTP handler. A language with no handlers meets it by procedures.
    fn face(&self, _body: Body<'_>) -> Face {
        Face::Procedures
    }

    /// What `body` says it was built with and from, as whoever wrote it spelled
    /// that: nothing unless the language says.
    fn built(&self, _body: &[u8]) -> Option<Vec<u8>> {
        None
    }
}

/// How an app meets the web, at `/<space>/<app>/`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Face {
    /// A request names one of its procedures: `/<space>/<app>/<procedure>`.
    Procedures,
    /// Its HTTP handler answers every request under the app's path.
    Handler,
}

/// The interpreter of each language of this process, once one is given.
static LUA: OnceLock<Arc<dyn Interpret>> = OnceLock::new();
static WASM_INTERPRETER: OnceLock<Arc<dyn Interpret>> = OnceLock::new();

/// Runs calls of `language` with `interpreter` from now on.
///
/// It runs them in every state of this process: one interpreter of each
/// language for the process, as every replica of a shard must run a
/// call alike. A process given none for a language aborts every call of
/// it ([`Abort::Uninterpreted`](crate::Abort::Uninterpreted)).
///
/// # Errors
///
/// `interpreter` back when the process has one of `language` already.
pub fn interpret_with(
    language: Language,
    interpreter: Arc<dyn Interpret>,
) -> Result<(), Arc<dyn Interpret>> {
    interpreters(language).set(interpreter)
}

/// Where the interpreter of `language` is kept.
const fn interpreters(language: Language) -> &'static OnceLock<Arc<dyn Interpret>> {
    match language {
        Language::Lua => &LUA,
        Language::Wasm => &WASM_INTERPRETER,
    }
}

/// Reads `code` as a Lua library with the process's interpreter: its
/// name and the functions it registers.
///
/// # Errors
///
/// When the process has no Lua interpreter, or `code` is no library.
pub fn register(code: &[u8]) -> Result<Library, Unregistered> {
    interpreter(Language::Lua)
        .ok_or(Unregistered::Uninterpreted)?
        .register(code)
        .map_err(Unregistered::Refused)
}

/// The cards of the procedures `body`, of `language`, holds, as the
/// process's interpreter of the language reads them.
///
/// # Errors
///
/// When the process has no interpreter of `language`, or it could not
/// read the cards.
pub fn catalog(language: Language, body: Body<'_>) -> Result<Vec<Card>, Uncatalogued> {
    interpreter(language)
        .ok_or(Uncatalogued::Uninterpreted)?
        .catalog(body)
        .map_err(Uncatalogued::Unread)
}

/// The formats of the data of the app that `body`, of `language`, is, as the
/// process's interpreter of the language reads them.
///
/// # Errors
///
/// When the process has no interpreter of `language`, or it could not read
/// them.
pub fn formats(language: Language, body: Body<'_>) -> Result<Formats, Uncatalogued> {
    interpreter(language)
        .ok_or(Uncatalogued::Uninterpreted)?
        .formats(body)
        .map_err(Uncatalogued::Unread)
}

/// How often each of those who use the app that `body`, of `language`, is may
/// ask it for something, as the process's interpreter of the language reads
/// it.
///
/// # Errors
///
/// When the process has no interpreter of `language`, or it could not read
/// that.
pub fn limits(language: Language, body: Body<'_>) -> Result<Rules, Uncatalogued> {
    interpreter(language)
        .ok_or(Uncatalogued::Uninterpreted)?
        .limits(body)
        .map_err(Uncatalogued::Unread)
}

/// How ready an app's body is to run in this process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Readiness {
    /// Its calls run at once.
    Ready,
    /// It is being made ready: a call of it now waits until it is.
    Preparing,
    /// It cannot run: every call of it fails.
    Unfit,
}

/// Has the process prepare `body`, of `digest`: how ready it is.
///
/// The process's interpreter of apps' components prepares it, as
/// [`Interpret::prepare`] says. A process with no such interpreter runs
/// no app, so has nothing to prepare.
#[must_use = "a body not ready may be left for later"]
pub fn prepare(digest: Digest, body: Arc<[u8]>) -> Readiness {
    interpreter(Language::Wasm).map_or(Readiness::Ready, |interpreter| {
        interpreter.prepare(digest, body)
    })
}

/// How ready the app's body of `digest` is to run in this process, or
/// `None` when it was not told to [`prepare`] it, as
/// [`Interpret::readiness`] says. A process that runs no app has nothing
/// to prepare.
#[must_use]
pub fn readiness(digest: Digest) -> Option<Readiness> {
    interpreter(Language::Wasm).map_or(Some(Readiness::Ready), |interpreter| {
        interpreter.readiness(digest)
    })
}

/// How `body`, of `language`, meets the web, as the process's
/// interpreter of the language reads it: by its procedures when the
/// process has no interpreter of `language`.
#[must_use]
pub fn face(language: Language, body: Body<'_>) -> Face {
    interpreter(language).map_or(Face::Procedures, |interpreter| interpreter.face(body))
}

/// What `body`, of `language`, says it was built with and from, if it does and
/// the process has an interpreter of the language.
#[must_use]
pub fn built(language: Language, body: &[u8]) -> Option<Vec<u8>> {
    interpreter(language)?.built(body)
}

/// Whether `body`, of `language`, may be installed as an app's in a
/// space whose sizes are `sizes`.
///
/// It may be no larger than they let a body be, and its modules must be
/// within them as the process's interpreter of the language reads them.
///
/// # Errors
///
/// As [`Unadmitted`] says.
pub fn admit(language: Language, body: &[u8], sizes: &Sizes) -> Result<(), Unadmitted> {
    let length = u64::try_from(body.len()).unwrap_or(u64::MAX);
    sizes.admit(Measure::Body(length))?;
    interpreter(language)
        .ok_or(Unadmitted::Uninterpreted)?
        .admit(body, sizes)
}

/// Why a body may not be installed as an app's.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unadmitted {
    /// It, or a module it holds, is larger than its space lets it be.
    #[error(transparent)]
    Exceeds(#[from] Exceeds),
    /// The process has no interpreter of its language.
    #[error("the process runs no procedures of the language")]
    Uninterpreted,
    /// It is not of its language, or breaks a rule of it, as this says.
    #[error("{0}")]
    Unfit(String),
}

/// The tag of [`Unadmitted::Exceeds`].
const EXCEEDS: u8 = 0;
/// The tag of [`Unadmitted::Uninterpreted`].
const UNINTERPRETED: u8 = 1;
/// The tag of [`Unadmitted::Unfit`].
const UNFIT: u8 = 2;

impl Unadmitted {
    /// Appends `0 | exceeds`, `1`, or `2 | says` with what it says length
    /// prefixed.
    ///
    /// # Errors
    ///
    /// When what it says is too long to prefix.
    pub fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        match self {
            Self::Exceeds(exceeds) => {
                out.push(EXCEEDS);
                exceeds.encode(out);
            }
            Self::Uninterpreted => out.push(UNINTERPRETED),
            Self::Unfit(says) => {
                out.push(UNFIT);
                put_bytes(out, says.as_bytes()).map_err(Error::too_large)?;
            }
        }
        Ok(())
    }

    /// Reads what [`Unadmitted::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it does not decode.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            EXCEEDS => Ok(Self::Exceeds(Exceeds::decode(reader)?)),
            UNINTERPRETED => Ok(Self::Uninterpreted),
            UNFIT => {
                let says =
                    std::str::from_utf8(reader.bytes()?).map_err(|_| DecodeError::Invalid)?;
                Ok(Self::Unfit(says.to_owned()))
            }
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// Why the cards of a body, or what they say of its data and of how often it
/// may be asked, could not be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Uncatalogued {
    /// The process has no interpreter of its language.
    #[error("the process runs no procedures of the language")]
    Uninterpreted,
    /// The interpreter could not read them, and said this.
    #[error("{0}")]
    Unread(String),
}

/// Why code could not be read as a library.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unregistered {
    /// The process has no interpreter.
    #[error("the process runs no scripts")]
    Uninterpreted,
    /// The interpreter refused it, and said this.
    #[error("{0}")]
    Refused(String),
}

/// The interpreter of `language` of this process, if it has one.
fn interpreter(language: Language) -> Option<&'static dyn Interpret> {
    interpreters(language).get().map(AsRef::as_ref)
}

/// What becomes of what a call wrote and asked for once it replied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Effect {
    /// All of it applies.
    Applied,
    /// None of it does.
    Dropped,
}

impl Effect {
    /// Of a call of an HTTP handler that answered `status`: a server error
    /// says that it could not do what it was asked, and frameworks answer
    /// one for an error that nothing caught, halfway through its writes.
    const fn of(status: u16) -> Self {
        match status {
            500..=599 => Self::Dropped,
            _ => Self::Applied,
        }
    }
}

/// What a call came to, as its interpreter ran it.
enum Came {
    /// A script, a function or a procedure ran, or nothing could.
    Ran(Interpreted),
    /// The app's HTTP handler was asked for the target, took so long and
    /// answered, or gave the reason why it did not.
    Visited(String, Duration, Result<Response, Vec<u8>>),
}

impl Came {
    /// Has `language` run `call` in `running` on `session`.
    fn of(
        call: &Call,
        (language, running): (&'static dyn Interpret, Body<'_>),
        session: &mut Calling<'_, '_>,
    ) -> Self {
        if let Some(duty) = call.duty() {
            let done = language.own(duty, running, call, session);
            return Self::Ran(done.unwrap_or_else(|| duty.undone()));
        }
        if !call.is_web() {
            return Self::Ran(language.interpret(running, call, session));
        }
        let (Some(incoming), Some((_, target))) = (call.incoming(), call.head()) else {
            let reason = b"ERR the call holds no HTTP request".to_vec();
            return Self::Ran(Interpreted::Failed(reason));
        };
        let began = Instant::now();
        let visited = language.visit(running, call, incoming, session);
        Self::Visited(target.to_owned(), began.elapsed(), visited)
    }

    /// What it is logged as, and what is replied. An answer to an HTTP
    /// request, as the version `digest` gave it at `now` having `printed`, is
    /// noted in the journal that `kept` has of the app, for the request of
    /// the number that `request` finds.
    fn noted(
        self,
        kept: &Kept,
        (digest, now, request): (Digest, Deadline, impl FnOnce() -> RequestId),
        printed: &Lines,
    ) -> (Outcome, (Interpreted, Effect)) {
        let (target, took, mut visited) = match self {
            Self::Ran(interpreted) => {
                return (log::done(&interpreted), (interpreted, Effect::Applied));
            }
            Self::Visited(target, took, visited) => (target, took, visited),
        };
        let asked = journal::Asked::new(&target, digest, (now, request()));
        kept.note(asked, took, (&mut visited, printed));
        replied(visited.map(|response| given_by(response, digest)))
    }
}

/// What a call of an HTTP handler replies, as the handler `visited`:
/// the response it gave, as `Response::try_from` reads it, or why it
/// gave none; and what becomes of what it did. Before that, what it is
/// logged as.
fn replied(visited: Result<Response, Vec<u8>>) -> (Outcome, (Interpreted, Effect)) {
    let (status, headers, body) = match visited {
        Ok(response) => response.into_parts(),
        Err(reason) => {
            let reply = Interpreted::Failed(reason);
            return (log::done(&reply), (reply, Effect::Dropped));
        }
    };
    let reply = Vec::try_from(&Response::new(status, headers, body)).map_or_else(
        |_| Interpreted::Failed(b"ERR the handler's response is too large".to_vec()),
        Interpreted::Replied,
    );
    (Outcome::Answered(status), (reply, Effect::of(status)))
}

/// The keys a call may touch, of a holding: a read of any other fails
/// ([`Unread::Undeclared`]), as does a read the holding fails, whose error
/// it keeps.
struct Declared<'call, 'held, H: Holding> {
    call: &'call Call,
    /// The keys that are here, for a call that may declare others: one that
    /// the shard has an app make, which runs though the app's area goes on to
    /// another shard.
    here: Option<Spans>,
    read: Reading,
    holding: &'held mut H,
    failed: Option<H::Error>,
    /// The first key it read that it does not declare, or where the
    /// first such range began.
    strayed: Option<Vec<u8>>,
}

impl<'call, 'held, H: Holding> Declared<'call, 'held, H> {
    fn new(
        call: &'call Call,
        here: Option<Spans>,
        (holding, read): (&'held mut H, Reading),
    ) -> Self {
        Self {
            call,
            here,
            read,
            holding,
            failed: None,
            strayed: None,
        }
    }

    /// The error a read failed with, if one did, the first key a read
    /// strayed to, if one did, and what it read, where that is noted.
    fn into_parts(self) -> (Option<H::Error>, Option<Vec<u8>>, ReadSet) {
        (self.failed, self.strayed, self.read.into_set())
    }

    /// Whether the call may touch the keys from `start` to `end`, which it is
    /// about to read.
    fn may_between(&mut self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> bool {
        self.read.between(start, end);
        let are_here = self.here.as_ref().is_none_or(|here| here.holds(start, end));
        are_here && self.call.declares_between(start, end)
    }

    fn stray<T>(&mut self, key: Bound<&[u8]>) -> Result<T, Unread> {
        let key = match key {
            Bound::Included(key) | Bound::Excluded(key) => key.to_vec(),
            Bound::Unbounded => Vec::new(),
        };
        let _first = self.strayed.get_or_insert(key);
        Err(Unread::Undeclared)
    }

    fn kept<T>(&mut self, read: Result<T, H::Error>) -> Result<T, Unread> {
        read.map_err(|error| {
            let _first = self.failed.get_or_insert(error);
            Unread::Failed
        })
    }
}

impl<H: Holding> Holding for Declared<'_, '_, H> {
    type Error = Unread;

    fn held(&mut self, key: &[u8]) -> Result<Option<(Vec<u8>, Lifetime)>, Unread> {
        if !is_here(self.here.as_ref(), key) || !self.call.declares(key) {
            return self.stray(Bound::Included(key));
        }
        self.read.key(key);
        let read = self.holding.held(key);
        self.kept(read)
    }

    /// The session let the call at them.
    fn beside(&mut self, keys: &[Vec<u8>]) -> Result<Vec<Option<(Vec<u8>, Lifetime)>>, Unread> {
        let read = self.holding.beside(keys);
        self.kept(read)
    }

    /// The session let the call at them.
    fn windows(&mut self, windows: &[Window], most: usize) -> Result<Option<Vec<Entries>>, Unread> {
        let read = self.holding.windows(windows, most);
        self.kept(read)
    }

    fn keys_between(
        &mut self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
    ) -> Result<Vec<Vec<u8>>, Unread> {
        if !self.may_between(start, end) {
            return self.stray(start);
        }
        let read = self.holding.keys_between(start, end);
        self.kept(read)
    }

    fn nth_between(
        &mut self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        index: u64,
    ) -> Result<Option<Vec<u8>>, Unread> {
        if !self.may_between(start, end) {
            return self.stray(start);
        }
        let read = self.holding.nth_between(start, end, index);
        self.kept(read)
    }

    fn count_between(&mut self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> Result<u64, Unread> {
        if !self.may_between(start, end) {
            return self.stray(start);
        }
        let read = self.holding.count_between(start, end);
        self.kept(read)
    }

    fn first_between(
        &mut self,
        order: Order,
        (start, end): (Bound<&[u8]>, Bound<&[u8]>),
        take: u64,
    ) -> Result<Vec<Vec<u8>>, Unread> {
        if !self.may_between(start, end) {
            return self.stray(start);
        }
        let read = self.holding.first_between(order, (start, end), take);
        self.kept(read)
    }

    fn some_between(
        &mut self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        skip: u64,
        take: u64,
    ) -> Result<Vec<Vec<u8>>, Unread> {
        if !self.may_between(start, end) {
            return self.stray(start);
        }
        let read = self.holding.some_between(start, end, skip, take);
        self.kept(read)
    }

    /// The question is asked of the call's app, and what is found is the
    /// app's.
    fn result(&mut self, question: &[u8]) -> Result<Recalled, Unread> {
        let found = self.holding.result(question);
        self.kept(found)
    }
}

/// Whether `key` is among the keys that are `here`, if only some are.
fn is_here(here: Option<&Spans>, key: &[u8]) -> bool {
    here.is_none_or(|here| here.contains(key))
}

#[cfg(test)]
mod tests;
