//! Calls of scripts written in another language, run as the shard applies
//! them, on every replica alike, in the order of the log.
//!
//! The log holds the script's digest, never its body: the body lies in a
//! key of the slot of the script's first key ([`group::reserved`]), which
//! a call writes the first time it carries the body. A call that names a
//! body its slot does not hold aborts ([`Abort::Unscripted`]), and its
//! gateway sends it again with the body.
//!
//! A script runs on a [`Session`] of the keys it names, and touches no
//! other key ([`Abort::Undeclared`]): the keys of each name it declares,
//! as [`group`] lays them out. What runs it is the node's [`Interpret`]
//! of the call's [`Language`].
//!
//! [`Abort::Unscripted`]: crate::Abort::Unscripted
//! [`Abort::Undeclared`]: crate::Abort::Undeclared

use std::borrow::Cow;
use std::ops::Bound;
use std::sync::Arc;
use std::time::Instant;

use oleaph_codec::{DecodeError, Reader, put_bytes};

use oleaph_data::Format;

use super::body::{Access, Digest};
use super::install::{AppName, Caller, Config, Edition, Editions, Release, Shown};
use super::outcall::cause::{Cause, Once};
use super::outcall::connection::tells;
use super::outcall::inbound::Incoming;
use super::outcall::journal;
use super::outcall::keeping::given_by;
use super::outcall::message::{Delivery, Took};
use super::outcall::signed::SignedRequest;
use super::outcall::{Method, Outcalled, Response, Sent};
use super::script::asked::Asked;
use super::script::graphing::{Graphing, Graphless};
use super::script::{Entries, Holding, Session, Unread};
use super::txn::{KeyRange, KvOp, ReadSet, WriteBatch};
use crate::across::Deadline;
use crate::error::{Error, Result};
use crate::group::{self, Slot};
use crate::lifetime::Lifetime;
use crate::outcome::{Abort, Interpreted};
use crate::span::{End, Reach, Span, Spans, Window};

mod body;
mod language;

pub use body::{Awaited, Body, Kept};
use language::interpreter;
pub use language::{
    Calling, Face, Interpret, Language, Readiness, Unadmitted, Uncatalogued, Unregistered, admit,
    catalog, face, formats, interpret_with, prepare, readiness, register,
};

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
    /// What a call of an app declares besides its keys in the app's
    /// area, if anything: boxed, as few calls do.
    beyond: Option<Box<Beyond>>,
    args: Vec<Vec<u8>>,
    body: Option<Box<[u8]>>,
    callee: Callee,
    access: Access,
    /// The first key it may touch and where they end: what
    /// [`Call::reach`] tells, kept as it borrows.
    reach: Option<(Vec<u8>, End)>,
}

/// What a call of an app declares besides its keys in the app's area.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Beyond {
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
    /// The request that proves who made it, for a shard that does not take
    /// the word of the node that made the call of it. Shared, as copies of
    /// a call are many and the keys and signatures in it are long.
    proof: Option<Arc<SignedRequest>>,
}

/// Whether `key` starts with one of `prefixes`.
fn begins(prefixes: &[Vec<u8>], key: &[u8]) -> bool {
    prefixes.iter().any(|prefix| key.starts_with(prefix))
}

