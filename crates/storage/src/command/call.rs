//! Calls of scripts written in another language, run as the shard applies
//! them, on every replica alike, in the order of the log.
//!
//! The log holds the script's digest, never its body: the body lies in a
//! key of the slot of the script's first key ([`group::reserved`]), which
//! a call writes the first time it carries the body. A call that names a
//! body its slot does not hold aborts ([`Abort::Unscripted`]), and its
//! gateway sends it again with the body.
//!
//! A script runs on a [`Session`](crate::Session) of the keys it names, and touches no
//! other key ([`Abort::Undeclared`]): the keys of each name it declares,
//! as [`group`] lays them out. What runs it is the node's
//! [`Interpret`](crate::Interpret) of the call's [`Language`].
//!
//! [`Abort::Unscripted`]: crate::Abort::Unscripted
//! [`Abort::Undeclared`]: crate::Abort::Undeclared

use std::io;
use std::ops::Bound;
use std::sync::Arc;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_cohort::Person;
use oleaph_crypto::{Principal, Word};
use oleaph_data::Format;
use oleaph_logs::{RequestId, Trigger};
use oleaph_turns::{Sender, Whose};

use super::body::{Access, Chance, Digest, Random, Release};
use super::install::{Config, DaemonName, Edition, Editions, Pauses, Shown};
use super::outcall::awaited::Answers;
use super::outcall::cause::{Cause, Once};
use super::outcall::daemon::DaemonCall;
use super::outcall::inbound::{self, Incoming};
use super::outcall::message::{Delivery, MessageId};
use super::outcall::signed::SignedRequest;
use super::outcall::{Header, Method, Outcalled, Response, Sent};
use super::txn::{KeyRange, ReadSet};
use crate::across::Deadline;
use crate::command::app::AppName;
use crate::error::{Error, Result};
use crate::group::{self, Slot};
use crate::outcome::{Abort, Interpreted, Pledge};
use crate::span::{End, Prefix, Reach, Span, Spans};
use crate::version::Version;

/// What a call runs: the script or component of a digest, or the Wasm
/// component an app installed on the shard is.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Target {
    /// The script, library or component of the digest.
    Digest(Digest),
    /// The version of the app the shard has installed as the call
    /// applies.
    App(AppName),
}

/// A call of the script of a digest, or of an app, on keys it names, with
/// arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    target: Target,
    keys: Vec<Vec<u8>>,
    /// Its number, and what a call of an app declares besides its keys in the
    /// app's area, if anything: boxed, as it is large.
    beyond: Option<Box<Beyond>>,
    args: Vec<Vec<u8>>,
    body: Option<Box<[u8]>>,
    callee: Callee,
    access: Access,
    /// The first key it may touch and where they end: what
    /// [`Call::reach`] tells, kept as it borrows.
    reach: Option<(Vec<u8>, End)>,
}

/// The number of a call, and what one of an app declares besides its keys in
/// the app's area.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Beyond {
    /// The area of the shard its app is of, if it is not the shard's own.
    within: Option<Prefix>,
    /// The version of the app it runs, if not the one installed: it only
    /// reads then.
    edition: Option<Edition>,
    /// The prefixes of the keys outside its area it declares, as they
    /// are: the space must grant them to the app.
    shared: Vec<Vec<u8>>,
    /// What brought it, if it is to run once.
    cause: Option<Cause>,
    /// Who made it.
    caller: Caller,
    /// The number of the request it is made for, if whoever made it gave it
    /// one.
    request: Option<RequestId>,
    /// Whom it is of, where the version it runs depends on that, if anyone
    /// said.
    person: Option<Person>,
    /// The request that proves who made it, for a shard that does not take
    /// the word of the node that made the call of it. Shared, as copies of
    /// a call are many and the keys and signatures in it are long.
    proof: Option<Arc<SignedRequest>>,
    /// What a shard gave it to draw of, or that it is to, where it writes
    /// across shards that trust no coordinator.
    draw: Option<Random>,
    /// Where it comes from. It is no part of what the call does, and not
    /// written with it.
    from: Option<Sender>,
    /// What came back of the requests it sends and awaits, if somebody sends
    /// them for it.
    answers: Option<Arc<Answers>>,
}

/// Whether `key` starts with one of `prefixes`.
fn begins(prefixes: &[Vec<u8>], key: &[u8]) -> bool {
    prefixes.iter().any(|prefix| key.starts_with(prefix))
}

/// Where a call's body lies among its slot's own keys.
const BODY: &[u8] = b"script:";

/// What sets apart the hash of a call that it [draws](Call::draws) by.
const DRAWN: &str = "oleaph 2027-01 what a call draws";

/// What sets apart the hash that tells a call apart by where it applies.
const PLACED: &str = "oleaph 2027-01 where a call applies";

/// What a value is given to a call across shards as.
const GIVEN: &str = "oleaph 2027-01 what a call is given to draw";

impl Call {
    /// A call of the script of `digest`, which touches the keys of the
    /// names `keys` and is given `args`.
    #[must_use]
    pub fn new(digest: Digest, keys: Vec<Vec<u8>>, args: Vec<Vec<u8>>) -> Self {
        Self::of(Target::Digest(digest), keys, args)
    }

    /// A call of a script of `target`, as [`Call::new`] makes one.
    fn of(target: Target, keys: Vec<Vec<u8>>, args: Vec<Vec<u8>>) -> Self {
        let mut call = Self {
            target,
            keys,
            beyond: None,
            args,
            body: None,
            callee: Callee::Script,
            access: Access::Write,
            reach: None,
        };
        call.reach = call.reached();
        call
    }

    /// The call of the function `name` of the library of `digest`, which
    /// touches the keys of the names `keys` and is given `args`.
    #[must_use]
    pub fn function(digest: Digest, name: Vec<u8>, keys: Vec<Vec<u8>>, args: Vec<Vec<u8>>) -> Self {
        Self {
            callee: Callee::Function(name.into_boxed_slice()),
            ..Self::new(digest, keys, args)
        }
    }

    /// The call of the procedure `name` of the Wasm component of
    /// `digest`, which touches the keys that begin with one of `prefixes`
    /// and is given `args`. Its body lies beside the shard's keys, not
    /// among them in a slot as a script's does.
    #[must_use]
    pub fn procedure(
        digest: Digest,
        name: Vec<u8>,
        prefixes: Vec<Vec<u8>>,
        args: Vec<Vec<u8>>,
    ) -> Self {
        let mut call = Self {
            callee: Callee::Wasm(name.into_boxed_slice()),
            ..Self::new(digest, prefixes, args)
        };
        call.reach = call.reached();
        call
    }

    /// The call of the procedure `name` of the app `app`, which touches
    /// the keys of the app's area ([`AppName::area`]) that begin with
    /// one of `prefixes` there, or every key of the area when it names
    /// none, and is given `args`: it runs the version of the app the shard
    /// has installed as it applies, and never carries a body. Its
    /// procedure names keys from the area, as the prefixes do.
    #[must_use]
    pub fn app(app: AppName, name: Vec<u8>, prefixes: Vec<Vec<u8>>, args: Vec<Vec<u8>>) -> Self {
        let mut call = Self {
            callee: Callee::Wasm(name.into_boxed_slice()),
            ..Self::of(Target::App(app), prefixes, args)
        };
        call.reach = call.reached();
        call
    }

    /// The call of the setup of the app `app`, which touches every key of the
    /// app's area, is told `config` and is made by the shard that installs the
    /// app: no other makes one, and none decodes.
    #[must_use]
    pub(crate) fn setup(app: AppName, config: &Config) -> Self {
        Self::own(app, Duty::Setup, vec![config.bytes().to_vec()])
    }

    /// The call that has the app `app` write `entries`, some keys of its area
    /// and their values, in the format that it writes now, as
    /// [`Call::setup`] makes one.
    #[must_use]
    pub(crate) fn rewriting(app: AppName, entries: Vec<(Vec<u8>, Vec<u8>)>) -> Self {
        let args = entries.into_iter().flat_map(<[Vec<u8>; 2]>::from);
        Self::own(app, Duty::Rewriting, args.collect())
    }

