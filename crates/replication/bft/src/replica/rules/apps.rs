//! What the ledger of a shard keeps for its apps, beside their keys: their
//! bodies, how far their new versions are on the way to everybody and who
//! else may put some, what the members say the web answered them, and the
//! fuel they burned and what they published at the height it applies.

use std::io;

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::NodeId;
use oleaph_crypto::Callers;
use oleaph_shard::{Applied, Shard};
use oleaph_storage::{
    Abort, AppName, Call, Command, Deadline, Digest, FieldedState, Install, Lacked, LogEntry,
    MessageId, OutcallId, Outcalled, Outcome, Packed, Published, Request, Unhanded, Version, Way,
};

use super::Disallowed;
use super::calls::Burned;
use crate::committee::Committee;
use crate::replica::imports::moment;
use crate::replica::pieces::Piece;
use crate::replica::terms::Terms;
use crate::view::{Height, Time};

use self::answers::Answers;
pub use self::answers::Turn;
pub(crate) use self::answers::{given, statement};
use self::bodies::Bodies;
use self::errands::Errands;
pub(crate) use self::errands::{Runs, Spent};
use self::handlers::Handlers;
pub use self::handlers::{Due, Handler};
pub use self::letters::Letter;
use self::letters::Letters;
pub(crate) use self::letters::{Brought, Carried, Incoming, Shown, Unbrought, replied};
pub use self::posts::Posted;
use self::posts::{Logs, Posts};
pub(crate) use self::sitting::Sitting;
pub use self::versions::{
    Commission, Delivered, Delivery, Enrolled, Finding, Pass, Report, Sighting,
};
pub(crate) use self::versions::{Publishing, Rollouts};

mod answers;
mod bodies;
mod errands;
mod handlers;
mod letters;
mod posts;
mod sitting;
mod versions;

/// What a ledger keeps for its apps.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Apps {
    bodies: Bodies,
    rollouts: Rollouts,
    answers: Answers,
    letters: Letters,
    handlers: Handlers,
    burned: Burned,
    posts: Posts,
    logs: Logs,
    publishing: Publishing,
}

impl Apps {
    /// None.
    pub(crate) fn new() -> Self {
        Self {
            bodies: Bodies::new(),
            rollouts: Rollouts::new(),
            answers: Answers::new(),
            letters: Letters::new(),
            handlers: Handlers::new(),
            burned: Burned::new(),
            posts: Posts::new(),
            logs: Logs::new(),
            publishing: Publishing::new(),
        }
    }

    /// What a shard split off this one's keeps for the same apps: their
    /// bodies and publishers, how far their new versions are, what messages
    /// came to, as it holds the keys of some, and what
    /// the handlers that went with it are owed. The members send the
    /// requests that went with it again.
    pub(crate) fn split_off(&self) -> Self {
        Self {
            bodies: self.bodies.split_off(),
            rollouts: self.rollouts.clone(),
            letters: self.letters.clone(),
            handlers: self.handlers.clone(),
            publishing: self.publishing.clone(),
            ..Self::new()
        }
    }

    /// Takes over what `other`, of a shard whose keys came here, keeps for the
    /// same apps. The outcalls it awaits come under ids of this shard, so the
    /// members bring their answers and messages again, also those owed a handler.
    pub(crate) fn join(&mut self, other: &Self) {
        self.bodies.join(other.bodies.split_off());
        self.letters.join(&other.letters);
        self.publishing.join(&other.publishing);
    }

    /// Starts a height at `now`, on `here` with the keys `kv`: drops what
    /// nothing awaits any more, and gives the calls the height's fuel. Tells
    /// which messages it forgot what they came to.
    pub(crate) fn advance(
        &mut self,
        (here, kv): (&Shard, &FieldedState),
        now: Time,
    ) -> Vec<MessageId> {
        self.bodies.advance(now);
        self.publishing.advance(now);
        self.answers.clear_but(kv);
        self.handlers.clear_but((here, kv));
        self.burned = Burned::new();
        self.posts = Posts::new();
        self.logs = Logs::new();
        self.letters.advance(moment(now))
    }

    /// What `carried`, a [`Carried`] as it encodes, shows, as
    /// [`Carried::open`].
    ///
    /// # Errors
    ///
    /// Why it shows nothing.
    pub(crate) fn open(
        (here, terms, _): (&Shard, &Terms, &FieldedState),
        carried: &[u8],
    ) -> Result<Vec<Shown>, Disallowed> {
        let carried = Carried::decode(carried).map_err(|_| Disallowed::new("not a proof"))?;
        carried.open((here, terms))
    }

