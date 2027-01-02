//! What the ledger of a shard keeps for its apps, beside their keys: their
//! bodies, how far their new versions are on the way to everybody and who
//! else may put some, what the members say the web answered them, and the
//! fuel they burned and what they published at the height it applies.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::io;
use std::mem;

use oleaph_changes::{Author, History};
use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::NodeId;
use oleaph_crypto::{Callers, Principal, Trust, Word};
use oleaph_jobs::{Issuer, ServiceKey};
use oleaph_shard::{Applied, FieldedShard, Shard};
use oleaph_storage::{
    Abort, AppName, Call, Command, Deadline, Digest, Editions, FieldedState, Halting, Install,
    Installed, KvOp, Lacked, LogEntry, MessageId, OutcallId, Outcalled, Outcome, Packed, Prefix,
    Published, Request, Steer, Touches, TxnId, Unhanded, Version, Wanted, Way, WriteBatch,
};

use super::Disallowed;
use super::calls::Burned;
use super::makeup::Makeup;
use super::roster::Roster;
use super::shared::{Remade, Residence, Tenant, lasts, timetable};
use crate::committee::Committee;
use crate::order::IngressId;
use crate::rejection::{Fault, Faulty as _, Undone};
use crate::replica::imports::moment;
use crate::replica::pieces::Piece;
use crate::replica::terms::Terms;
use crate::view::{Height, Time};

use self::answers::Answers;
pub use self::answers::{Question, Turn};
pub(crate) use self::answers::{given, statement};
use self::bodies::Bodies;
pub(crate) use self::bodies::Owed;
use self::errands::Errands;
pub(crate) use self::errands::{Runs, Spent};
use self::handlers::Handlers;
pub use self::handlers::{Due, Handler};
use self::letters::Letters;
pub(crate) use self::letters::{Brought, Carried, Incoming, Shown, Unbrought, replied};
pub use self::letters::{Hearsay, Letter};
pub(crate) use self::posts::Logged;
use self::posts::{Logs, Posts};
pub use self::posts::{Posted, Posting};
pub(crate) use self::sitting::Sitting;
use self::unfinished::{Crowded, Unfinished};
pub(crate) use self::unfinished::{Halted, Origin};
use self::versions::{Act, Telling, history};
pub(crate) use self::versions::{Arrival, Lineups, Publishing, Putting, Rollouts, housed};
pub use self::versions::{
    Commission, Consignment, Delivered, Delivery, Finding, Pass, Report, Sighting, Step,
};
pub(crate) use self::words::leaf;
use self::words::{Heard, Words};

mod answers;
mod bodies;
mod errands;
mod handlers;
mod letters;
mod posts;
mod sitting;
mod unfinished;
mod versions;
mod words;

/// What a space that shares its shard is to keep once the command that is about
/// to apply did, as its controller or the committee steered a new version of one
/// of its apps.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Pending {
    rollouts: Option<Rollouts>,
    told: Vec<Telling>,
}

/// What a ledger keeps for its apps.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Apps {
    bodies: Bodies,
    rollouts: Rollouts,
    pending: Pending,
    answers: Answers,
    letters: Letters,
    handlers: Handlers,
    unfinished: Box<Unfinished>,
    burned: Burned,
    posts: Posts,
    logs: Logs,
    publishing: Publishing,
    words: Words,
}

/// What [`Apps`] keeps of the versions that jobs bring.
#[derive(Debug)]
pub(crate) struct Arrivals {
    bodies: Bodies,
    publishing: Publishing,
}

/// What has the apps of the space of `area` do `install`.
fn within(area: Prefix, install: Install) -> Command {
    let install = Box::new(install);
    Command::Install(Install::Within { area, install })
}

impl Apps {
    /// None.
    pub(crate) fn new() -> Self {
        Self {
            bodies: Bodies::new(),
            rollouts: Rollouts::new(),
            pending: Pending::default(),
            answers: Answers::new(),
            letters: Letters::new(),
            handlers: Handlers::new(),
            unfinished: Box::new(Unfinished::new()),
            burned: Burned::new(),
            posts: Posts::new(),
            logs: Logs::new(),
            publishing: Publishing::new(),
            words: Words::default(),
        }
    }

    /// What a shard split off this one's keeps for the same apps: their
    /// bodies and publishers, how far their new versions are, what messages
    /// came to, as it holds the keys of some, the words it heard, and what the
    /// handlers that went with it are owed. The members send the
    /// requests that went with it again.
    pub(crate) fn split_off(&self) -> Self {
        Self {
            bodies: self.bodies.split_off(),
            rollouts: self.rollouts.clone(),
            letters: self.letters.clone(),
            handlers: self.handlers.clone(),
            publishing: self.publishing.clone(),
            words: self.words.clone(),
            ..Self::new()
        }
    }

    /// Takes over what `other`, of a shard whose keys came here, keeps for the
    /// same apps. The outcalls it awaits come under ids of this shard, so the
    /// members bring their answers and messages again, also those owed a handler:
    /// but the calls it gave random values it owes here.
    pub(crate) fn join(&mut self, other: &Self) {
        self.bodies.join(other.bodies.split_off());
        self.letters.join(&other.letters);
        self.handlers.join(&other.handlers);
        self.publishing.join(&other.publishing);
        self.words.join(&other.words);
    }

    /// Starts a height at `now`, on `here` with the keys `kv`: drops what
    /// nothing awaits any more, and gives the calls the height's fuel. Jobs of the
    /// services `theirs` publish apps of the spaces that share the shard. Tells
    /// which messages it forgot what they came to.
    pub(crate) fn advance(
        &mut self,
        (here, kv): (&Shard, &FieldedState),
        (now, theirs): (Time, &[Issuer]),
    ) -> Vec<MessageId> {
        self.bodies.advance(now);
        self.publishing.advance(now, theirs);
        let calls = |question: &Question| self.unfinished.asks(question);
        self.answers.clear_but(kv, calls);
        self.handlers.clear_but((here, kv), moment(now));
        self.burned = Burned::new();
        self.posts = Posts::new();
        self.logs = Logs::new();
        self.words.advance(moment(now));
        self.letters.advance(moment(now))
    }