    /// The call of what the change to `format` does once for the app `app`,
    /// as [`Call::setup`] makes one.
    #[must_use]
    pub(crate) fn change(app: AppName, format: Format) -> Self {
        Self::own(app, Duty::Change, vec![format.to_string().into_bytes()])
    }

    /// The call that works out the result for `question`, which this call of an
    /// app asks for, so that others may find it too: of the same version of the
    /// app, and of no one in particular. It reads the same keys, and only reads.
    /// `None` for a call of no app.
    #[must_use]
    pub fn working_out(&self, question: Vec<u8>) -> Option<Self> {
        let app = self.app_name()?.clone();
        let beyond = Beyond {
            within: self.place().cloned(),
            shared: self.shared().to_vec(),
            from: self.sender(),
            ..Beyond::default()
        };
        let mut call = Self {
            callee: Callee::Own(Duty::Result),
            beyond: Some(Box::new(beyond)),
            ..Self::of(Target::App(app), self.keys.clone(), vec![question])
        };
        call.trim();
        call.reach = call.reached();
        Some(call.with_access(Access::Read))
    }

    /// The call of what `duty` says of the app `app`.
    fn own(app: AppName, duty: Duty, args: Vec<Vec<u8>>) -> Self {
        let mut call = Self {
            callee: Callee::Own(duty),
            ..Self::of(Target::App(app), Vec::new(), args)
        };
        call.reach = call.reached();
        call.by(Caller::Shard)
    }