    /// What `shown` brings the shard, as [`Letters::read`].
    ///
    /// # Errors
    ///
    /// Why it brings nothing.
    pub(crate) fn brought(
        &self,
        (here, _, kv): (&Shard, &Terms, &FieldedState),
        shown: Shown,
    ) -> Result<Brought, Unbrought> {
        let brought = self.letters.read(shown, (here, kv))?;
        // The handler of one it holds runs across shards.
        let due = match &brought {
            Brought::Reply(reply) => Some(Due::Answer(reply.id())),
            Brought::Message(_, call) => {
                call.delivery().map(|delivery| Due::Message(delivery.id()))
            }
            Brought::Known => None,
        };
        let is_held = due.is_some_and(|due| self.handlers.until(due).is_some());
        Ok(if is_held { Brought::Known } else { brought })
    }

    /// The call that hands `outcalled` to the handler of an app of `kv` that
    /// awaits it, if one does.
    pub(crate) fn handing(kv: &FieldedState, outcalled: &Outcalled) -> Option<Call> {
        handlers::handing(kv, outcalled)
    }

    /// As [`Handlers::owe`].
    pub(crate) fn owe(&mut self, outcalled: Outcalled, now: Deadline) {
        self.handlers.owe(outcalled, now);
    }

    /// As [`Handlers::owe_message`].
    pub(crate) fn owe_message(&mut self, sent: OutcallId, call: Box<Call>) {
        self.handlers.owe_message(sent, call);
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
        self.handlers.turns(on, sitting)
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

    /// Adds the message `published` that `app` published at `height`, the
    /// one applied now.
    pub(crate) fn publish(&mut self, height: Height, app: &AppName, published: &Published) {
        self.posts.add(height, app, published);
    }

    /// What they published at the height applied last, unless it was
    /// taken.
    pub(crate) fn take_posted(&mut self) -> Vec<Posted> {
        self.posts.take()
    }

    /// Adds `entry`, which `app` logged at the height applied now.
    pub(crate) fn log(&mut self, app: &AppName, entry: &LogEntry) {
        self.logs.add(app, entry);
    }

    /// What they logged at the height applied last, unless it was taken.
    pub(crate) fn take_logged(&mut self) -> Vec<(AppName, LogEntry)> {
        self.logs.take()
    }

    /// Counts `fuel` more burned at this height.
    pub(crate) const fn burn(&mut self, fuel: u64) {
        self.burned.burn(fuel);
    }

    /// Counts what a call replied, `bytes` bytes, as fuel burned at this
    /// height.
    pub(crate) fn reply(&mut self, bytes: usize) {
        self.burned.reply(bytes);
    }

    /// How much was at this height.
    pub(crate) const fn burned(&self) -> u64 {
        self.burned.get()
    }

    /// Why `command` is not for now, if it is not: the calls before it
    /// burned all this height may, or it gives away keys the shard still
    /// keeps what a message came to for ([`Letters::is_for`]).
    pub(crate) fn holds_back(&self, command: &Command) -> Option<Abort> {
        if self.burned.holds_back(command) {
            return Some(Abort::Crowded);
        }
        let Command::Prepare(prepare) = command else {
            return None;
        };
        let handing = prepare.part().hands()?;
        let gives = handing.way() == Way::Give && self.letters.is_for(handing.span());
        gives.then(|| Unhanded::Busy.into())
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
        let has_answer = self.handlers.until(Due::Answer(id)).is_some();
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
        errands::due(state, (&self.answers, &self.handlers, committee), height)
    }

    /// The first moment there is something in [`Apps::errands`], or that
    /// [`Apps::roll`] comes to something.
    pub(crate) fn errand(
        &self,
        state: (&Shard, &Terms, &FieldedState),
        committee: &Committee,
    ) -> Option<Deadline> {
        let asked = errands::next(state, (&self.answers, &self.handlers, committee));
        asked.into_iter().chain(self.rollouts.due(committee)).min()
    }

    /// As [`letters::letters`], but for those whose reply came.
    pub(crate) fn letters(
        &self,
        (shard, terms, kv): (&Shard, &Terms, &FieldedState),
        sitting: Sitting<'_>,
    ) -> Vec<Letter> {
        let mut letters = letters::letters(kv, (shard, terms), sitting);
        letters.retain(|letter| self.handlers.until(Due::Answer(letter.id())).is_none());
        letters
    }

    /// The requests to the web the member `sitting` is to send for them, and
    /// when.
    pub(crate) fn requests(
        &self,
        kv: &FieldedState,
        sitting: Sitting<'_>,
    ) -> Vec<(OutcallId, Request, Turn)> {
        answers::requests(kv)
            .filter(|(id, _)| self.handlers.until(Due::Answer(*id)).is_none())
            .filter_map(|(id, request)| {
                let turn = self.answers.turn(id, sitting)?;
                Some((id, request, turn))
            })
            .collect()
    }

    /// What the shard applies for `command` on `kv` at `now`, if it takes
    /// `callers`: what becomes of a version on its way is as
    /// [`Rollouts::steer`] says, and any other as [`Publishing::read`] and
    /// [`Bodies::read`].
    ///
    /// # Errors
    ///
    /// As those.
    pub(crate) fn read(
        &mut self,
        kv: &FieldedState,
        command: Command,
        (callers, now): (Callers, Time),
    ) -> Result<Command, Disallowed> {
        let command = match command {
            Command::Install(Install::Steer { app, steer }) => {
                let steered = self.rollouts.steer(kv, (app, steer), moment(now));
                return steered.map(Command::Install);
            }
            Command::Install(install) => self.publishing.read(install, callers)?,
            other @ (Command::Tick | _) => other,
        };
        self.bodies.read(command, now)
    }

    /// The last version of each app that some people got first.
    pub(crate) const fn rollouts(&self) -> &Rollouts {
        &self.rollouts
    }

    /// As [`Rollouts::hear`].
    ///
    /// # Errors
    ///
    /// As [`Rollouts::hear`].
    pub(crate) fn reported(&mut self, member: NodeId, report: &[u8]) -> Result<(), Disallowed> {
        self.rollouts.hear(member, report)
    }

    /// As [`Rollouts::act`].
    pub(crate) fn roll(
        &mut self,
        kv: &FieldedState,
        committee: &Committee,
        now: Deadline,
    ) -> Vec<Install> {
        self.rollouts.act(kv, committee, now)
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
    ) -> Result<Option<Command>, Disallowed> {
        self.publishing.deliver(&mut self.bodies, delivery, by)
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
        now: Time,
    ) -> Result<(), Disallowed> {
        self.publishing.saw(member, sighting, now)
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

    /// As [`Bodies::lacked`], where `kv` has the version of `app` installed.
    pub(crate) fn lacked(&self, kv: &FieldedState, app: &AppName, parts: &[Digest]) -> Vec<Lacked> {
        let mut apps = kv.apps();
        let installed = apps.find(|(name, _)| *name == app);
        self.bodies
            .lacked(parts, installed.map(|(_, kept)| kept.live()))
    }

    /// Drops the bodies of no version of an app that `kv` keeps, ends the
    /// rollouts that `kv` ended, and counts the changes of the live versions.
    pub(crate) fn installed(&mut self, kv: &FieldedState) {
        self.rollouts.installed(kv);
        let versions: Vec<_> = kv
            .apps()
            .flat_map(|(_, kept)| kept.roles())
            .map(|(_, digest)| digest)
            .collect();
        self.bodies.clear_but(&versions);
        self.publishing.installed(kv);
    }

    /// As [`Answers::take`].
    ///
    /// # Errors
    ///
    /// As [`Answers::take`].
    pub(crate) fn answered(
        &mut self,
        on: (&FieldedState, Deadline),
        member: NodeId,
        answer: &[u8],
    ) -> Result<(), Disallowed> {
        self.answers.take(on, member, answer)
    }

    /// Writes them as [`Bodies::cut`], [`Rollouts::encode`],
    /// [`Answers::cut`], [`Letters::cut`], [`Handlers::cut`] and
    /// [`Publishing::encode`] do, one after the other.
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
        self.publishing.encode(out)?;
        Ok(pieces)
    }

    /// Reads what [`Apps::cut`] wrote.
    ///
    /// # Errors
    ///
    /// As [`Bodies::decode`], [`Rollouts::decode`], [`Answers::decode`],
    /// [`Letters::decode`], [`Handlers::decode`] and [`Publishing::decode`].
    pub(crate) fn decode<'c>(
        reader: &mut Reader<'_>,
        chunks: &mut impl Iterator<Item = &'c [u8]>,
    ) -> Result<Self, DecodeError> {
        Ok(Self {
            bodies: Bodies::decode(reader, chunks)?,
            rollouts: Rollouts::decode(reader)?,
            answers: Answers::decode(reader, chunks)?,
            letters: Letters::decode(reader, chunks)?,
            handlers: Handlers::decode(reader, chunks)?,
            publishing: Publishing::decode(reader)?,
            burned: Burned::new(),
            posts: Posts::new(),
            logs: Logs::new(),
        })
    }
}