    /// What `carried`, a [`Carried`] as it encodes, shows, as
    /// [`Carried::open`].
    ///
    /// # Errors
    ///
    /// Why it shows nothing.
    pub(crate) fn open(
        standing: (&Shard, &Terms, &FieldedState),
        (carried, now): (&[u8], Deadline),
    ) -> Result<Vec<Shown>, Disallowed> {
        let carried = Carried::decode(carried).map_err(|_| Disallowed::new("not a proof"))?;
        carried.open(standing, now)
    }

    /// What `shown` brings the shard at `now`, as [`Letters::read`].
    ///
    /// # Errors
    ///
    /// Why it brings nothing.
    pub(crate) fn brought(
        &self,
        (here, _, kv): (&Shard, &Terms, &FieldedState),
        (shown, now): (Shown, Deadline),
    ) -> Result<Brought, Unbrought> {
        if let Shown::Word(word, heard) | Shown::Farewell(word, heard) = &shown {
            words::is_for(word, (here, kv), now)?;
            if !self.words.is_news(*heard) {
                // Or whoever brings it again and again would fill the heights.
                return Err(Disallowed::unawaited("the shard heard so before").into());
            }
            // Or anyone would fill the shard with words that nobody gave.
            if matches!(shown, Shown::Farewell(..)) && !self.words.knows(word) {
                return Err(Disallowed::unawaited("the word was not heard here").into());
            }
        }
        let brought = self.letters.read(shown, (here, kv))?;
        // The handler of one it holds runs across shards, or waits.
        let due = match &brought {
            Brought::Reply(reply) => Some(Due::Answer(reply.id())),
            Brought::Message(_, call) => {
                call.delivery().map(|delivery| Due::Message(delivery.id()))
            }
            Brought::Known | Brought::Word(_) => None,
        };
        let is_held = due.is_some_and(|due| {
            let waits = match due {
                Due::Answer(id) => self.unfinished.is_of(id),
                Due::Message(id) => self.unfinished.delivers(id),
                // Its daemon makes that itself.
                Due::Daemon(_) => false,
            };
            waits || self.handlers.until(due).is_some()
        });
        Ok(if is_held { Brought::Known } else { brought })
    }

    /// The call that hands `outcalled` to the handler of an app of `kv` that
    /// awaits it, if one does.
    pub(crate) fn handing(kv: &FieldedState, outcalled: &Outcalled) -> Option<Call> {
        handlers::handing(kv, outcalled)
    }

    /// As [`Words::hear`].
    pub(crate) fn hear(&mut self, heard: Heard) -> bool {
        self.words.hear(heard)
    }