    /// What the call runs where `installed` tells the versions of each app
    /// installed: a call of an app runs the version installed, or the one
    /// that some get first if its person does, or the one it names of those
    /// kept beside that, and carries no body.
    ///
    /// # Errors
    ///
    /// [`Abort::Uninstalled`] when it calls an app not installed, or a
    /// version of one that is not kept, and
    /// [`Abort::Misdigested`] when it calls an app and carries a body.
    pub(crate) fn installed<'kept>(
        &self,
        installed: impl FnOnce(&AppName) -> Option<&'kept Editions>,
    ) -> Result<Release, Abort> {
        match &self.target {
            Target::Digest(digest) => Ok((*digest).into()),
            Target::App(_) if self.body.is_some() => Err(Abort::Misdigested),
            Target::App(app) => installed(app)
                .and_then(|editions| editions.release(self.edition(), || self.person()))
                .ok_or(Abort::Uninstalled),
        }
    }

    /// The call that hands `outcalled` to the handler `sent` names, once:
    /// the shard's own.
    #[must_use]
    pub fn answering(outcalled: &Outcalled, sent: &Sent) -> Self {
        Self::handed(outcalled, sent).brought(Cause::Answer(outcalled.id()))
    }

    /// The same, by which nothing keeps it from running twice.
    pub(crate) fn handed(outcalled: &Outcalled, sent: &Sent) -> Self {
        let person = sent.person();
        let (app, handler, prefixes, args) = Outcalled::handing(Some(outcalled), sent);
        Self::app(app, handler, prefixes, args)
            .by(Caller::Shard)
            .of_person(person)
    }

    /// The call of the HTTP handler of the app `app` with `incoming`,
    /// which touches every key of the app's area: it runs the version of
    /// the app the shard has installed as it applies, and only reads when
    /// `incoming` is a `GET` or `HEAD`. Of a version kept beside that one it
    /// runs that, which only ever reads.
    ///
    /// # Errors
    ///
    /// When `incoming` is too long to encode.
    pub fn web(shown: impl Into<Shown>, incoming: &Incoming) -> Result<Self> {
        let (app, edition) = shown.into().into_parts();
        let mut call = Self {
            callee: Callee::Web,
            ..Self::of(Target::App(app), Vec::new(), vec![Vec::try_from(incoming)?])
        };
        call.reach = call.reached();
        if edition.is_some() {
            call.beyond.get_or_insert_default().edition = edition;
            return Ok(call.with_access(Access::Read));
        }
        Ok(match incoming.method() {
            Method::Get | Method::Head | Method::Query => call.with_access(Access::Read),
            Method::Post | Method::Put | Method::Patch | Method::Delete => call,
        })
    }

    /// The version it runs of the app it calls, unless it is the one the
    /// shard has installed as it applies.
    #[must_use]
    pub fn edition(&self) -> Option<Edition> {
        self.beyond.as_ref().and_then(|beyond| beyond.edition)
    }

    /// The app it calls and the version of it, if it calls one.
    #[must_use]
    pub fn shown(&self) -> Option<Shown> {
        let app = self.app_name()?.clone();
        Some(match self.edition() {
            Some(edition) => Shown::beside(app, edition),
            None => app.into(),
        })
    }

    /// The call of an app, which also touches the keys outside the app's
    /// area that begin with one of `prefixes`, named as they are: the
    /// space must grant them to the app ([`Abort::Ungranted`]). A
    /// call by digest declares no such keys, and is as it was.
    #[must_use]
    pub fn with_shared(mut self, prefixes: Vec<Vec<u8>>) -> Self {
        if matches!(self.target, Target::App(_)) {
            self.beyond.get_or_insert_default().shared = prefixes;
            self.trim();
            self.reach = self.reached();
        }
        self
    }

    /// The call of an app's HTTP handler, which also touches the keys
    /// that begin with one of `prefixes`, which its app's grants open: a
    /// request names no keys, so the shard opens what the space
    /// granted the app as it runs the call, as a binding of a platform's
    /// storage to a function does.
    #[must_use]
    pub(crate) fn opened(self, prefixes: Vec<Vec<u8>>) -> Self {
        self.with_shared(prefixes)
    }

    /// The call, of an app of `area` instead of one of the shard's own: the keys
    /// it declares are the area's. A call by digest is as it was.
    #[must_use]
    pub fn within(mut self, area: Prefix) -> Self {
        if matches!(self.target, Target::App(_)) {
            let beyond = self.beyond.get_or_insert_default();
            for shared in &mut beyond.shared {
                *shared = area.key(shared);
            }
            beyond.within = Some(area);
            self.reach = self.reached();
        }
        self
    }

    /// The area of the shard that the app it calls is of; `None` for one of
    /// the shard's own.
    #[must_use]
    pub fn place(&self) -> Option<&Prefix> {
        self.beyond.as_ref()?.within.as_ref()
    }

    /// Whether it calls an app's HTTP handler.
    #[must_use]
    pub const fn is_web(&self) -> bool {
        matches!(self.callee, Callee::Web)
    }

    /// The call of an app made by `caller`, as the node that took it in
    /// names them: a call by digest is made by no one, and is as it was.
    #[must_use]
    pub fn by(mut self, caller: Caller) -> Self {
        if matches!(self.target, Target::App(_)) {
            self.beyond.get_or_insert_default().caller = caller;
            self.trim();
        }
        self
    }

    /// Who made it: no one for a call by digest.
    #[must_use]
    pub fn caller(&self) -> Caller {
        self.beyond
            .as_ref()
            .map_or(Caller::Anonymous, |beyond| beyond.caller.clone())
    }

    /// The call, made for the request of the number `request`: what is kept of
    /// the call of an app for people to read names it.
    #[must_use]
    pub fn numbered(mut self, request: RequestId) -> Self {
        self.beyond.get_or_insert_default().request = Some(request);
        self
    }

    /// The call, told from every other that asks the same: one that
    /// [nothing tells apart](Call::is_like_another) gets the number that `hash`
    /// makes. Two of them at one moment would else [draw](Call::draws) the same.
    #[must_use]
    pub fn told_apart(self, hash: [u8; 16]) -> Self {
        if self.is_like_another() {
            self.numbered(RequestId::hashed(hash))
        } else {
            self
        }
    }

    /// Whether another call may be the same as this one: it has no
    /// [number](Call::request), and no cause for which it runs once.
    #[must_use]
    pub fn is_like_another(&self) -> bool {
        self.request().is_none() && self.cause().is_none()
    }

    /// The call as it applies at `version`, at the moment `now`,
    /// [told apart](Call::told_apart) by them.
    #[must_use]
    pub fn placed(self, version: Version, now: Deadline) -> Self {
        if !self.is_like_another() {
            return self;
        }
        let hash = if self.app_name().is_some() {
            // People read the number of an app's call, among those of all shards.
            let drawn = self.draws(now).unwrap_or_default();
            let mut hasher = blake3::Hasher::new_derive_key(PLACED);
            let hash = hasher.update(&version.get().to_le_bytes()).update(&drawn);
            let hash = hash.finalize();
            hash.as_bytes().first_chunk().copied().unwrap_or_default()
        } else {
            u128::from(version.get()).to_le_bytes()
        };
        self.told_apart(hash)
    }

    /// The call of an app, of `person`, if anyone: it runs the version of the
    /// app that they get. A call by digest is as it was.
    #[must_use]
    pub fn of_person(mut self, person: Option<Person>) -> Self {
        if matches!(self.target, Target::App(_)) {
            self.beyond.get_or_insert_default().person = person;
            self.trim();
        }
        self
    }

    /// The call of an app, asked for from `from`, if that is known: a node
    /// that has much to do has those who ask take turns by it. It is not
    /// written with the call. A call by digest is as it was.
    #[must_use]
    pub fn sent_from(mut self, from: Option<Sender>) -> Self {
        if matches!(self.target, Target::App(_)) {
            self.beyond.get_or_insert_default().from = from;
            self.trim();
        }
        self
    }

    /// The call, made by somebody who sends the requests that it awaits the
    /// answers to, with the `answers` that came so far.
    #[must_use]
    pub fn hearing(mut self, answers: Answers) -> Self {
        self.beyond.get_or_insert_default().answers = Some(Arc::new(answers));
        self
    }

    /// The same call, made where somebody sends the requests that it awaits the
    /// answers to: with no answers yet, unless it has some.
    #[must_use]
    pub fn awaiting(self) -> Self {
        if self.answers().is_some() {
            self
        } else {
            self.hearing(Answers::default())
        }
    }

    /// The same call, as whoever makes it does: nothing came back of any request
    /// yet.
    #[must_use]
    pub fn unanswered(mut self) -> Self {
        if let Some(beyond) = &mut self.beyond {
            beyond.answers = None;
        }
        self.trim();
        self
    }

    /// What came back of the requests that it awaits, if somebody sends them.
    #[must_use]
    pub fn answers(&self) -> Option<&Answers> {
        self.beyond.as_ref()?.answers.as_deref()
    }

    /// Where it was asked for from, if that is known.
    #[must_use]
    pub fn sender(&self) -> Option<Sender> {
        self.beyond.as_ref().and_then(|beyond| beyond.from)
    }

    /// Whose it is, in `space`, which is a number that tells spaces apart:
    /// its app's, or that of all calls by digest there.
    #[must_use]
    pub fn whose(&self, space: u32) -> Whose {
        let app = self.app_name().map(AppName::as_str);
        Whose::of((space, self.place(), app)).from(self.sender())
    }

    /// The number of the request it is made for, if it has one: the
    /// message's, for a call that delivers one, which is the same however
    /// often it is delivered.
    #[must_use]
    pub fn request(&self) -> Option<RequestId> {
        let delivered = self
            .delivery()
            .map(|delivery| RequestId::from(delivery.id()));
        delivered.or_else(|| self.beyond.as_ref().and_then(|beyond| beyond.request))
    }

    /// The number of the request it is made for as it runs at `now`, made of
    /// what it [draws](Call::draws) when it was given none: every replica that
    /// runs it finds the same.
    pub(crate) fn number(&self, now: Deadline) -> RequestId {
        self.request().unwrap_or_else(|| {
            let drawn = self.draws(now).unwrap_or_default();
            let hash = drawn.first_chunk().copied();
            RequestId::hashed(hash.unwrap_or_default())
        })
    }

    /// Whom it is of: who it was said to be of, or the principal who made
    /// it, or else whoever makes calls of the same keys.
    #[must_use]
    pub fn person(&self) -> Person {
        let said = self.beyond.as_ref().and_then(|beyond| beyond.person);
        said.unwrap_or_else(|| match self.caller() {
            Caller::Principal(principal) => Person::named(principal.as_bytes()),
            Caller::Anonymous | Caller::Shard | Caller::Daemon(_) => Person::named(&self.home()),
        })
    }

    /// The call, carrying `request`, which its caller signed and which asks
    /// for it.
    #[must_use]
    pub fn proven(mut self, request: SignedRequest) -> Self {
        if matches!(self.target, Target::App(_)) {
            self.beyond.get_or_insert_default().proof = Some(Arc::new(request));
        }
        self
    }

    /// The request that proves who made it, if it carries one: a proof
    /// only once whoever takes the call checked that it is the one the
    /// request asks for.
    #[must_use]
    pub fn proof(&self) -> Option<&SignedRequest> {
        self.beyond
            .as_ref()
            .and_then(|beyond| beyond.proof.as_deref())
    }

    /// The word of an app that lets whoever signed the request it carries speak
    /// for someone, if they show one.
    #[must_use]
    pub fn word(&self) -> Option<&Word> {
        self.proof()?.word()
    }

    /// What the shard has the app it calls do for itself, if it is a call of
    /// the shard's own.
    #[must_use]
    pub const fn duty(&self) -> Option<Duty> {
        match self.callee {
            Callee::Own(duty) => Some(duty),
            Callee::Script | Callee::Function(_) | Callee::Wasm(_) | Callee::Web => None,
        }
    }

    /// The change that it is the once of, if it is one's.
    pub(crate) fn changes_to(&self) -> Option<Format> {
        let number = self
            .args
            .first()
            .filter(|_| self.duty() == Some(Duty::Change));
        let number = std::str::from_utf8(number?).ok()?;
        number.parse().map(Format::new).ok()
    }

    /// The keys whose values it is given to write in another format, if it
    /// [is to](Duty::Rewriting).
    pub(crate) fn rewrites(&self) -> impl Iterator<Item = Vec<u8>> + '_ {
        let area = self.area().filter(|_| self.duty() == Some(Duty::Rewriting));
        area.into_iter().flat_map(|area| {
            let keys = self.args.iter().step_by(2);
            keys.map(move |key| [area.as_slice(), key].concat())
        })
    }

    /// Whether the value of `key` is among those that it is given to write in
    /// another format.
    #[must_use]
    pub fn is_to_rewrite(&self, key: &[u8]) -> bool {
        self.rewrites().any(|given| given == key)
    }

    /// The request it hands an app's HTTP handler, if it calls one.
    #[must_use]
    pub fn incoming(&self) -> Option<Incoming> {
        self.args
            .first()
            .filter(|_| self.is_web())
            .and_then(|bytes| Incoming::try_from(bytes.as_slice()).ok())
    }

    /// Whether its caller may tell an app's handler of the `WebSocket` that it
    /// names, if it names one.
    ///
    /// On a connection whose name says whose it is
    /// ([`connection_of`](crate::connection_of)), only its owner says
    /// anything. Anyone may say that it ended: its owner is gone then, and
    /// the node that kept it is believed no more than another. A handler has
    /// to take that as a hint.
    #[must_use]
    pub fn is_its_to_tell(&self) -> bool {
        self.incoming().is_none_or(|incoming| {
            let (_, _, headers, body) = incoming.into_parts();
            tells(&self.caller(), &headers, &body)
        })
    }

    /// Drops what it declares besides its keys when that is nothing.
    fn trim(&mut self) {
        self.beyond = self
            .beyond
            .take()
            .filter(|beyond| **beyond != Beyond::default());
    }

    /// The call delivering a message, as [`Delivery`] tells: a call by
    /// digest delivers none, and is as it was.
    #[must_use]
    pub fn delivering(self, delivery: Delivery) -> Self {
        self.brought(Cause::Message(delivery))
    }

    /// The call as the program of `daemon` makes it: as `numbered` says, if
    /// it is made in a turn and may write, so that it runs once.
    #[must_use]
    pub fn from_daemon(self, daemon: DaemonName, numbered: Option<DaemonCall>) -> Self {
        let writes = self.access == Access::Write;
        let call = self.by(Caller::Daemon(daemon));
        match numbered.filter(|_| writes) {
            Some(numbered) => call.brought(Cause::Daemon(numbered)),
            None => call,
        }
    }

    /// The daemon whose program makes it, if it says so all through: one that
    /// names another in what brought it is of neither.
    #[must_use]
    pub fn by_daemon(&self) -> Option<&DaemonName> {
        let Caller::Daemon(daemon) = &self.beyond.as_ref()?.caller else {
            return None;
        };
        let agrees = match self.cause() {
            None => true,
            Some(Cause::Daemon(call)) => call.daemon() == daemon,
            Some(Cause::Message(_) | Cause::Answer(_)) => false,
        };
        agrees.then_some(daemon)
    }

    fn brought(mut self, cause: Cause) -> Self {
        if matches!(self.target, Target::App(_)) {
            self.beyond.get_or_insert_default().cause = Some(cause);
        }
        self
    }

    /// The call that delivers `sent`, if it is a message, once a shard
    /// stamped it for its delivery: of the procedure it names, on the
    /// prefixes it declares, with its arguments.
    #[must_use]
    pub fn delivered(sent: &Sent) -> Option<Self> {
        let (delivery, _parts) = sent.delivering()?;
        Self::messaged(sent).map(|call| call.delivering(delivery))
    }

    /// The same, of one no shard stamped, by which nothing keeps it from running
    /// twice.
    pub(crate) fn messaged(sent: &Sent) -> Option<Self> {
        let (app, procedure, prefixes, args) = sent.message()?;
        let call = Self::app(app, procedure, prefixes, args);
        Some(call.by(Caller::Shard).of_person(sent.person()))
    }

    /// The message it delivers, if it delivers one.
    #[must_use]
    pub fn delivery(&self) -> Option<Delivery> {
        match self.cause()? {
            Cause::Message(delivery) => Some(*delivery),
            Cause::Answer(_) | Cause::Daemon(_) => None,
        }
    }

    /// What brought it, if it runs once however often it is made.
    #[must_use]
    pub fn cause(&self) -> Option<&Cause> {
        self.beyond
            .as_ref()
            .and_then(|beyond| beyond.cause.as_ref())
    }

    /// What names the call of a daemon's program that it is among all that they
    /// make: `None` of any other call.
    #[must_use]
    pub fn of_daemon(&self) -> Option<MessageId> {
        match self.cause()? {
            Cause::Daemon(call) => MessageId::try_from(call).ok(),
            Cause::Message(_) | Cause::Answer(_) => None,
        }
    }

    /// Whether a shard makes it, of a message or an answer it holds, or with a
    /// random value that it gave it: no caller signed a request that tells
    /// another shard so.
    #[must_use]
    pub fn is_by_shard(&self) -> bool {
        let of_what_it_holds = match self.cause() {
            Some(Cause::Message(_) | Cause::Answer(_)) => true,
            Some(Cause::Daemon(_)) | None => false,
        };
        let given = matches!(self.draw(), Some(Random::Given(_)));
        given || (of_what_it_holds && self.proof().is_none())
    }

    /// That it ran and replied `reply`, if it is to run once.
    pub(crate) fn once(&self, reply: &Interpreted) -> Option<Once> {
        self.cause()?.once((self.app_name(), || self.home()), reply)
    }

    /// The prefixes of the keys outside its app's area it declares.
    #[must_use]
    pub fn shared(&self) -> &[Vec<u8>] {
        self.beyond
            .as_ref()
            .map_or(&[], |beyond| beyond.shared.as_slice())
    }

    /// The call of the handler `sent` names, given nothing: where the
    /// keys it touches lie. The shard makes it, and the one that holds its
    /// [`home`](Self::home) awaits the answer.
    #[must_use]
    pub fn handling(sent: &Sent) -> Self {
        let (app, handler, prefixes, args) = Outcalled::handing(None, sent);
        Self::app(app, handler, prefixes, args).by(Caller::Shard)
    }

    /// The first key it may touch and where they end.
    fn reached(&self) -> Option<(Vec<u8>, End)> {
        self.groups().reduce(|(first, past), (start, end)| {
            let past = match (past, end) {
                (End::Before(past), End::Before(end)) => End::Before(past.max(end)),
                (End::Unbounded, _) | (_, End::Unbounded) => End::Unbounded,
            };
            (first.min(start), past)
        })
    }

    /// The keys it may touch, from the first to past the last, where they
    /// say where it falls among the shard's keys.
    #[must_use]
    pub fn reach(&self) -> Option<Reach<'_>> {
        let (first, past) = self.reach.as_ref()?;
        match past {
            End::Before(past) => Reach::of([first.as_slice(), past.as_slice()]),
            End::Unbounded => Some(Reach::from(first)),
        }
    }

    /// The call carrying the script's body, which its slot keeps once it
    /// applies. The body's digest is the call's: the caller checks it.
    #[must_use]
    pub fn with_body(mut self, body: Vec<u8>) -> Self {
        self.body = Some(body.into_boxed_slice());
        self
    }

    /// What it runs.
    #[must_use]
    pub const fn target(&self) -> &Target {
        &self.target
    }

    /// The digest of what it runs, unless it calls an app by name.
    #[must_use]
    pub const fn digest(&self) -> Option<Digest> {
        match &self.target {
            Target::Digest(digest) => Some(*digest),
            Target::App(_) => None,
        }
    }

    /// The app it calls by name, if it does.
    #[must_use]
    pub const fn app_name(&self) -> Option<&AppName> {
        match &self.target {
            Target::App(app) => Some(app),
            Target::Digest(_) => None,
        }
    }

    /// What it declares of the keys it touches: the names of their groups
    /// for a script or a library's function, the prefixes they begin with
    /// for a Wasm procedure.
    #[must_use]
    pub fn keys(&self) -> &[Vec<u8>] {
        &self.keys
    }

    /// What it is given.
    #[must_use]
    pub fn args(&self) -> &[Vec<u8>] {
        &self.args
    }

    /// The body it carries, if it does.
    #[must_use]
    pub fn body(&self) -> Option<&[u8]> {
        self.body.as_deref()
    }

    /// What of its body it runs.
    #[must_use]
    pub const fn callee(&self) -> &Callee {
        &self.callee
    }

    /// The name of the function of its library it calls, if it calls one.
    #[must_use]
    pub fn function_name(&self) -> Option<&[u8]> {
        match &self.callee {
            Callee::Function(name) => Some(name),
            Callee::Script | Callee::Wasm(_) | Callee::Web | Callee::Own(_) => None,
        }
    }

    /// The name of the Wasm procedure it calls, if it calls one.
    #[must_use]
    pub fn procedure_name(&self) -> Option<&[u8]> {
        match &self.callee {
            Callee::Wasm(name) => Some(name),
            Callee::Script | Callee::Function(_) | Callee::Web | Callee::Own(_) => None,
        }
    }

    /// The call, which may write only if `access` lets it: its script
    /// fails if it writes where it may not.
    #[must_use]
    pub const fn with_access(mut self, access: Access) -> Self {
        self.access = access;
        self
    }

    /// The call as part of it sees it that only reads, whatever the rest may do:
    /// it reaches the same keys, and is given nothing.
    #[must_use]
    pub fn reading(&self) -> Self {
        Self {
            target: self.target.clone(),
            keys: self.keys.clone(),
            beyond: self.beyond.clone(),
            args: Vec::new(),
            body: None,
            callee: self.callee.clone(),
            access: Access::Read,
            reach: self.reach.clone(),
        }
    }

    /// Whether it may write.
    #[must_use]
    pub const fn access(&self) -> Access {
        self.access
    }

    /// The language that its body is written in.
    pub(crate) const fn language(&self) -> Language {
        self.callee.language()
    }

    /// Whether its body lies beside the shard's keys rather than among
    /// them: a Wasm component's does.
    pub(crate) const fn is_beside(&self) -> bool {
        matches!(self.callee, Callee::Wasm(_) | Callee::Web | Callee::Own(_))
    }

    /// A key of the shard that runs it: its body's, or for a Wasm
    /// procedure, the first it may touch, or the first of all when it may
    /// touch none. For an app's HTTP handler and what a shard has an app do
    /// it is the first of the app's area, whatever keys outside it each shard
    /// opens to them, but for the call that rewrites values: the first of
    /// theirs.
    #[must_use]
    pub fn home(&self) -> Vec<u8> {
        let by_shard = self.is_web() || self.duty().is_some();
        let area = self.area().filter(|_| by_shard);
        let its = area.map(|area| self.rewrites().next().unwrap_or(area));
        its.unwrap_or_else(|| {
            if self.is_beside() {
                let first = self.reach.as_ref().map(|(first, _past)| first.clone());
                first.unwrap_or_default()
            } else {
                self.body_key()
            }
        })
    }

    /// The slot a script runs in: its first name's, or its digest's when
    /// it names none.
    #[must_use]
    pub fn slot(&self) -> Slot {
        self.keys.first().map_or_else(
            || match &self.target {
                Target::Digest(digest) => Slot::of(digest.hex().as_bytes()),
                Target::App(app) => Slot::of(app.as_str().as_bytes()),
            },
            |name| Slot::of(name),
        )
    }

    /// The key its slot keeps its body in.
    #[must_use]
    pub fn body_key(&self) -> Vec<u8> {
        let mut rest = BODY.to_vec();
        rest.extend_from_slice(match &self.target {
            Target::Digest(digest) => digest.bytes(),
            Target::App(app) => app.as_str().as_bytes(),
        });
        group::reserved(self.slot(), &rest)
    }

    /// The keys of each name or prefix it declares, from the first to
    /// where they end: for a call of an app, within the app's area, all
    /// of it when it declares none.
    fn groups(&self) -> impl Iterator<Item = (Vec<u8>, End)> + '_ {
        let beside = self.is_beside();
        let area = self.area();
        let whole = match (&area, self.keys.is_empty()) {
            (Some(area), true) => Some((area.clone(), End::past_prefix(area))),
            _ => None,
        };
        self.keys
            .iter()
            .map(move |declared| match &area {
                Some(area) => {
                    let prefix = [area.as_slice(), declared].concat();
                    let end = End::past_prefix(&prefix);
                    (prefix, end)
                }
                None if beside => (declared.clone(), End::past_prefix(declared)),
                None => (group::prefix(declared), End::Before(group::end(declared))),
            })
            .chain(whole)
            .chain(
                self.shared()
                    .iter()
                    .map(|prefix| (prefix.clone(), End::past_prefix(prefix))),
            )
    }

    /// The keys a call of an app names its keys from, its app's area; none
    /// for a call by digest, which names keys as they are.
    #[must_use]
    pub fn area(&self) -> Option<Vec<u8>> {
        let area = self.app_name()?.area();
        Some(match self.place() {
            Some(place) => place.key(&area),
            None => area,
        })
    }

    /// The keys it may touch: those of each name or prefix it declares.
    pub fn spans(&self) -> impl Iterator<Item = Span> + '_ {
        let groups = self.groups();
        groups.filter_map(|(start, end)| Span::new(start, end))
    }

    /// Whether `key` is one it may touch: whether one of [`Call::spans`]
    /// holds it, which it tells without making them, as a call asks for
    /// each key it touches.
    #[must_use]
    pub fn declares(&self, key: &[u8]) -> bool {
        let own = match self.app_name() {
            Some(app) => self
                .place()
                .map_or(Some(key), |place| place.strip(key))
                .and_then(|key| app.within(key))
                .is_some_and(|rest| self.keys.is_empty() || begins(&self.keys, rest)),
            None if self.is_beside() => begins(&self.keys, key),
            None => {
                let mut names = self.keys.iter();
                names.any(|name| key.starts_with(&group::prefix(name)))
            }
        };
        own || begins(self.shared(), key)
    }

    /// Whether the keys from `start` to `end` lie within the keys of one
    /// name or prefix it declares.
    #[must_use]
    pub fn declares_between(&self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> bool {
        self.groups().any(|(first, past)| {
            let after_first = match start {
                Bound::Included(start) | Bound::Excluded(start) => start >= first.as_slice(),
                Bound::Unbounded => false,
            };
            let before_past = match (end, &past) {
                (_, End::Unbounded) => true,
                (Bound::Excluded(end), End::Before(past)) => end <= past.as_slice(),
                (Bound::Included(end), End::Before(past)) => end < past.as_slice(),
                (Bound::Unbounded, End::Before(_)) => false,
            };
            after_first && before_past
        })
    }

    /// What it reads, so that a transaction that holds its keys holds it
    /// back: every key of each name or prefix it declares, and a script's
    /// body. A call that the shard has an app make declares every key of the
    /// app, and is held back by those that it did read, as
    /// [`Ran`](crate::Ran) adds.
    pub(crate) fn reads(&self) -> ReadSet {
        let mut reads = ReadSet::default();
        if self.duty().is_some() {
            self.rewrites().for_each(|key| reads.add_key(&key));
            return reads;
        }
        if !self.is_beside() {
            reads.add_key(&self.body_key());
        }
        for (start, end) in self.groups() {
            reads.add_range(KeyRange::new(Bound::Included(&start), end.bound()));
        }
        reads
    }

    /// Whether every key it may touch, and a script's body, lie in
    /// `held`: a call that does not fits no one shard, and runs on none
    /// until calls run across shards.
    #[must_use]
    pub fn fits(&self, held: &Spans) -> bool {
        (self.is_beside() || held.contains(&self.body_key()))
            && self
                .groups()
                .all(|(start, end)| held.holds(Bound::Included(&start), end.bound()))
    }

    /// Whether `reply`, what the call replied, is what an app's HTTP handler
    /// answers, and no error of its.
    #[must_use]
    pub fn is_answered_by(&self, reply: &Interpreted) -> bool {
        let Interpreted::Replied(bytes) = reply else {
            return false;
        };
        self.is_web()
            && Response::try_from(bytes.as_slice()).is_ok_and(|response| response.is_answer())
    }

    /// The method of the request it hands an app's HTTP handler, if it calls
    /// one, and the path and query that it asks for.
    pub(crate) fn head(&self) -> Option<(Method, &str)> {
        inbound::head(self.args.first().filter(|_| self.is_web())?)
    }

    /// What tells the code that it runs from the rest of its app's, in parts:
    /// the name of a procedure, or the method of a request and each part of its
    /// path. It has none otherwise.
    #[must_use]
    pub fn route(&self) -> Vec<Box<[u8]>> {
        if let Some((method, target)) = self.head() {
            let method = AsRef::<str>::as_ref(&method).as_bytes().into();
            let parts = path_of(target)
                .split('/')
                .map(|part| part.as_bytes().into());
            return std::iter::once(method).chain(parts).collect();
        }
        self.procedure_name().map(Box::from).into_iter().collect()
    }

    /// What made the call, and what it was asked: the path of a request,
    /// without the query, where people put what is not to be kept.
    pub(crate) fn asked(&self) -> (Trigger, String) {
        if let Some((_, target)) = self.head() {
            return (Trigger::Http, path_of(target).to_owned());
        }
        if let Some(duty) = self.duty() {
            let trigger = match duty {
                Duty::Setup => Trigger::Setup,
                Duty::Rewriting | Duty::Change => Trigger::Migration,
                Duty::Result => Trigger::Procedure,
            };
            return (trigger, String::new());
        }
        let trigger = match self.cause() {
            Some(Cause::Message(_)) => Trigger::Message,
            Some(Cause::Answer(_)) => Trigger::Answer,
            Some(Cause::Daemon(_)) => Trigger::Daemon,
            None => match self.caller() {
                Caller::Daemon(_) => Trigger::Daemon,
                Caller::Anonymous | Caller::Principal(_) | Caller::Shard => Trigger::Procedure,
            },
        };
        let name = self.procedure_name().unwrap_or_default();
        (trigger, String::from_utf8_lossy(name).into_owned())
    }

    /// When whoever makes the call may ask again for what it asks of the app,
    /// where that is one of its `pauses` at `now`. What the app does by itself
    /// is not paused, nor what other apps ask of it: the shards make such
    /// calls, of what somebody asked before.
    ///
    /// A procedure is asked for by its name, as over HTTP: with `GET` where it
    /// may not write, or else with `POST`.
    #[must_use]
    pub fn paused(&self, pauses: &Pauses, now: Deadline) -> Option<Deadline> {
        if self.is_by_shard() || self.duty().is_some() {
            return None;
        }
        if let Some((method, target)) = self.head() {
            return pauses.until((method.as_ref(), target), now);
        }
        let method = match self.access {
            Access::Read => Method::Get,
            Access::Write => Method::Post,
        };
        let name = String::from_utf8_lossy(self.procedure_name()?);
        pauses.until((method.as_ref(), &name), now)
    }

    /// The call as it is written down, which tells it from every other: `None`
    /// when it is too large for that.
    #[must_use]
    pub fn told(&self) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        self.encode(&mut out).ok()?;
        Some(out)
    }

    /// What it draws of where one that runs it alone answers it: what was
    /// chosen for it, or a fresh chance, if it may draw any.
    ///
    /// # Errors
    ///
    /// As [`Chance::fresh`].
    pub fn fresh_chance(&self) -> io::Result<Chance> {
        match (self.chance(), self.language()) {
            (Some(chance), _) => Ok(chance),
            (None, Language::Wasm) => Chance::fresh(),
            (None, Language::Lua) => Ok(Chance::Call),
        }
    }

    /// What it draws of where whoever asks what it comes to chose `chance`: of
    /// that, if it only reads, which changes nothing and is answered to them
    /// alone. Of one that writes, they would choose what it writes: it draws of
    /// what the shard of its first key gave it ([`Random`]), and of nothing before.
    #[must_use]
    pub fn chance_of(&self, chosen: Chance) -> Chance {
        match self.access() {
            Access::Read => chosen,
            Access::Write => self.given().unwrap_or(Chance::Missing),
        }
    }

    /// What it draws of wherever it runs, if that is settled: a shard gave it
    /// that, or whoever makes it again with [`Answers`] chose it.
    pub(crate) fn chance(&self) -> Option<Chance> {
        let of_all_runs = || self.answers().and_then(Answers::chance);
        self.given().or_else(of_all_runs)
    }

    /// What it draws of where it runs, and those that settled nothing draw of
    /// `chance`.
    #[must_use]
    pub fn chance_or(&self, chance: Chance) -> Chance {
        self.chance().unwrap_or(chance)
    }

    /// What it draws of, if a shard gave it that.
    pub(crate) fn given(&self) -> Option<Chance> {
        match self.draw()? {
            Random::Given(value) => Some(Chance::Given(value)),
            Random::Wanted => None,
        }
    }

    /// What it comes to, which replied `reply` and was stopped by `stopped`, if
    /// it was. One that knows its random values, and that it runs, could reach
    /// for what it may not where it dislikes them, and come to nothing: that is
    /// a failure of its, as any other, and it ran.
    pub(crate) fn settling(
        &self,
        reply: Interpreted,
        stopped: Option<Abort>,
    ) -> (Interpreted, Option<Abort>) {
        match (self.given(), stopped) {
            (
                Some(_),
                Some(abort @ (Abort::Undeclared(_) | Abort::Ungranted | Abort::Graph(_))),
            ) => (Interpreted::Failed(format!("ERR {abort}").into()), None),
            (_, stopped) => (reply, stopped),
        }
    }

    /// What a shard gave it to draw of, or that it is to.
    #[must_use]
    pub fn draw(&self) -> Option<Random> {
        self.beyond.as_ref().and_then(|beyond| beyond.draw)
    }

    /// The call of an app, which draws as `draw` says: one by digest is as it
    /// was.
    #[must_use]
    pub fn drawing(mut self, draw: Option<Random>) -> Self {
        if matches!(self.target, Target::App(_)) {
            if draw.is_some() || self.beyond.is_some() {
                self.beyond.get_or_insert_default().draw = draw;
            }
            self.trim();
        }
        self
    }

    /// Whether it asks the shard of its first key for what it draws of, rather
    /// than to run.
    #[must_use]
    pub fn awaits_draw(&self) -> bool {
        self.draw() == Some(Random::Wanted)
    }

    /// What a shard pledges it, that has the random value `drawn` at the height
    /// where it asks: a value of its own, made of that and of all the call says.
    /// Nobody who made the call knew it. It is known again until `until` by the
    /// value, if nothing else tells it. `None` when it is too long to encode.
    #[must_use]
    pub fn pledging(&self, drawn: [u8; 32], until: Deadline) -> Option<Pledge> {
        let mut asked = drawn.to_vec();
        self.encode(&mut asked).ok()?;
        let value = blake3::derive_key(GIVEN, &asked);
        let is_told_by_it = self.cause().is_none();
        Some(Pledge::new(value, is_told_by_it.then_some(until)))
    }

    /// Whether it was given a value, and nothing else tells it from others: who
    /// knows that value was told it, or is of the shard that gave it.
    #[must_use]
    pub fn is_known_by_its_draw(&self) -> bool {
        match (self.draw(), self.delivery()) {
            (Some(Random::Given(value)), Some(delivery)) => {
                delivery == Delivery::from((value, delivery.until()))
            }
            _ => false,
        }
    }

    /// The call as the shard that gave `pledge` has it run.
    #[must_use]
    pub fn pledged(self, pledge: &Pledge) -> Self {
        let call = self.drawing(Some(Random::Given(pledge.value())));
        match pledge.until() {
            Some(until) => call.delivering(Delivery::from((pledge.value(), until))),
            None => call,
        }
    }

    /// What the call and the moment `now` that it runs at draw: whoever runs
    /// it again draws the same.
    ///
    /// # Errors
    ///
    /// When it is too large to write down, as none that came to a shard is.
    pub fn draws(&self, now: Deadline) -> Result<[u8; 32]> {
        let mut seed = Vec::new();
        let began = self.answers().and_then(Answers::began).unwrap_or(now);
        began.encode(&mut seed);
        self.encode_unanswered(&mut seed)?;
        Ok(blake3::derive_key(DRAWN, &seed))
    }

    /// Appends `0 | digest`, or `1 | app` for a call of an app by
    /// its name, then `count u32 | key* | count u32 | arg*`, then for a
    /// call of an app `0`, or `1 | prefix` when it is one of an area, `0`,
    /// or `1 | version` when it runs one that is not installed,
    /// `count u32 | shared prefix*`, what brought it as [`Cause`] puts it,
    /// the caller as [`Caller`] puts it, the request that proves them as
    /// [`SignedRequest`] puts it, whom it is of as [`Person::put`] does, and
    /// what it draws of as [`Random::put`] does,
    /// then `0`, or `1 | number` when the request it is made for has one,
    /// then `0`,
    /// or `1 | body` in place of that 0 when it carries its body, then
    /// `0` for a script, `1 | name` for a library's function or `2 | name`
    /// for a Wasm component's procedure, then `0`
    /// when it may write or `1` when it must not: each key, arg, body and
    /// name length prefixed.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        self.encode_unanswered(out)?;
        Answers::put(self.answers(), out)
    }

    /// The same, without what came back of its requests.
    fn encode_unanswered(&self, out: &mut Vec<u8>) -> Result<()> {
        match &self.target {
            Target::Digest(digest) => {
                out.push(BY_DIGEST);
                digest.encode(out);
            }
            Target::App(app) => {
                out.push(BY_APP);
                app.encode(out)?;
            }
        }
        for list in [&self.keys, &self.args] {
            let count = u32::try_from(list.len()).map_err(|_| Error::BatchTooLarge)?;
            out.extend_from_slice(&count.to_le_bytes());
            for bytes in list {
                put_bytes(out, bytes).map_err(Error::too_large)?;
            }
        }
        if matches!(self.target, Target::App(_)) {
            Prefix::put(self.place(), out).map_err(Error::too_large)?;
            match self.edition() {
                None => out.push(INSTALLED),
                Some(edition) => {
                    out.push(BESIDE);
                    edition.encode(out);
                }
            }
            let shared = self.shared();
            let count = u32::try_from(shared.len()).map_err(|_| Error::BatchTooLarge)?;
            out.extend_from_slice(&count.to_le_bytes());
            for prefix in shared {
                put_bytes(out, prefix).map_err(Error::too_large)?;
            }
            Cause::put(self.cause(), out)?;
            self.caller().put(out)?;
            SignedRequest::put(self.proof(), out)?;
            Person::put(self.beyond.as_ref().and_then(|beyond| beyond.person), out);
            Random::put(self.draw(), out);
        }
        put_request(self.beyond.as_ref().and_then(|beyond| beyond.request), out);
        match &self.body {
            None => out.push(WITHOUT_BODY),
            Some(body) => {
                out.push(WITH_BODY);
                put_bytes(out, body).map_err(Error::too_large)?;
            }
        }
        match &self.callee {
            Callee::Script => out.push(SCRIPT),
            Callee::Function(name) => {
                out.push(FUNCTION);
                put_bytes(out, name).map_err(Error::too_large)?;
            }
            Callee::Wasm(name) => {
                out.push(WASM);
                put_bytes(out, name).map_err(Error::too_large)?;
            }
            Callee::Web => out.push(WEB),
            Callee::Own(_) => out.push(OWN),
        }
        out.push(match self.access {
            Access::Write => WRITE,
            Access::Read => READ,
        });
        Ok(())
    }

    /// Reads what [`Call::encode`] wrote.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let target = match reader.read::<u8>()? {
            BY_DIGEST => Target::Digest(Digest::decode(reader)?),
            BY_APP => Target::App(AppName::decode(reader)?),
            other => return Err(DecodeError::Tag(other)),
        };
        let mut lists = [Vec::new(), Vec::new()];
        for list in &mut lists {
            for _ in 0..reader.read::<u32>()? {
                list.push(reader.bytes()?.to_vec());
            }
        }
        let [keys, args] = lists;
        let beyond = if matches!(target, Target::App(_)) {
            let within = Prefix::read(reader)?;
            let edition = match reader.read::<u8>()? {
                INSTALLED => None,
                BESIDE => Some(Edition::decode(reader)?),
                other => return Err(DecodeError::Tag(other)),
            };
            let mut shared = Vec::new();
            for _ in 0..reader.read::<u32>()? {
                shared.push(reader.bytes()?.to_vec());
            }
            Beyond {
                within,
                edition,
                shared,
                cause: Cause::read(reader)?,
                caller: Caller::read(reader)?,
                request: None,
                proof: SignedRequest::read(reader)?.map(Arc::new),
                person: Person::read(reader)?,
                draw: Random::read(reader)?,
                from: None,
                answers: None,
            }
        } else {
            Beyond::default()
        };
        let beyond = Beyond {
            request: read_request(reader)?,
            ..beyond
        };
        let beyond = (beyond != Beyond::default()).then(|| Box::new(beyond));
        let body = match reader.read::<u8>()? {
            WITHOUT_BODY => None,
            WITH_BODY => Some(reader.bytes()?.into()),
            other => return Err(DecodeError::Tag(other)),
        };
        let callee = match reader.read::<u8>()? {
            SCRIPT => Callee::Script,
            FUNCTION => Callee::Function(reader.bytes()?.into()),
            WASM => Callee::Wasm(reader.bytes()?.into()),
            WEB => Callee::Web,
            other => return Err(DecodeError::Tag(other)),
        };
        let access = match reader.read::<u8>()? {
            WRITE => Access::Write,
            READ => Access::Read,
            other => return Err(DecodeError::Tag(other)),
        };
        let by_app = matches!(target, Target::App(_));
        let fitting = match callee {
            Callee::Wasm(_) => true,
            Callee::Web => by_app,
            Callee::Script | Callee::Function(_) => !by_app,
            Callee::Own(_) => false,
        };
        let is_beside = beyond
            .as_ref()
            .is_some_and(|beyond| beyond.edition.is_some());
        if !fitting || (is_beside && access == Access::Write) {
            return Err(DecodeError::Invalid);
        }
        let mut call = Self {
            beyond,
            body,
            callee,
            access,
            ..Self::of(target, keys, args)
        };
        call.reach = call.reached();
        if let Some(answers) = Answers::read(reader)? {
            call = call.hearing(answers);
        }
        Ok(call)
    }
}