/// Where a call's body lies among its slot's own keys.
const BODY: &[u8] = b"script:";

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
    /// installed: a call of an app runs the version installed, or the one it
    /// names of those kept beside that, and carries no body.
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
                .and_then(|editions| editions.release(self.edition()))
                .ok_or(Abort::Uninstalled),
        }
    }

    /// The call that hands `outcalled` to the handler `sent` names, once:
    /// the shard's own.
    #[must_use]
    pub fn answering(outcalled: &Outcalled, sent: Sent) -> Self {
        let (app, handler, prefixes, args) = outcalled.handing(sent);
        Self::app(app, handler, prefixes, args)
            .brought(Cause::Answer(outcalled.id()))
            .by(Caller::Shard)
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
            .map_or(Caller::Anonymous, |beyond| beyond.caller)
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
            tells(self.caller(), &headers, &body)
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
        let (delivery, (app, procedure, prefixes, args)) = sent.delivering()?;
        Some(
            Self::app(app, procedure, prefixes, args)
                .delivering(delivery)
                .by(Caller::Shard),
        )
    }

    /// The message it delivers, if it delivers one.
    #[must_use]
    pub fn delivery(&self) -> Option<Delivery> {
        match self.cause()? {
            Cause::Message(delivery) => Some(delivery),
            Cause::Answer(_) => None,
        }
    }

    /// What brought it, if it runs once however often it is made.
    #[must_use]
    pub fn cause(&self) -> Option<Cause> {
        self.beyond.as_ref().and_then(|beyond| beyond.cause)
    }

    /// Whether a shard makes it, of a message or an answer it holds: no
    /// caller signed a request that tells another shard so.
    #[must_use]
    pub fn is_by_shard(&self) -> bool {
        self.cause().is_some() && self.proof().is_none()
    }

    /// That it ran and replied `reply`, if it is to run once.
    pub(crate) fn once(&self, reply: &Interpreted) -> Option<Once> {
        Some(match self.cause()? {
            Cause::Message(delivery) => {
                Once::Message(Took::new(delivery, self.home(), reply.clone()))
            }
            Cause::Answer(id) => Once::Answer(id),
        })
    }

    /// The prefixes of the keys outside its app's area it declares.
    #[must_use]
    pub fn shared(&self) -> &[Vec<u8>] {
        self.beyond
            .as_ref()
            .map_or(&[], |beyond| beyond.shared.as_slice())
    }

    /// The call of the handler `sent` names, given nothing: where the
    /// keys it touches lie. The shard makes it.
    pub(crate) fn handling(sent: &Sent) -> Self {
        let (app, handler, prefixes, args) = sent.handing();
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

    /// Whether it may write.
    #[must_use]
    pub const fn access(&self) -> Access {
        self.access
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
        let app = self.app_name().filter(|_| by_shard);
        let its = app.map(|app| self.rewrites().next().unwrap_or_else(|| app.area()));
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
        self.app_name().map(AppName::area)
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
            Some(app) => app
                .within(key)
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
    /// app, and is held back by those that it [did](Ran::add_reads) read.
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

    /// Runs the call at `now` on the keys `holding` holds, with the
    /// process's interpreter: what it replied, what it writes, its body
    /// when it carries it, and why it comes to nothing, if it touched a key
    /// of no name it declares; or why it could not run. A script that
    /// failed writes only its body.
    ///
    /// A script's body lies among the keys, in [`Call::body_key`]; a Wasm
    /// component's lies beside them, and `kept` holds the body of its
    /// digest the shard keeps there, if it keeps one: what it ran to then
    /// keeps a body the call carries, and writes none. It runs within the
    /// fuel `kept` holds. It reaches no graph: see [`Call::run_beside`].
    ///
    /// # Errors
    ///
    /// When `holding` fails.
    pub fn run<H>(
        &self,
        now: Deadline,
        holding: &mut H,
        kept: &Kept,
    ) -> Result<Result<Ran, Abort>, H::Error>
    where
        H: Holding + Send,
        H::Error: Send,
    {
        self.run_beside(now, (holding, &mut Graphless), kept)
    }

    /// What the app's HTTP handler, `running` in `language`, answers the
    /// request it is called with `now`, or why it does not. The journal that
    /// `kept` has of the app notes it, as the version `digest`'s.
    fn visited(
        &self,
        (language, running): (&'static dyn Interpret, Body<'_>),
        (now, digest): (Deadline, Digest),
        kept: &Kept,
        session: &mut Calling<'_, '_>,
    ) -> Result<Response, Vec<u8>> {
        let sent = self.args.first();
        let incoming = sent.and_then(|bytes| Incoming::try_from(bytes.as_slice()).ok());
        let incoming = incoming.ok_or_else(|| b"ERR the call holds no HTTP request".to_vec())?;
        let target = incoming.target().to_owned();
        let began = Instant::now();
        let mut visited = language.visit(running, self, incoming, session);
        let asked = journal::Asked::new(&target, digest, now);
        kept.note(asked, began.elapsed(), (&mut visited, session.printed()));
        visited
    }

    /// Runs the call as [`Call::run`] does, with `graph` beside its keys, as
    /// far as `kept` says it may reach it. What it changes there is for the
    /// caller to keep, or not: a call that failed or stopped changes nothing.
    ///
    /// # Errors
    ///
    /// When `holding` fails.
    pub fn run_beside<H>(
        &self,
        now: Deadline,
        (holding, graph): (&mut H, &mut (dyn Graphing + Send)),
        kept: &Kept,
    ) -> Result<Result<Ran, Abort>, H::Error>
    where
        H: Holding + Send,
        H::Error: Send,
    {
        let Some(language) = interpreter(self.callee.language()) else {
            return Ok(Err(Abort::Uninterpreted));
        };
        let Some(digest) = self.digest().or_else(|| kept.digest()) else {
            return Ok(Err(Abort::Uninstalled));
        };
        let beside = self.is_beside();
        if beside
            && self
                .body()
                .is_some_and(|body| !digest.names_component(body))
        {
            return Ok(Err(Abort::Misdigested));
        }
        let script = match (self.body(), beside) {
            // Lent and not copied: an app's body is megabytes.
            (Some(carried), _) => Cow::Borrowed(carried),
            (None, true) => match kept.script() {
                Ok(kept) => Cow::Borrowed(kept),
                Err(abort) => return Ok(Err(abort)),
            },
            (None, false) => match holding.held(&self.body_key())? {
                Some((held, _lasting)) => Cow::Owned(held),
                None => return Ok(Err(Abort::Unscripted)),
            },
        };
        let here = self.duty().and_then(|_| graph.keys().cloned());
        let mut declared = Declared::new(self, here.clone(), holding);
        let keys: &mut (dyn Holding<Error = Unread> + Send) = &mut declared;
        let mut session = kept.open(Session::new(now, keys), graph, self.access);
        let running = kept.body_of(digest, &script);
        let (interpreted, effect) = match self.callee {
            Callee::Web => {
                let visited = self.visited((language, running), (now, digest), kept, &mut session);
                replied(visited.map(|response| given_by(response, digest)))
            }
            Callee::Script | Callee::Function(_) | Callee::Wasm(_) => {
                let interpreted = language.interpret(running, self, &mut session);
                (interpreted, Effect::Applied)
            }
            Callee::Own(duty) => {
                let done = language.own(duty, running, self, &mut session);
                let none = || Interpreted::Replied(Vec::new());
                (done.unwrap_or_else(none), Effect::Applied)
            }
        };
        let burned = session.burned();
        let (batch, mut asked, mut by_graph, stopped) = session.into_parts();
        let (failed, strayed, mut read) = declared.into_parts();
        if let Some(error) = failed {
            return Err(error);
        }
        let mut written = batch.ops().iter().map(KvOp::key);
        let undeclared = written
            .find(|key| !is_here(here.as_ref(), key) || !self.declares(key))
            .map(<[u8]>::to_vec);
        // One it does declare is on another shard.
        let astray = |key: Vec<u8>| {
            if self.declares(&key) {
                Abort::Ungraphed
            } else {
                Abort::Undeclared(key)
            }
        };
        let mut writes = match (&interpreted, effect) {
            (Interpreted::Replied(_), Effect::Applied) => by_graph.written_with(batch),
            (Interpreted::Failed(_), _) | (_, Effect::Dropped) => {
                asked = Asked::default();
                WriteBatch::new()
            }
        };
        read.add(&by_graph.into_read());
        let mut keeps = None;
        match (self.body(), beside) {
            (Some(body), true) => keeps = Some(body.into()),
            (Some(body), false) => writes = writes.put(self.body_key(), body.to_vec()),
            (None, _) => {}
        }
        Ok(Ok(Ran {
            reply: interpreted,
            writes,
            keeps,
            stopped: strayed.or(undeclared).map(astray).or(stopped),
            asked,
            burned,
            read,
        }))
    }

    /// What the call and the moment `now` that it runs at draw: whoever runs
    /// it again draws the same.
    ///
    /// # Errors
    ///
    /// When it is too large to write down, as none that came to a shard is.
    pub fn draws(&self, now: Deadline) -> Result<Digest> {
        let mut seed = Vec::new();
        now.encode(&mut seed);
        self.encode(&mut seed)?;
        Ok(Digest::of(&seed))
    }

    /// Appends `0 | digest`, or `1 | app` for a call of an app by
    /// its name, then `count u32 | key* | count u32 | arg*`, then for a
    /// call of an app `0`, or `1 | version` when it runs one that is not
    /// installed, `count u32 | shared prefix*`, what brought it as
    /// [`Cause`] puts it, the caller as [`Caller`] puts it and the
    /// request that proves them as [`SignedRequest`] puts it, then `0`,
    /// or `1 | body` in place of that 0 when it carries its body, then
    /// `0` for a script, `1 | name` for a library's function or `2 | name`
    /// for a Wasm component's procedure, then `0`
    /// when it may write or `1` when it must not: each key, arg, body and
    /// name length prefixed.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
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
            Cause::put(self.cause(), out);
            self.caller().put(out)?;
            SignedRequest::put(self.proof(), out)?;
        }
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
            let edition = match reader.read::<u8>()? {
                INSTALLED => None,
                BESIDE => Some(Edition::decode(reader)?),
                other => return Err(DecodeError::Tag(other)),
            };
            let mut shared = Vec::new();
            for _ in 0..reader.read::<u32>()? {
                shared.push(reader.bytes()?.to_vec());
            }
            let beyond = Beyond {
                edition,
                shared,
                cause: Cause::read(reader)?,
                caller: Caller::read(reader)?,
                proof: SignedRequest::read(reader)?.map(Arc::new),
            };
            (beyond != Beyond::default()).then(|| Box::new(beyond))
        } else {
            None
        };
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
        Ok(call)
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
}