    /// As [`Words::trusting`].
    pub(crate) fn trusting<'t>(
        &self,
        trust: &'t Trust,
        call: &Call,
        on: (&Shard, &FieldedState),
    ) -> Cow<'t, Trust> {
        self.words.trusting(trust, call, on)
    }

    /// As [`Words::stands`].
    pub(crate) fn stands(
        &self,
        word: &Word,
        on: (&Shard, &FieldedState),
    ) -> Result<(), Disallowed> {
        self.words.stands(word, on)
    }

    /// As [`Handlers::owe`].
    pub(crate) fn owe(&mut self, outcalled: Outcalled, now: Deadline) {
        self.handlers.owe(outcalled, now);
    }

    /// As [`Handlers::owe_message`].
    pub(crate) fn owe_message(&mut self, sent: OutcallId, call: Box<Call>) {
        self.handlers.owe_message(sent, call);
    }

    /// What becomes at `now` of `call`, which writes across shards and asks for
    /// a random value to draw of: `state`, that of the shard of its first key,
    /// gives it one, made of `drawn`, as [`Handlers::pledge`] does, unless it ran
    /// already or may not run. It counts as the fuel a reply as long does.
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub(crate) fn pledge(
        &mut self,
        call: Call,
        (state, now): (&FieldedShard, Deadline),
        drawn: Option<[u8; 32]>,
    ) -> Result<Outcome, Fault> {
        let kv = state.kv();
        let may_run = if state.shard().keys().contains(&call.home()) {
            kv.resolve(&call, now)?.map(drop)
        } else {
            Err(Abort::Ungraphed)
        };
        let is_given = self.handlers.given(&call).is_some();
        let met = kv.comes_to(&call).filter(|_| !is_given);
        if let Some(met) = met.or_else(|| may_run.err().map(Outcome::Aborted)) {
            return Ok(met);
        }
        let area = call.place().cloned();
        Ok(match self.handlers.pledge(call, (drawn, now)) {
            Ok((pledge, bytes)) => {
                self.burned.reply(area.as_ref(), bytes);
                let at = kv.version();
                Outcome::Pledged { at, pledge }
            }
            Err(abort) => Outcome::Aborted(abort),
        })
    }

    /// As [`Handlers::given`].
    pub(crate) fn given(&self, call: &Call) -> Option<[u8; 32]> {
        self.handlers.given(call)
    }

    /// Keeps what the messages for handlers across shards came to that `kv`
    /// tells it of at `now`, and tells which. One that an app of `kv` sent
    /// itself is no other shard's to be shown.
    pub(crate) fn settle(&mut self, kv: &FieldedState, now: Deadline) -> Vec<MessageId> {
        let mut kept = Vec::new();
        for (incoming, outcome) in self.handlers.settle(kv, now) {
            let id = incoming.message();
            let is_own = letters::awaiting(kv, id).is_some();
            if !is_own && self.letters.keep(incoming, Applied::Data(outcome), now) {
                kept.push(id);
            }
        }
        kept
    }

    /// As [`Handlers::owes`].
    pub(crate) fn owes(&self, kv: &FieldedState, call: &Call) -> bool {
        self.handlers.owes(kv, call)
    }

    /// As [`Handlers::turns`].
    pub(crate) fn handlers(
        &self,
        on: (&FieldedState, Deadline),
        sitting: Sitting<'_>,
    ) -> Vec<Handler> {
        let asks = |due| self.asks_apart(due);
        self.handlers.turns(on, sitting, asks)
    }

    /// Whether the call across shards that takes `due` awaits an answer.
    fn asks_apart(&self, due: Due) -> bool {
        self.unfinished
            .asks_apart(|call| Due::of(call) == Some(due))
    }

    /// Whether `call` awaits an answer, as a call across shards.
    pub(crate) fn asks(&self, call: &Call) -> bool {
        Due::of(call).is_some_and(|due| self.asks_apart(due))
    }

    /// As [`Handlers::mishears`].
    pub(crate) fn mishears(&self, call: &Call) -> bool {
        self.handlers.mishears(call)
    }

    /// As [`Handlers::asks_until`].
    pub(crate) fn asks_until(&self, call: &Call) -> Option<Deadline> {
        self.handlers.asks_until(call)
    }

    /// As [`Handlers::recalled`].
    pub(crate) fn recalled(&self, kv: &FieldedState, call: &Call) -> Option<Call> {
        self.handlers.recalled(kv, call)
    }

    /// As [`Handlers::holder`].
    pub(crate) fn holder(&self, call: &Call) -> Option<(TxnId, Deadline)> {
        self.handlers.holder(call)
    }

    /// As [`Handlers::goes_on`].
    pub(crate) fn goes_on(&self, call: &Call, txn: TxnId) -> bool {
        self.handlers.goes_on(call, txn)
    }

    /// Whether `txn` holds the keys of a call at `now` that awaits an answer, or
    /// that had one a short while ago.
    pub(crate) fn holds(&self, txn: TxnId, now: Deadline) -> bool {
        self.unfinished.is_of_txn(txn) || self.handlers.holds(txn, now)
    }

    /// Has the members send what `halting`, a call across shards, stopped for at
    /// the version `at`, at the moment `now`, which `origin` says so of. Once that
    /// is answered, it is [told](Apps::hear_apart).
    ///
    /// # Errors
    ///
    /// [`Abort::Crowded`] when the shard has too much to do yet, and
    /// [`Abort::Wanting`] when the call may not ask for that, now or later.
    pub(crate) fn ask_apart(
        &mut self,
        halting: &Halting,
        (origin, at, now): (Origin, Version, Deadline),
    ) -> Result<(), Abort> {
        let call = halting.call();
        let due = Due::of(call).ok_or(Abort::Wanting)?;
        if self.asks_apart(due) || !self.handlers.may_hear(call) {
            return Err(Abort::Crowded);
        }
        let halted = Halted::new(origin, call.clone(), now);
        let halted = halted.lasting(self.handlers.asks_until(call));
        let wanted = halting.wanted().clone();
        let asking = halted.asking(((at, now), wanted), Touches::default());
        let asking = asking.filter(|asking| !asking.is_over(now));
        let asking = asking.ok_or(Abort::Wanting)?;
        self.keep_halted(asking).map_err(|Crowded| Abort::Crowded)
    }

    /// As [`Handlers::hear`].
    pub(crate) fn hear_apart(
        &mut self,
        call: Call,
        until: (Deadline, Deadline),
        txn: Option<TxnId>,
    ) {
        self.handlers.hear(call, until, txn);
    }

    /// As [`Letters::keep`].
    pub(crate) fn came(&mut self, incoming: Incoming, applied: Applied, now: Deadline) -> bool {
        self.letters.keep(incoming, applied, now)
    }

    /// What message `id` came to, as its leaf holds it.
    pub(crate) fn came_to(&self, id: MessageId) -> Option<Vec<u8>> {
        self.letters.content(id)
    }

    /// What each message came to, as its leaf holds it.
    pub(crate) fn all_came_to(&self) -> impl Iterator<Item = (MessageId, Vec<u8>)> + '_ {
        self.letters.contents()
    }

    /// Adds the message `published` that `app`, one of `area` if that is a
    /// space's, published at the height applied now, and counts it as fuel
    /// that the space burned.
    pub(crate) fn publish(
        &mut self,
        (area, app): (Option<&Prefix>, &AppName),
        published: &Published,
    ) {
        if let Some(area) = area {
            self.burned.publish(area, published.size());
        }
        self.posts.add((area, app), published);
    }

    /// Adds `message`, which a transaction told at the height applied now, on
    /// `area` if that is a space's, and counts it as [`Apps::publish`] does:
    /// every member tells it to every node too.
    pub(crate) fn tell(&mut self, area: Option<&Prefix>, message: &[u8]) {
        if let Some(area) = area {
            self.burned.publish(area, message.len());
        }
        self.posts.tell(area, message);
    }

    /// What they published, and transactions told, at `height`, the one
    /// applied last, unless it was taken.
    pub(crate) fn take_posted(&mut self, height: Height) -> Vec<Posted> {
        self.posts.take(height)
    }

    /// Adds `entry`, which `app`, one of `area` if that is a space's, logged
    /// at the height applied now.
    pub(crate) fn log(&mut self, app: (Option<&Prefix>, &AppName), entry: &LogEntry) {
        self.logs.add(app, entry);
    }

    /// What they logged at the height applied last, unless it was taken.
    pub(crate) fn take_logged(&mut self) -> Vec<Logged> {
        self.logs.take()
    }

    /// Counts `fuel` more burned at this height, by an app of `area` if that is
    /// a space's.
    pub(crate) fn burn(&mut self, area: Option<&Prefix>, fuel: u64) {
        self.burned.burn(area, fuel);
    }

    /// Counts what a call replied, `bytes` bytes, as fuel burned at this
    /// height.
    pub(crate) fn reply(&mut self, area: Option<&Prefix>, bytes: usize) {
        self.burned.reply(area, bytes);
    }

    /// Takes what the apps of `area` burned that it was not told yet.
    pub(crate) fn take_owed(&mut self, area: &Prefix) -> u64 {
        self.burned.take_owed(area)
    }

    /// How much was at this height.
    pub(crate) const fn burned(&self) -> u64 {
        self.burned.get()
    }

    /// Why `command` is not for now, if it is not: the calls before it
    /// burned all this height may, or it is a part of a call across shards for keys
    /// that one which awaits an answer holds, or it gives away keys the shard
    /// still keeps what a message came to for ([`Letters::is_for`]), or that a
    /// call which is not done may touch.
    pub(crate) fn holds_back(&self, command: &Command) -> Option<Abort> {
        if self.burned.holds_back(command) {
            return Some(Abort::Crowded);
        }
        if let Command::Ahead(ahead) = command {
            let reaches = |key: &[u8]| ahead.call().declares(key);
            return self.unfinished.holds_any(reaches).then_some(Abort::Crowded);
        }
        let Command::Prepare(prepare) = command else {
            return None;
        };
        let handing = prepare.part().hands()?;
        let gives = handing.way() == Way::Give
            && (self.letters.is_for(handing.span()) || self.unfinished.is_for(handing.span()));
        gives.then(|| Unhanded::Busy.into())
    }

    /// Whether a call is not for now once those before it burned `fuel` more
    /// at this height.
    pub(crate) const fn is_spent_after(&self, fuel: u64) -> bool {
        self.burned.is_spent_after(fuel)
    }

    /// Whether what they asked for has to wait for another height, as the
    /// calls burned as much as leaves the clients theirs.
    pub(crate) const fn rests(&self) -> bool {
        self.burned.is_half()
    }

    /// What came of a mail, if `command` brings that and an outcall awaits
    /// it.
    pub(crate) fn of_mail(kv: &FieldedState, command: &Command) -> Option<Outcalled> {
        let Command::Mailed(mailed) = command else {
            return None;
        };
        kv.mailed(mailed.clone()).ok()
    }

    /// What a daemon is told that brought what came of the mail of `id`, once
    /// that was handed over: its app has it, or it is to try again.
    pub(crate) fn mailed(&self, kv: &FieldedState, id: OutcallId) -> Outcome {
        let has_answer =
            self.handlers.until(Due::Answer(id)).is_some() || self.unfinished.is_of(id);
        if kv.awaited(id).is_some() && !has_answer {
            Outcome::Aborted(Abort::Crowded)
        } else {
            Outcome::Committed(kv.version())
        }
    }

    /// What the members of `committee` can do of what they asked for, on
    /// `state`, at the version the height began at and its moment.
    pub(crate) fn errands(
        &self,
        state: (&Shard, &Terms, &FieldedState),
        committee: &Committee,
        height: (Version, Deadline),
    ) -> Errands {
        let waiting = self.unfinished.outcalls();
        let kept = (&self.answers, &self.handlers, committee);
        let due = errands::due(state, kept, (height, &waiting));
        due.clearing(self.publishing.leaving(height.1))
    }

    /// The first moment there is something in [`Apps::errands`], or that
    /// [`Apps::roll`] comes to something.
    pub(crate) fn errand(
        &self,
        state: (&Shard, &Terms, &FieldedState),
        committee: &Committee,
    ) -> Option<Deadline> {
        let waiting = self.unfinished.outcalls();
        let kept = (&self.answers, &self.handlers, committee);
        let asked = errands::next(state, kept, &waiting);
        let rolls = self.rollouts.due(committee);
        let leaves = self.publishing.leaves();
        let lands = self.answers.landing(committee);
        let halted = self.unfinished.due();
        let others = [rolls, leaves, lands, halted];
        asked.into_iter().chain(others.into_iter().flatten()).min()
    }

    /// As [`letters::letters`], but for those whose reply came.
    pub(crate) fn letters(
        &self,
        (shard, terms, kv): (&Shard, &Terms, &FieldedState),
        sitting: Sitting<'_>,
    ) -> Vec<Letter> {
        let mut letters = letters::letters(kv, (shard, terms), sitting);
        letters.retain(|letter| {
            let id = letter.id();
            self.handlers.until(Due::Answer(id)).is_none() && !self.unfinished.is_of(id)
        });
        letters
    }

    /// The requests to the web the member `sitting` is to send for them, for
    /// those of the spaces that share the shard, and for the calls that are not
    /// done, and when.
    pub(crate) fn requests(
        &self,
        kv: &FieldedState,
        sitting: Sitting<'_>,
    ) -> Vec<(Question, Request, Turn)> {
        let own = answers::requests(kv);
        let own = own.filter(|(id, _)| self.handlers.until(Due::Answer(*id)).is_none());
        let own = own.map(|(id, request)| (Question::of_shard(id), request));
        // One that cannot read its keys stops at the next height.
        let asking = timetable::asking(kv).unwrap_or_default();
        let theirs = asking.into_iter().flat_map(|tenant| {
            let asked = kv.requests(&tenant.prefix(), usize::MAX);
            asked.unwrap_or_default()
        });
        let theirs = theirs.filter_map(|inquiry| {
            let request = inquiry.request()?.clone();
            Some((Question::of_space(&inquiry), request))
        });
        own.chain(theirs)
            .chain(self.unfinished.questions())
            .filter_map(|(question, request)| {
                let turn = self.answers.turn(&question, sitting)?;
                Some((question, request, turn))
            })
            .collect()
    }

    /// What the shard applies for `command` on `kv` at `now`, which `sender`
    /// signed, if it takes `callers`: what becomes of a version on its way is as
    /// [`Rollouts::steer`] says, and any other as [`Publishing::read`] and
    /// [`Bodies::read`]. To put a body together burns fuel, if a space that
    /// shares the shard has it done, and who publishes its apps it keeps itself,
    /// as [`Roster::enrolling`] says.
    ///
    /// # Errors
    ///
    /// As those.
    pub(crate) fn read(
        &mut self,
        kv: &FieldedState,
        command: Command,
        (sender, callers, now): (Principal, Callers, Time),
    ) -> Result<Command, Undone<Disallowed>> {
        self.pending = Pending::default();
        let command = match command {
            Command::Install(Install::Within { area, install }) => {
                if let Install::Steer { app, steer } = *install {
                    return self.steer_within(kv, (area, app, steer), (sender, now));
                }
                return match Roster::enrolling(kv, (&area, &install), callers)? {
                    Some(enrolled) => Ok(Command::Kv(enrolled)),
                    None => Ok(self.read_within((area, install), now)?),
                };
            }
            Command::Install(Install::Steer { app, steer }) => {
                let named = (app.clone(), steer);
                let (steered, steps) =
                    self.rollouts
                        .steer(Lineups::OfShard(kv), named, moment(now))?;
                let by = Author::Controller(sender);
                self.publishing.tell((&app, steps), &by, now);
                return Ok(Command::Install(steered));
            }
            Command::Install(install) => self.publishing.read(install, callers)?,
            other @ (Command::Tick | _) => other,
        };
        Ok(self.bodies.read(command, now)?)
    }

    /// As [`Apps::read`], of what `steer` says of a version of `app`, of the space
    /// of `area`, by `sender`.
    fn steer_within(
        &mut self,
        kv: &FieldedState,
        (area, app, steer): (Prefix, AppName, Steer),
        (sender, now): (Principal, Time),
    ) -> Result<Command, Undone<Disallowed>> {
        let mut rollouts = housed::of(kv, &area)?;
        let installed = kv.installed(&area).faulty()?;
        let apps = Lineups::OfSpace(&installed);
        let (steered, steps) = rollouts.steer(apps, (app.clone(), steer), moment(now))?;
        let by = Author::Controller(sender);
        let steps = steps.into_iter();
        self.pending = Pending {
            rollouts: Some(rollouts),
            told: steps
                .map(|step| Telling::new(&app, step, (by.clone(), now)))
                .collect(),
        };
        Ok(within(area, steered))
    }

    /// As [`Apps::read`], of `install` for the apps of the space of an area.
    fn read_within(
        &mut self,
        (area, install): (Prefix, Box<Install>),
        now: Time,
    ) -> Result<Command, Disallowed> {
        self.burned.make(&area, self.bodies.weigh(&install)?);
        let command = Command::Install(Install::Within { area, install });
        self.bodies.read(command, now)
    }

    /// As [`Apps::read`], of a command that came with a proof. A part of an app
    /// of a space is of one on its way here then ([`Bodies::land`]).
    ///
    /// # Errors
    ///
    /// As [`Apps::read`].
    pub(crate) fn landed(
        &mut self,
        kv: &FieldedState,
        command: Command,
        by: (Principal, Callers, Time),
    ) -> Result<Command, Undone<Disallowed>> {
        self.pending = Pending::default();
        if let Command::Install(Install::Within { area, install }) = &command
            && let Install::Part(packed) = &**install
        {
            self.bodies.land(packed.clone(), (area, by.2))?;
            return Ok(Command::Tick);
        }
        self.read(kv, command, by)
    }

    /// What `install` does to an app that its history tells of, by what `kv` keeps
    /// before it is applied: `by` has it done at `now`.
    ///
    /// # Errors
    ///
    /// When `kv` cannot be read.
    pub(crate) fn putting(
        kv: &FieldedState,
        install: &Install,
        (by, now): (Author, Time),
    ) -> Result<Option<Putting>, Fault> {
        let Some(putting) = Putting::of(install, by, now) else {
            return Ok(None);
        };
        Ok(Some(if let Install::Within { area, .. } = install {
            putting.over(Lineups::OfSpace(&kv.installed(area)?))
        } else {
            putting.over(Lineups::OfShard(kv))
        }))
    }

    /// The last version of each app of `area` that some people got first, or of
    /// each of the shard's own.
    ///
    /// # Errors
    ///
    /// When `kv` cannot be read, or what it holds of those does not read.
    pub(crate) fn rollouts(
        &self,
        kv: &FieldedState,
        area: Option<&Prefix>,
    ) -> Result<Cow<'_, Rollouts>, Undone<Disallowed>> {
        Ok(match area {
            None => Cow::Borrowed(&self.rollouts),
            Some(area) => Cow::Owned(housed::of(kv, area)?),
        })
    }

    /// As [`Rollouts::hear`].
    ///
    /// # Errors
    ///
    /// As [`Rollouts::hear`].
    pub(crate) fn reported(&mut self, member: NodeId, report: &Report) -> Result<(), Disallowed> {
        self.rollouts.hear(member, report)
    }

    /// The same of `report`, of an app of `tenant`, by the `committee` that the
    /// member is of: what the shard applies for it at `now`, all that comes of
    /// it.
    ///
    /// # Errors
    ///
    /// Why it does not count, as when the step is not over yet, or when `kv`
    /// cannot be read. Nothing changed then.
    pub(crate) fn reported_within(
        &mut self,
        kv: &FieldedState,
        (tenant, member, report): (Tenant, NodeId, &Report),
        (committee, now): (&Committee, Time),
    ) -> Result<Vec<Command>, Undone<Disallowed>> {
        self.pending = Pending::default();
        lasts(kv, tenant)?;
        let area = tenant.prefix();
        let mut rollouts = housed::of(kv, &area)?;
        let at = moment(now);
        rollouts.hear_at((member, report), at)?;
        let installed = kv.installed(&area).faulty()?;
        let acts = rollouts.act(Lineups::OfSpace(&installed), committee, at);
        let told = acts.iter().filter_map(|act| {
            let (step, verdict) = act.step()?;
            let by = (Author::Committee(verdict), now);
            Some(Telling::new(act.app(), step, by))
        });
        self.pending = Pending {
            told: told.collect(),
            rollouts: Some(rollouts),
        };
        let installs = acts.into_iter().map(Act::into_install);
        let installs = installs.map(|install| within(area.clone(), install));
        Ok(installs.collect())
    }

    /// What the shard applies as [`Rollouts::act`] says, which it tells of.
    pub(crate) fn roll(
        &mut self,
        kv: &FieldedState,
        committee: &Committee,
        now: Time,
    ) -> Vec<Install> {
        let acts = self
            .rollouts
            .act(Lineups::OfShard(kv), committee, moment(now));
        for act in &acts {
            if let Some((step, verdict)) = act.step() {
                let by = Author::Committee(verdict);
                self.publishing.tell((act.app(), [step]), &by, now);
            }
        }
        acts.into_iter().map(Act::into_install).collect()
    }

    /// As [`Publishing::awaits`].
    ///
    /// # Errors
    ///
    /// As [`Publishing::awaits`].
    pub(crate) fn awaits(
        &self,
        delivery: &Delivery,
        by: (&Committee, Time),
    ) -> Result<(), Disallowed> {
        self.publishing.awaits(delivery, by)
    }

    /// As [`Publishing::deliver`].
    ///
    /// # Errors
    ///
    /// As [`Publishing::deliver`].
    pub(crate) fn deliver(
        &mut self,
        delivery: Delivery,
        by: (&Committee, Time),
    ) -> Result<Option<(Command, Option<Putting>)>, Disallowed> {
        self.publishing.deliver(&mut self.bodies, delivery, by)
    }

    /// What the shard applies for `consignment`, of `tenant`, on `kv` in a block
    /// of a committee at a time: it is still to count for the space, and to be
    /// [taken in](Self::take_in). `None` when there is nothing left to do.
    ///
    /// # Errors
    ///
    /// Why it is not taken, or when `kv` cannot be read.
    pub(crate) fn consigned(
        &self,
        kv: &FieldedState,
        (tenant, consignment): (Tenant, &Consignment),
        (committee, now): (&Committee, Time),
    ) -> Result<Option<(Command, Author)>, Undone<Disallowed>> {
        let area = tenant.prefix();
        let roster = Roster::of(kv, &area)?;
        let installed = kv.installed(&area).faulty()?;
        let on = (&roster, &installed);
        let asked = consignment.installs(&self.publishing, on, (committee, now))?;
        let (Some((install, by)), Some(manifest)) = (asked, consignment.manifest()) else {
            return Ok(None);
        };
        Ok(match self.bodies.wants(&install, manifest, now)? {
            Owed::Nothing => None,
            Owed::Something => {
                let install = Box::new(install);
                Some((Command::Install(Install::Within { area, install }), by))
            }
        })
    }

    /// What the shard applies for `command`, which [`Apps::consigned`] made of
    /// `consignment`, at `now`, as [`Apps::read`] says. The last part
    /// that it lacked has it make the version ready.
    ///
    /// # Errors
    ///
    /// As [`Apps::read`].
    pub(crate) fn take_in(
        &mut self,
        (command, consignment): (Command, &Consignment),
        now: Time,
    ) -> Result<Command, Disallowed> {
        self.pending = Pending::default();
        let Command::Install(Install::Within { area, install }) = command else {
            return Ok(command);
        };
        let is_part = matches!(*install, Install::Part(_));
        let read = self.read_within((area.clone(), install), now)?;
        let whole = consignment
            .manifest()
            .filter(|manifest| is_part && self.bodies.lacked(manifest.parts(), None).is_empty());
        let Some(manifest) = whole else {
            return Ok(read);
        };
        let ready = Install::Preparation(manifest.clone());
        self.read_within((area, Box::new(ready)), now)
    }

    /// What a version that a job brings changes, to [go
    /// back](Self::go_back) to when it is not put in place.
    pub(crate) fn arrivals(&self) -> Arrivals {
        Arrivals {
            bodies: self.bodies.clone(),
            publishing: self.publishing.clone(),
        }
    }

    /// Has everything of what versions change be as it was at `before`.
    pub(crate) fn go_back(&mut self, before: Arrivals) {
        self.bodies = before.bodies;
        self.publishing = before.publishing;
    }

    /// The app that `version` installs, if it stands in for another one and
    /// `kv` does not have it yet.
    pub(crate) fn newly_lent(&self, kv: &FieldedState, version: &Command) -> Option<AppName> {
        let Command::Install(Install::App { app, .. }) = version else {
            return None;
        };
        let is_new = kv.apps().all(|(name, _)| name != app);
        (is_new && self.publishing.lends(app)).then(|| app.clone())
    }

    /// As [`Publishing::saw`].
    ///
    /// # Errors
    ///
    /// As [`Publishing::saw`].
    pub(crate) fn saw(
        &mut self,
        member: NodeId,
        sighting: &[u8],
        on: (Time, &[Issuer]),
    ) -> Result<(), Disallowed> {
        self.publishing.saw(member, sighting, on)
    }

    /// The newest changes of the versions of `app`, of the space of an area by
    /// `kv`, or of the shard's own.
    ///
    /// # Errors
    ///
    /// When `kv` cannot be read, or what it holds of them does not read.
    pub(crate) fn history(
        &self,
        kv: &FieldedState,
        (area, app): (Option<&Prefix>, &AppName),
    ) -> Result<History, Undone<Disallowed>> {
        let Some(area) = area else {
            return Ok(self.publishing.history(app));
        };
        history::of(kv, area, app)
    }

    /// The CI services whose jobs may put versions of them, `theirs` among them.
    pub(crate) fn issuers(&self, theirs: &[Issuer]) -> Vec<Issuer> {
        self.publishing.issuers(theirs)
    }

    /// When `node` last said that it saw `key` of `issuer`, if that still counts.
    pub(crate) fn last_seen(
        &self,
        node: NodeId,
        issuer: &Issuer,
        key: &ServiceKey,
    ) -> Option<Time> {
        self.publishing.last_seen(node, issuer, key)
    }

    /// What it keeps to let jobs put versions of them.
    pub(crate) const fn publishing(&self) -> &Publishing {
        &self.publishing
    }

    /// As [`Publishing::lacked`].
    pub(crate) fn lacked_for(&self, pass: Pass) -> Option<Vec<Lacked>> {
        self.publishing.lacked(&self.bodies, pass)
    }

    /// As [`Bodies::part`].
    pub(crate) fn part(&self, digest: Digest) -> Option<Packed> {
        self.bodies.part(digest)
    }

    /// As [`Bodies::lacked`], where `kv` has the version of the app installed
    /// that `next` names, one of an area or of the shard's own.
    pub(crate) fn lacked(
        &self,
        kv: &FieldedState,
        next: Option<(Option<&Prefix>, &AppName)>,
        parts: &[Digest],
    ) -> Vec<Lacked> {
        let live = |(area, app): (Option<&Prefix>, &AppName)| {
            let of = |(name, kept): (&AppName, &Editions)| (name == app).then(|| kept.live());
            // One that cannot be read leaves the parts to be sent whole.
            match area {
                Some(area) => kv.installed(area).ok()?.apps().find_map(of),
                None => kv.apps().find_map(of),
            }
        };
        self.bodies.lacked(parts, next.and_then(live))
    }

    /// Drops the bodies of no version of an app that `kv` keeps, ends the
    /// rollouts that `kv` ended, and counts the changes of the live versions,
    /// of which `putting` made the last.
    pub(crate) fn installed(&mut self, kv: &FieldedState, putting: Option<&Putting>) {
        self.rollouts.installed(Lineups::OfShard(kv));
        let versions: Vec<_> = kv.apps().flat_map(|(_, kept)| kept.all()).collect();
        self.bodies.clear_but(None, &versions);
        self.publishing.installed(kv, putting);
    }

    /// The same, once what the apps of `tenant` are has changed: what writes
    /// down what their bodies are made of now, who publishes them, how far their
    /// new versions are and what is told of them, of which `putting` made the last,
    /// and what the bodies take. Nothing of what is the same.
    ///
    /// # Errors
    ///
    /// When `kv` cannot be read, or it does not encode.
    pub(crate) fn installed_in(
        &mut self,
        kv: &FieldedState,
        (tenant, putting): (Tenant, Option<&Putting>),
    ) -> Result<(Vec<WriteBatch>, Option<Remade>), Undone<Disallowed>> {
        let area = tenant.prefix();
        let installed = kv.installed(&area).faulty()?;
        let mut batches: Vec<_> = Roster::following(kv, &area, &installed)?
            .into_iter()
            .collect();
        let before = housed::of(kv, &area)?;
        let apps = Lineups::OfSpace(&installed);
        let pending = mem::take(&mut self.pending);
        let mut rollouts = pending.rollouts.unwrap_or_else(|| before.clone());
        rollouts.installed(apps);
        if rollouts != before {
            batches.push(housed::keeping(&rollouts, &area)?);
        }
        let told = pending.told.into_iter();
        let told: Vec<_> = told
            .chain(putting.and_then(|putting| putting.told(apps)))
            .collect();
        batches.extend(history::following(kv, &area, (&installed, &told)).faulty()?);
        let versions: Vec<_> = installed.versions().collect();
        let made_of = self.bodies.makeup(&area);
        self.bodies.clear_but(Some(&area), &versions);
        let after = self.bodies.makeup(&area);
        if made_of == after {
            return Ok((batches, None));
        }
        let key = Installed::made_of(&area);
        batches.push(if after.is_empty() {
            WriteBatch::new().delete(key)
        } else {
            WriteBatch::new().put(key, after.to_bytes().map_err(Disallowed::new)?)
        });
        let bytes = (made_of.bytes(), after.bytes());
        Ok((batches, Some(Remade::new(tenant, bytes))))
    }

    /// Goes by what `command`, which came with a proof, writes down of what the
    /// bodies of the apps of a space are made of, before it applies: the space
    /// comes to the shard, or goes. Tells what those take.
    ///
    /// # Errors
    ///
    /// When the shard does not hold all of those that come. Nothing changed
    /// then.
    pub(crate) fn moved(&mut self, command: &Command) -> Result<Option<Remade>, Disallowed> {
        let Command::Kv(batch) = command else {
            return Ok(None);
        };
        let of = |op: &KvOp| {
            let (tenant, _own) = Tenant::split(op.key())?;
            let area = tenant.prefix();
            (Installed::made_of(&area) == op.key()).then_some((tenant, area))
        };
        let found = batch.ops().iter().find_map(|op| Some((of(op)?, op)));
        let Some(((tenant, area), op)) = found else {
            return Ok(None);
        };
        let after = op.value().map_or_else(
            || Ok(Makeup::default()),
            |bytes| Makeup::from_bytes(bytes).map_err(Disallowed::new),
        )?;
        let before = self.bodies.makeup(&area).bytes();
        self.bodies.settle(&area, &after)?;
        Ok(Some(Remade::new(tenant, (before, after.bytes()))))
    }

    /// As [`Publishing::forget`].
    pub(crate) fn forget(&mut self, stand_in: &AppName) {
        self.publishing.forget(stand_in);
    }

    /// Whether any call is not done: then one that is to run may have to wait
    /// too.
    pub(crate) fn has_unfinished(&self) -> bool {
        !self.unfinished.is_empty()
    }

    /// The calls that are not done.
    #[cfg(test)]
    pub(crate) const fn unfinished(&self) -> &Unfinished {
        &self.unfinished
    }

    /// Whether the call of ingress `id` is not done.
    pub(crate) fn is_unfinished(&self, id: IngressId) -> bool {
        self.unfinished.has(id)
    }

    /// Whether a call that is not done hands what came of the outcall `id` to its
    /// handler, or delivers it.
    pub(crate) fn is_handling(&self, id: OutcallId) -> bool {
        self.unfinished.is_of(id)
    }

    /// Whether a call that is not done is for the timer under this key, of the
    /// space of this area.
    pub(crate) fn is_firing(&self, timer: (&Prefix, &[u8])) -> bool {
        self.unfinished.fires(timer)
    }

    /// How many calls of the space of `area` are not done.
    pub(crate) fn unfinished_of(&self, area: &Prefix) -> usize {
        self.unfinished.of_area(area)
    }

    /// As [`Unfinished::holds_up`].
    pub(crate) fn holds_up(&self, halted: &Halted, ran: (&Touches, Option<&Wanted>)) -> bool {
        self.unfinished.holds_up(halted, ran)
    }

    /// As [`Unfinished::add`].
    ///
    /// # Errors
    ///
    /// As there.
    pub(crate) fn keep_halted(&mut self, halted: Halted) -> Result<(), Crowded> {
        self.unfinished.add(halted)
    }

    /// As [`Unfinished::next`].
    pub(crate) fn next_halted(&mut self, now: Deadline) -> Option<Halted> {
        self.unfinished.next(now)
    }

    /// Takes out the calls that are not done whose keys `here` does not hold any
    /// more, or whose space left it, as `kv` has it.
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub(crate) fn astray(&mut self, kv: &FieldedState, here: &Shard) -> Result<Vec<Halted>, Fault> {
        let mut left = BTreeSet::new();
        for tenant in self.unfinished.tenants() {
            let tenancy = Undone::apart(Residence::tenancy(kv, tenant))?;
            if !matches!(tenancy, Ok(Some(_))) {
                let _new = left.insert(tenant);
            }
        }
        Ok(self.unfinished.astray(here, &left))
    }

    /// Has the calls that the members of `committee` answered by `now` run again
    /// with that.
    pub(crate) fn hear_answers(&mut self, committee: &Committee, now: Deadline) {
        self.unfinished.hear(&self.answers, committee, now);
    }

    /// As [`Answers::land`].
    pub(crate) fn land(
        &mut self,
        kv: &FieldedState,
        committee: &Committee,
        now: Deadline,
    ) -> Vec<WriteBatch> {
        self.answers.land(kv, committee, now)
    }

    /// As [`Answers::take`], and counts it for the space it is for.
    ///
    /// # Errors
    ///
    /// As [`Answers::take`].
    pub(crate) fn answered(
        &mut self,
        (kv, now): (&FieldedState, Deadline),
        member: NodeId,
        answer: &[u8],
    ) -> Result<Option<Tenant>, Disallowed> {
        let on = (kv, now, |question: &Question| {
            self.unfinished.asks(question)
        });
        let tenant = self.answers.take(on, member, answer)?;
        if let Some(tenant) = tenant {
            self.burned.answer(&tenant.prefix(), answer.len());
        }
        Ok(tenant)
    }

    /// Writes them as [`Bodies::cut`], [`Rollouts::encode`],
    /// [`Answers::cut`], [`Letters::cut`], [`Handlers::cut`],
    /// [`Unfinished::cut`], [`Publishing::encode`] and [`Words::encode`] do, one
    /// after the other.
    ///
    /// # Errors
    ///
    /// As those.
    pub(crate) fn cut(&mut self, out: &mut Vec<u8>) -> io::Result<Vec<Piece>> {
        let mut pieces = self.bodies.cut(out)?;
        self.rollouts.encode(out)?;
        pieces.extend(self.answers.cut(out)?);
        pieces.extend(self.letters.cut(out)?);
        pieces.extend(self.handlers.cut(out)?);
        pieces.extend(self.unfinished.cut(out)?);
        self.publishing.encode(out)?;
        self.words.encode(out)?;
        Ok(pieces)
    }

    /// Reads what [`Apps::cut`] wrote.
    ///
    /// # Errors
    ///
    /// As [`Bodies::decode`], [`Rollouts::decode`], [`Answers::decode`],
    /// [`Letters::decode`], [`Handlers::decode`], [`Unfinished::decode`],
    /// [`Publishing::decode`] and [`Words::decode`].
    pub(crate) fn decode<'c>(
        reader: &mut Reader<'_>,
        chunks: &mut impl Iterator<Item = &'c [u8]>,
    ) -> Result<Self, DecodeError> {
        Ok(Self {
            bodies: Bodies::decode(reader, chunks)?,
            rollouts: Rollouts::decode(reader)?,
            pending: Pending::default(),
            answers: Answers::decode(reader, chunks)?,
            letters: Letters::decode(reader, chunks)?,
            handlers: Handlers::decode(reader, chunks)?,
            unfinished: Box::new(Unfinished::decode(reader, chunks)?),
            publishing: Publishing::decode(reader)?,
            words: Words::decode(reader)?,
            burned: Burned::new(),
            posts: Posts::new(),
            logs: Logs::new(),
        })
    }
}