/// Appends the number of a request, for [`read_request`].
fn put_request(request: Option<RequestId>, out: &mut Vec<u8>) {
    match request {
        None => out.push(UNNUMBERED),
        Some(request) => {
            out.push(NUMBERED);
            out.extend_from_slice(&request.bytes());
        }
    }
}

/// Reads what [`put_request`] wrote off the front of `reader`.
fn read_request(reader: &mut Reader<'_>) -> Result<Option<RequestId>, DecodeError> {
    match reader.read::<u8>()? {
        UNNUMBERED => Ok(None),
        NUMBERED => Ok(Some(RequestId::from_bytes(reader.read()?))),
        other => Err(DecodeError::Tag(other)),
    }
}

const BY_DIGEST: u8 = 0;
const BY_APP: u8 = 1;
/// The tag of a call of the version of an app that is installed.
const INSTALLED: u8 = 0;
/// The tag of a call of a version of an app kept beside that one.
const BESIDE: u8 = 1;
const WITHOUT_BODY: u8 = 0;
const WITH_BODY: u8 = 1;
const UNNUMBERED: u8 = 0;
const NUMBERED: u8 = 1;
const SCRIPT: u8 = 0;
const FUNCTION: u8 = 1;
const WASM: u8 = 2;
const WEB: u8 = 3;
/// The tag of a call that a shard has an app make, which none reads.
const OWN: u8 = 4;
const WRITE: u8 = 0;
const READ: u8 = 1;