impl Ran {
    /// The fuel the interpreter burned running it.
    #[must_use]
    pub const fn burned(&self) -> u64 {
        self.burned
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

const BY_DIGEST: u8 = 0;
const BY_APP: u8 = 1;
/// The tag of a call of the version of an app that is installed.
const INSTALLED: u8 = 0;
/// The tag of a call of a version of an app kept beside that one.
const BESIDE: u8 = 1;
const WITHOUT_BODY: u8 = 0;
const WITH_BODY: u8 = 1;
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

/// What a call of an HTTP handler replies, as the handler `visited`:
/// the response it gave, as `Response::try_from` reads it, or why it
/// gave none; and what becomes of what it did.
fn replied(visited: Result<Response, Vec<u8>>) -> (Interpreted, Effect) {
    let (status, headers, body) = match visited {
        Ok(response) => response.into_parts(),
        Err(reason) => return (Interpreted::Failed(reason), Effect::Dropped),
    };
    let reply = Vec::try_from(&Response::new(status, headers, body)).map_or_else(
        |_| Interpreted::Failed(b"ERR the handler's response is too large".to_vec()),
        Interpreted::Replied,
    );
    (reply, Effect::of(status))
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
    /// What such a call read.
    read: Option<ReadSet>,
    holding: &'held mut H,
    failed: Option<H::Error>,
    /// The first key it read that it does not declare, or where the
    /// first such range began.
    strayed: Option<Vec<u8>>,
}

impl<'call, 'held, H: Holding> Declared<'call, 'held, H> {
    fn new(call: &'call Call, here: Option<Spans>, holding: &'held mut H) -> Self {
        Self {
            call,
            here,
            read: call.duty().map(|_| ReadSet::default()),
            holding,
            failed: None,
            strayed: None,
        }
    }

    /// The error a read failed with, if one did, the first key a read
    /// strayed to, if one did, and what a call that a shard has an app make
    /// read.
    fn into_parts(self) -> (Option<H::Error>, Option<Vec<u8>>, ReadSet) {
        (self.failed, self.strayed, self.read.unwrap_or_default())
    }

    /// Whether the call may touch the keys from `start` to `end`, which it is
    /// about to read.
    fn may_between(&mut self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> bool {
        if let Some(read) = &mut self.read {
            read.add_range(KeyRange::new(start, end));
        }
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
        if let Some(read) = &mut self.read {
            read.add_key(key);
        }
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
}

/// Whether `key` is among the keys that are `here`, if only some are.
fn is_here(here: Option<&Spans>, key: &[u8]) -> bool {
    here.is_none_or(|here| here.contains(key))
}

#[cfg(test)]
mod tests;