/// What of its body a call runs.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Callee {
    /// The body itself, as `EVAL` runs a script.
    Script,
    /// The function of this name the body, a library, registers, as
    /// `FCALL` runs one.
    Function(Box<[u8]>),
    /// The procedure of this name of the body, a Wasm component.
    Wasm(Box<[u8]>),
    /// The HTTP handler of the body, a Wasm component that exports
    /// `wasi:http/incoming-handler`: the call's one argument is the
    /// request ([`Incoming`]), and it replies with the response
    /// ([`Response`](super::outcall::Response)).
    Web,
    /// What the shard has the body, an app's Wasm component, do.
    Own(Duty),
}

/// What a shard has an app do for the app's own data: no one else calls it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Duty {
    /// Its setup, if it has one: the call's one argument is what that is told
    /// ([`Config`]).
    Setup,
    /// Write some values in the format that the app writes now: the arguments
    /// are their keys within the app's area and the values, by turns.
    Rewriting,
    /// What a change of the format does once: the one argument is the number
    /// of the change.
    Change,
    /// Work out a result that may be kept for other calls: the one argument is
    /// the question that asks for it. It is no shard's to have done, but a
    /// node's, for a call that reads several shards.
    Result,
}

impl Duty {
    /// What the call of it comes to for an app that does nothing for it.
    pub(crate) fn undone(self) -> Interpreted {
        match self {
            Self::Setup | Self::Rewriting | Self::Change => Interpreted::Replied(Vec::new()),
            Self::Result => Interpreted::Failed(b"ERR the app works out no results".to_vec()),
        }
    }
}

/// The language of a call's body: each has its own [`Interpret`](crate::Interpret).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Language {
    /// Lua scripts and libraries, as Redis runs them.
    Lua,
    /// Wasm components, the procedures of applications.
    Wasm,
}

impl Callee {
    /// The language its body is written in.
    #[must_use]
    pub const fn language(&self) -> Language {
        match self {
            Self::Script | Self::Function(_) => Language::Lua,
            Self::Wasm(_) | Self::Web | Self::Own(_) => Language::Wasm,
        }
    }
}

/// Who made a call of an app, as the shard was told: the procedure asks
/// it to decide what the caller may do.
///
/// The node that takes a request in names the caller: a principal whose
/// key, or chain of delegations, signed the request; no one, when nothing
/// was signed; the shard itself, for the calls it makes on its own; or the
/// daemon whose program makes it, which the runner of the program names.
/// A replica of a crash fault tolerant shard believes the node that
/// proposed the call, as it believes the rest of the call; a Byzantine
/// fault tolerant shard names the sender of the signed ingress instead, or
/// the signer of the request the call carries, which its members check.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Caller {
    /// No one proved who they are.
    #[default]
    Anonymous,
    /// The principal whose key, or chain of delegations, signed the
    /// request.
    Principal(Principal),
    /// The shard itself: the call that takes an outcall's answer, a
    /// message's reply, a timer, or delivers a message.
    Shard,
    /// The program of the daemon of the app's space that goes by this name.
    Daemon(DaemonName),
}

/// The tag of [`Caller::Anonymous`].
const ANONYMOUS: u8 = 0;
/// The tag of [`Caller::Principal`].
const PRINCIPAL: u8 = 1;
/// The tag of [`Caller::Shard`].
const SHARD: u8 = 2;
/// The tag of [`Caller::Daemon`].
const DAEMON: u8 = 3;

impl Caller {
    /// Appends `0` for no one, `1 | principal` for a principal, length
    /// prefixed, `2` for the shard, or `3 | name` for a daemon.
    fn put(&self, out: &mut Vec<u8>) -> Result<()> {
        match self {
            Self::Anonymous => out.push(ANONYMOUS),
            Self::Principal(principal) => {
                out.push(PRINCIPAL);
                put_bytes(out, principal.as_bytes()).map_err(Error::too_large)?;
            }
            Self::Shard => out.push(SHARD),
            Self::Daemon(daemon) => {
                out.push(DAEMON);
                daemon.encode(out)?;
            }
        }
        Ok(())
    }

    /// Reads what [`Caller::put`] wrote off the front of `reader`.
    fn read(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            ANONYMOUS => Ok(Self::Anonymous),
            PRINCIPAL => Principal::from_bytes(reader.bytes()?)
                .map(Self::Principal)
                .ok_or(DecodeError::Invalid),
            SHARD => Ok(Self::Shard),
            DAEMON => DaemonName::decode(reader).map(Self::Daemon),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// The header that names a `WebSocket` to the handler, the same in each
/// request about it.
///
/// A node names the connections it keeps, and a handler learns of what
/// happens on one by a request with that name. When the client signs what it
/// says ([`SignedRequest`]), the name begins with the principal that does,
/// so no one else, not even a node, tells the handler of anything it said.
pub const CONNECTION_ID: &str = "connection-id";

/// The header that counts what a caller who signs says on a connection, from
/// `0` for its opening: the same words said twice are two messages.
pub const CONNECTION_MESSAGE: &str = "connection-message";

/// The body of the event that a connection ended without a close, which no
/// client is there to sign.
const DISCONNECTED: &[u8] = b"DISCONNECT\r\n";

/// What parts the owner of a connection from the rest of its name: no
/// principal's text holds one.
const OWNED: char = '.';

/// The name of the connection of `owner` that it tells from its others by
/// `nonce`: `<principal>.<nonce in hex>`.
#[must_use]
pub fn connection_of(owner: Principal, nonce: u128) -> String {
    format!("{owner}{OWNED}{nonce:032x}")
}

/// Whose the connection called `name` is, if the name says.
fn owner(name: &[u8]) -> Option<Principal> {
    let (owner, _) = std::str::from_utf8(name).ok()?.split_once(OWNED)?;
    owner.parse().ok()
}

/// Whether `caller` may tell an app's handler of the connection that
/// `headers` name, if they name one, that `body` happened on it.
fn tells(caller: &Caller, headers: &[Header], body: &[u8]) -> bool {
    body == DISCONNECTED
        || headers
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case(CONNECTION_ID))
            .filter_map(|(_, name)| owner(name))
            .all(|owner| *caller == Caller::Principal(owner))
}

/// The path in `target`, without its query.
fn path_of(target: &str) -> &str {
    target.split('?').next().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::{CONNECTION_ID, CONNECTION_MESSAGE, connection_of};
    use crate::{Call, Caller, Incoming, Method, Prefix};
    use oleaph_codec::Reader;
    use oleaph_crypto::Principal;
    use oleaph_turns::Sender;

    fn principal(name: &[u8]) -> Principal {
        Principal::from_bytes(name).unwrap()
    }

    /// Whether `caller` may tell a handler of `body` with `headers`.
    fn told(caller: Caller, headers: &[(&str, &str)], body: &[u8]) -> bool {
        let headers = headers
            .iter()
            .map(|(name, value)| ((*name).into(), value.as_bytes().to_vec()))
            .collect();
        let incoming = Incoming::new(Method::Post, "/room", headers, body.to_vec());
        Call::web("chat".parse::<crate::AppName>().unwrap(), &incoming)
            .unwrap()
            .by(caller)
            .is_its_to_tell()
    }

    #[test]
    fn a_connection_is_named_for_its_owner() {
        let ann = principal(b"ann");
        let name = connection_of(ann, 7);
        assert_eq!(name, format!("{ann}.{:032x}", 7));
        assert_ne!(name, connection_of(ann, 8));
    }

    #[test]
    fn only_its_owner_speaks_on_a_connection_and_anyone_says_it_ended() {
        let (ann, bob) = (principal(b"ann"), principal(b"bob"));
        let name = connection_of(ann, 7);
        let others = connection_of(bob, 7);
        let said = b"TEXT 2\r\nhi\r\n";
        for header in [CONNECTION_ID, "Connection-Id"] {
            let named: &[(&str, &str)] = &[(header, &name)];
            assert!(told(Caller::Principal(ann), named, said));
            assert!(!told(Caller::Principal(bob), named, said));
            assert!(!told(Caller::Anonymous, named, said));
            assert!(told(Caller::Anonymous, named, b"DISCONNECT\r\n"));
            assert!(!told(
                Caller::Anonymous,
                named,
                b"DISCONNECT\r\nTEXT 2\r\nhi\r\n"
            ));
        }
        let twice = [(CONNECTION_ID, &*name), (CONNECTION_ID, &*others)];
        assert!(!told(Caller::Principal(ann), &twice, said), "bob's too");
    }

    #[test]
    fn a_connection_no_one_owns_is_anyone_s_to_tell_of() {
        for name in ["5d41402abc4b2a76b9719d911017c592", "a.b", ".", "\u{e9}"] {
            assert!(told(
                Caller::Anonymous,
                &[(CONNECTION_ID, name)],
                b"OPEN\r\n"
            ));
        }
        let ann = connection_of(principal(b"ann"), 7);
        let other: &[(&str, &str)] = &[(CONNECTION_MESSAGE, &ann)];
        assert!(told(Caller::Anonymous, other, b""), "another header");
        let call = Call::app("shop".parse().unwrap(), b"buy".to_vec(), vec![], vec![]);
        assert!(call.is_its_to_tell(), "no handler's");
    }

    #[test]
    fn a_result_is_worked_out_where_the_call_for_it_is_but_for_no_one() {
        let app: crate::AppName = "shop".parse().unwrap();
        let asks = |caller, name: &str| {
            Call::app(app.clone(), name.into(), vec![b"a".to_vec()], vec![])
                .with_shared(vec![b"all/".to_vec()])
                .within(Prefix::new("area/"))
                .sent_from(Some(Sender::at("there")))
                .by(caller)
        };
        let ann = asks(Caller::Principal(principal(b"ann")), "buy");
        let works = ann.working_out(b"top".to_vec()).unwrap();
        assert_eq!(works.place(), ann.place());
        assert_eq!(works.shared(), [b"area/all/"]);
        assert_eq!(works.sender(), ann.sender());
        assert!(ann.spans().eq(works.spans()), "{works:?}");
        assert_eq!(works.args(), [b"top"]);
        assert_eq!(works.caller(), Caller::Anonymous);
        let other = asks(Caller::Anonymous, "sell").working_out(b"top".to_vec());
        assert_eq!(Some(works), other, "whoever asks");
    }

    #[test]
    fn a_call_is_told_as_it_is_written() {
        let call = Call::app("shop".parse().unwrap(), b"buy".to_vec(), vec![], vec![]);
        let told = call.told().unwrap();
        let mut reader = Reader::new(&told);
        assert_eq!(Call::decode(&mut reader), Ok(call));
        assert_eq!(reader.finish(), Ok(()));
    }
}
