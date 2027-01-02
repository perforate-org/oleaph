//! Wasm procedures: components of the `oleaph:db` world (`wit/db.wit`),
//! run as a shard applies a call, alike on every replica.
//!
//! A call names a procedure of a component
//! ([`oleaph_storage::Callee::Wasm`]) and the prefixes of
//! the keys it touches. Each call runs in a new instance, so a
//! procedure keeps nothing between calls but what it writes, and every
//! replica comes to the same:
//!
//! - fuel meters every instruction, and a call that runs out fails;
//! - floating point NaNs are canonical, and relaxed SIMD is deterministic;
//! - the clock is the shard's ([`Session::now`](oleaph_storage::Session::now)),
//!   and nothing else of the world is imported: an app that has an HTTP
//!   handler imports WASI, which its procedures then see as its handler
//!   does, the clocks standing still and randomness seeded from the call.
//!
//! The host answers a procedure's reads and writes on the call's session
//! as it runs, without unsafe code: the procedure runs on a fiber, which
//! stops at each host call; the caller serves the call on the session and
//! resumes it.

mod admit;
mod cards;
mod components;
mod host;
mod limits;
mod mailbox;
mod own;
mod slots;
mod web;

pub use admit::weigh;
pub use components::built;
pub use limits::Limits;

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use oleaph_data::Formats;
use oleaph_rates::Rules;
use oleaph_storage::{
    Abort, Body, Call, Caller, Calling, Card, Deadline, Digest, Duty, Face, Incoming, Interpret,
    Interpreted, Library, Readiness, Response, Sizes, UNSENT, Unadmitted, Wanted,
};
use wasmtime::{Engine, Store, Trap};

use crate::components::depth::is_too_deep;
use crate::components::{Components, Procedural};
use crate::host::dice::{Seeds, Undrawn};
use crate::host::results::{App as _, Question};
use crate::host::{Host, ProceduresPre};
use crate::mailbox::{Errand, Mailbox};
use crate::slots::Slots;
use crate::web::{Fetching, Visitor};

/// The interpreter of Wasm procedures: give it to the process with
/// [`oleaph_storage::interpret_with`] for [`oleaph_storage::Language::Wasm`].
pub struct Wasm {
    engine: Engine,
    components: Arc<Components>,
    slots: Slots,
    limits: Limits,
}

impl std::fmt::Debug for Wasm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Wasm")
            .field("limits", &self.limits)
            .finish_non_exhaustive()
    }
}

/// Why a Wasm interpreter could not be made.
#[derive(Debug, thiserror::Error)]
#[error("the Wasm engine could not be set up: {0}")]
pub struct Unmade(#[source] wasmtime::Error);

impl Wasm {
    /// An interpreter that runs each call within `limits`.
    ///
    /// # Errors
    ///
    /// When the engine refuses the configuration `limits` ask for, as on
    /// a machine that cannot reserve the memory of its instances, or the
    /// process may start no more threads.
    pub fn new(limits: Limits) -> Result<Self, Unmade> {
        let engine = Engine::new(&limits.config()).map_err(Unmade)?;
        Ok(Self {
            components: Arc::new(Components::new(&engine).map_err(Unmade)?),
            slots: Slots::new(limits),
            engine,
            limits,
        })
    }

    /// Keeps the components it compiles in `dir` from now on, and reads
    /// them back from there, so a process that starts again compiles
    /// each one once: unless it keeps them somewhere already.
    pub fn keep_compiled_in(&self, dir: impl Into<std::path::PathBuf>) {
        self.components.keep_in(dir.into());
    }

    /// The cards `body` gives of its procedures, read within its fuel.
    fn cards(&self, body: Body<'_>) -> Result<Vec<Card>, Refused> {
        let linked = self
            .components
            .get(body.digest(), body.bytes())
            .map_err(|_| Refused::NotAComponent)?;
        // A handler alone has no procedures to say.
        let Some(procedures) = linked.procedures() else {
            return Ok(Vec::new());
        };
        let _slot = self.slots.take(&body);
        // Its cards depend on no moment and no key: a body that asks the
        // host for one while it says them stalls.
        let host = Host::new(
            Mailbox::default(),
            (Deadline::ZERO, Caller::Anonymous),
            &body,
        );
        let fuel = body.fuel().get();
        let (said, _burned) = match procedures {
            Procedural::Plain(procedures) => {
                metered(self.store(host), fuel, |store| say(store, procedures))
            }
            Procedural::Visited(procedures) => {
                let visitor = Visitor::new(host, &Seeds::UNUSED, None);
                metered(self.store_visited(visitor), fuel, |store| {
                    say(store, procedures)
                })
            }
        }?;
        said.map(|cards| cards.into_iter().map(cards::card).collect())
    }

    /// Runs the procedure `name` of `body`, as `call` asks, on `session`.
    fn run(&self, body: Body<'_>, name: &str, call: &Call, session: &mut Calling<'_, '_>) -> Ran {
        let Ok(linked) = self.components.get(body.digest(), body.bytes()) else {
            return Ran::Refused(Refused::NotAComponent);
        };
        let Some(procedures) = linked.procedures() else {
            return Ran::Refused(Refused::NoProcedures);
        };
        let _slot = self.slots.take(&body);
        let mailbox = Mailbox::default();
        let host =
            Host::new(mailbox.clone(), (session.now(), call.caller()), &body).of(linked.app());
        let fuel = body.fuel().get();
        let printed = host.printed().clone();
        let seeds = Seeds::of(call, session.now(), body.chance());
        let errands = (&mailbox, &mut *session);
        let metered = match procedures {
            Procedural::Plain(procedures) => metered(self.store(host), fuel, |store| {
                drive((store, None), (procedures, name, call), errands, fuel)
            }),
            Procedural::Visited(procedures) => {
                let visitor = Visitor::new(host, &seeds, call.answers());
                let fetching = Some(visitor.fetching());
                metered(self.store_visited(visitor), fuel, |store| {
                    drive((store, fetching), (procedures, name, call), errands, fuel)
                })
            }
        };
        match metered {
            Ok((ran, burned)) => {
                // What ran burned and printed, whatever it came to.
                session.ran(burned, printed.take());
                let ran = within(session.burned(), fuel).map_or_else(|out| out, |()| ran);
                ran.awaiting(session)
            }
            Err(refused) => Ran::Refused(refused),
        }
    }

    /// Works out the result of `body` that `call` asks for, on `session`: it, if
    /// others may have it too, and what went wrong if not.
    fn work_out(&self, body: Body<'_>, call: &Call, session: &mut Calling<'_, '_>) -> Ran {
        let Ok(linked) = self.components.get(body.digest(), body.bytes()) else {
            return Ran::Refused(Refused::NotAComponent);
        };
        let _slot = self.slots.take(&body);
        let mailbox = Mailbox::default();
        let host =
            Host::new(mailbox.clone(), (session.now(), call.caller()), &body).of(linked.app());
        let printed = host.printed().clone();
        let fuel = body.fuel().get();
        let question = call.args().first().and_then(|asked| Question::read(asked));
        let working =
            question.and_then(|asked| linked.work(&self.engine, host.apart(), asked, fuel));
        let Some(working) = working else {
            return Ran::Refused(Refused::NoProcedures);
        };
        let worked = unhurried(|| served((working, None), (&mailbox, &mut *session, call), fuel));
        let (answered, work) = match worked {
            Ok(Ok(Ok(worked))) => worked,
            Ok(Ok(Err(error))) => return stopped(error, session),
            Ok(Err(stopped)) => return stopped,
            Err(refused) => return Ran::Refused(refused),
        };
        session.ran(work.burned(), printed.take());
        if let Err(out) = within(session.burned(), fuel) {
            return out;
        }
        match (work.kept(&answered), answered) {
            (Some((result, _)), _) => Ran::Replied(result.to_vec()),
            (None, Err(why)) => Ran::Failed(why),
            (None, Ok(_)) => Ran::Refused(Refused::Fleeting),
        }
    }

    /// Runs the HTTP handler of `body` with `incoming`, the request `call`
    /// carries, on `session`: the response it gives, or what the call
    /// came to instead.
    fn serve(
        &self,
        body: Body<'_>,
        call: &Call,
        incoming: Incoming,
        session: &mut Calling<'_, '_>,
    ) -> Result<Response, Ran> {
        let Ok(linked) = self.components.get(body.digest(), body.bytes()) else {
            return Err(Ran::Refused(Refused::NotAComponent));
        };
        let Some(handler) = linked.web() else {
            return Err(Ran::Refused(Refused::NoHandler));
        };
        let Some(request) = web::request(incoming) else {
            return Err(Ran::Refused(Refused::Unasked));
        };
        let _slot = self.slots.take(&body);
        let mailbox = Mailbox::default();
        let host =
            Host::new(mailbox.clone(), (session.now(), call.caller()), &body).of(linked.app());
        let printed = host.printed().clone();
        let seeds = Seeds::of(call, session.now(), body.chance());
        let visitor = Visitor::new(host, &seeds, call.answers());
        let errands = (&mailbox, call, &mut *session);
        let fuel = body.fuel().get();
        let (served, burned) = metered(self.store_visited(visitor), fuel, |store| {
            web::serve(store, handler, (request, body.bodies()), errands, fuel)
        })
        .map_err(Ran::Refused)?;
        // What ran burned and printed, whatever it came to.
        session.ran(burned, printed.take());
        let served = within(session.burned(), fuel).and(served);
        served.map_err(|ran| ran.awaiting(session))
    }

    /// A store of procedures that import the host alone.
    fn store(&self, host: Host) -> Store<Host> {
        let mut store = Store::new(&self.engine, host);
        store.limiter(Host::limits);
        store
    }

    /// A store of a component that imports WASI too.
    fn store_visited(&self, visitor: Visitor) -> Store<Visitor> {
        let mut store = Store::new(&self.engine, visitor);
        store.limiter(Visitor::limits);
        store
    }
}

/// Does `work`, which polls what runs until it waits on nothing, outside the
/// budget by which Tokio has a task rest. A channel between the host and what
/// runs would otherwise say that it has nothing yet, once the task that
/// applies the calls has received much, and the call would fail for what ran
/// before it: not on every replica.
fn unhurried<R>(work: impl FnOnce() -> R) -> Result<R, Refused> {
    let working = tokio::task::unconstrained(async { work() });
    match pin!(working).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(done) => Ok(done),
        Poll::Pending => Err(Refused::Stalled),
    }
}

/// Does `work` in `store` with `fuel`: what it came to, and the fuel it
/// burned, whatever it came to (fuel only goes down).
fn metered<T, R>(
    mut store: Store<T>,
    fuel: u64,
    work: impl FnOnce(&mut Store<T>) -> R,
) -> Result<(R, u64), Refused> {
    store.set_fuel(fuel).map_err(|_| Refused::Unmetered)?;
    let done = unhurried(|| work(&mut store))?;
    let left = store.get_fuel().unwrap_or(0);
    Ok((done, fuel.saturating_sub(left)))
}

/// Whether a call that burned `burned` is within its `fuel`: it ran out of
/// it if not, as one whose instructions alone burn it all does.
fn within(burned: u64, fuel: u64) -> Result<(), Ran> {
    if burned > fuel {
        return Err(Ran::Trapped(Trap::OutOfFuel.into()));
    }
    Ok(())
}

/// Does `errand` on `session`, as `call` asks. A call whose errands alone
/// moved more than its `fuel` goes no further: the engine does not see what
/// they cost.
fn done(
    errand: Errand,
    (session, call): (&mut Calling<'_, '_>, &Call),
    fuel: u64,
) -> Result<(), Ran> {
    errand(session, call).map_err(|_| Ran::Refused(Refused::Unread))?;
    within(session.toll(), fuel)
}

/// The cards `procedures` say in `store`.
fn say<T: Send + 'static>(
    store: &mut Store<T>,
    procedures: &ProceduresPre<T>,
) -> Result<Vec<host::Card>, Refused> {
    let saying = async {
        let instance = procedures.instantiate_async(&mut *store).await?;
        instance.call_catalog(&mut *store).await
    };
    match pin!(saying).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(Ok(cards)) => Ok(cards),
        Poll::Ready(Err(_)) => Err(Refused::Unsaid),
        Poll::Pending => Err(Refused::Stalled),
    }
}

/// What a call came to on `session` that stopped with `error`. One that drew a
/// random value where its shard has none yet comes to nothing.
fn stopped(error: wasmtime::Error, session: &mut Calling<'_, '_>) -> Ran {
    if error.is::<Undrawn>() {
        let _unread = session.stop(Abort::Undrawn);
        return Ran::Refused(Refused::Undrawn);
    }
    Ran::Trapped(error)
}

/// Runs the procedure `name` of `procedures`, as `call` asks, in
/// `store`, doing each errand the host leaves in `mailbox` on `session`
/// while they are within `fuel`, where `fetching` has the HTTP requests that it
/// sends, if it may send any.
fn drive<T: Send + 'static>(
    (store, fetching): (&mut Store<T>, Option<Fetching>),
    (procedures, name, call): (&ProceduresPre<T>, &str, &Call),
    (mailbox, session): (&Mailbox, &mut Calling<'_, '_>),
    fuel: u64,
) -> Ran {
    let running = async {
        let instance = procedures.instantiate_async(&mut *store).await?;
        instance
            .call_call(&mut *store, name, call.keys(), call.args())
            .await
    };
    match served((running, fetching), (mailbox, session, call), fuel) {
        Ok(Ok(Ok(reply))) => Ran::Replied(reply),
        Ok(Ok(Err(reason))) => Ran::Failed(reason),
        Ok(Err(error)) => stopped(error, session),
        Err(stopped) => stopped,
    }
}

/// What `running` comes to for `call`, doing each errand the host leaves in the
/// mailbox on the session while they are within `fuel`, where `fetching` has
/// the HTTP requests that it sends, if it may send any.
///
/// # Errors
///
/// What the call came to instead, when it went no further.
fn served<R>(
    (running, fetching): (impl Future<Output = R>, Option<Fetching>),
    (mailbox, session, call): (&Mailbox, &mut Calling<'_, '_>, &Call),
    fuel: u64,
) -> Result<R, Ran> {
    let mut running = pin!(running);
    let mut context = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(came) = running.as_mut().poll(&mut context) {
            return Ok(came);
        }
        if let Some(errand) = mailbox.asked() {
            done(errand, (session, call), fuel)?;
            continue;
        }
        let fetching = fetching.as_ref().ok_or(Ran::Refused(Refused::Stalled))?;
        if !fetching.moves(&mut context) {
            fetching.passes().map_err(Ran::waits)?;
        }
    }
}

impl Interpret for Wasm {
    fn interpret(&self, body: Body<'_>, call: &Call, session: &mut Calling<'_, '_>) -> Interpreted {
        let ran = match call.procedure_name().map(std::str::from_utf8) {
            Some(Ok(name)) if own::is_own(name) => Ran::Refused(Refused::Own),
            Some(Ok(name)) => self.run(body, name, call, session),
            Some(Err(_)) => Ran::Refused(Refused::Unnamed),
            None => Ran::Refused(Refused::NotAProcedure),
        };
        ran.into()
    }

    fn register(&self, _code: &[u8]) -> Result<Library, String> {
        Err("ERR Wasm components hold procedures, not Lua libraries".to_owned())
    }

    fn catalog(&self, body: Body<'_>) -> Result<Vec<Card>, String> {
        let mut cards = self
            .cards(body)
            .map_err(|refused| refused.says().to_owned())?;
        // No question is answered by those, which no one may call.
        cards.retain(|card| !own::is_own(card.name()));
        Ok(cards)
    }

    fn formats(&self, body: Body<'_>) -> Result<Formats, String> {
        let cards = self
            .cards(body)
            .map_err(|refused| refused.says().to_owned())?;
        let said = cards.iter().find(|card| card.name() == own::FORMATS);
        // What the SDK found wrong with them stands in their place.
        said.map_or_else(
            || Ok(Formats::default()),
            |card| {
                let says = card.description();
                says.parse().map_err(|_| says.to_owned())
            },
        )
    }

    fn limits(&self, body: Body<'_>) -> Result<Rules, String> {
        let linked = self.components.get(body.digest(), body.bytes());
        let linked = linked.map_err(|_| Refused::NotAComponent.says().to_owned())?;
        if let Some(known) = linked.limits().get() {
            return Ok(known.clone());
        }
        let cards = self.cards(body);
        let cards = cards.map_err(|refused| refused.says().to_owned())?;
        let said = cards.iter().find(|card| card.name() == own::LIMITS);
        let says = said.map(Card::description).unwrap_or_default();
        let limits = own::limits(says)?;
        Ok(linked.limits().get_or_init(|| limits).clone())
    }

    fn own(
        &self,
        duty: Duty,
        body: Body<'_>,
        call: &Call,
        session: &mut Calling<'_, '_>,
    ) -> Option<Interpreted> {
        let name = match duty {
            Duty::Setup => {
                let cards = match self.cards(body) {
                    Ok(cards) => cards,
                    // Whether it has a setup is not known, so it is not left out.
                    Err(refused) => return Some(Ran::Refused(refused).into()),
                };
                let has = cards.iter().any(|card| card.name() == own::SETUP);
                has.then_some(own::SETUP)?
            }
            // Those that say formats have both.
            Duty::Rewriting => own::REWRITE,
            Duty::Change => own::ONCE,
            Duty::Result => return Some(self.work_out(body, call, session).into()),
            _ => return None,
        };
        Some(self.run(body, name, call, session).into())
    }

    fn visit(
        &self,
        body: Body<'_>,
        call: &Call,
        incoming: Incoming,
        session: &mut Calling<'_, '_>,
    ) -> Result<Response, Vec<u8>> {
        self.serve(body, call, incoming, session).map_err(Ran::said)
    }

    fn admit(&self, body: &[u8], sizes: &Sizes) -> Result<(), Unadmitted> {
        admit::admitted(body, sizes)?;
        self.components
            .get(Digest::component(body), body)
            .map(drop)
            .map_err(|why| {
                let says = Refused::NotAComponent.says();
                Unadmitted::Unfit(format!("{says}: {why:#}"))
            })
    }

    fn prepare(&self, digest: Digest, body: Arc<[u8]>) -> Readiness {
        self.components.prepare(digest, body)
    }

    fn readiness(&self, digest: Digest) -> Option<Readiness> {
        self.components.readiness(digest)
    }

    fn face(&self, body: Body<'_>) -> Face {
        match self.components.get(body.digest(), body.bytes()) {
            Ok(linked) if linked.web().is_some() => Face::Handler,
            Ok(_) | Err(_) => Face::Procedures,
        }
    }

    fn built(&self, body: &[u8]) -> Option<Vec<u8>> {
        built(body).map(<[u8]>::to_vec)
    }
}

/// What a call came to.
enum Ran {
    /// The procedure replied this.
    Replied(Vec<u8>),
    /// The procedure failed, and said this.
    Failed(Vec<u8>),
    /// The procedure trapped, or could not be instantiated.
    Trapped(wasmtime::Error),
    /// The host would not run it, or stopped it.
    Refused(Refused),
    /// It awaits answers that the call does not carry yet.
    Wants(Wanted),
}

/// Why the host would not run a call, or stopped it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refused {
    /// The call names no procedure.
    NotAProcedure,
    /// The procedure's name is not UTF-8.
    Unnamed,
    /// The procedure is one that only the database calls.
    Own,
    /// The body is not a component of the `oleaph:db` world.
    NotAComponent,
    /// The store took no fuel.
    Unmetered,
    /// The procedure stopped without asking the host anything.
    Stalled,
    /// The shard could not read a key: the call fails as a whole.
    Unread,
    /// The component trapped, or ran out of fuel, as it said its cards.
    Unsaid,
    /// The component exports no procedures, only an HTTP handler.
    NoProcedures,
    /// The component exports no HTTP handler.
    NoHandler,
    /// The call's argument is no HTTP request, or one the handler cannot
    /// be given.
    Unasked,
    /// The call drew a random value, and its shard has none for it yet: it
    /// comes to nothing, and nobody is told this.
    Undrawn,
    /// The handler ended without a response, or with one it could not
    /// finish.
    Unanswered,
    /// The response's body held more than its shard lets it.
    TooLarge,
    /// A result was asked for within too many others.
    Within,
    /// A result to be kept for others is right for its call alone.
    Fleeting,
}

impl Refused {
    /// What a call so refused replies.
    const fn says(self) -> &'static str {
        match self {
            Self::NotAProcedure => "ERR the call names no procedure",
            Self::Unnamed => "ERR the procedure's name is not UTF-8",
            Self::Own => "ERR only the database calls the procedures of oleaph:",
            Self::NotAComponent => "ERR the body is not a component of oleaph:db procedures",
            Self::Unmetered => "ERR the call could not be given its fuel",
            Self::Stalled => "ERR the procedure waited on nothing",
            Self::Unread => "ERR the shard could not read a key",
            Self::Unsaid => "ERR the component could not say its procedures' cards",
            Self::NoProcedures => "ERR the component exports no procedures",
            Self::NoHandler => "ERR the component exports no HTTP handler",
            Self::Unasked => "ERR the call holds no HTTP request the handler can take",
            Self::Undrawn => "ERR there is no random value for the call yet",
            Self::Unanswered => "ERR the handler gave no whole response",
            Self::TooLarge => "ERR the handler's response is too large",
            Self::Within => "ERR too many results are worked out within each other",
            Self::Fleeting => "ERR the result is right for its call alone",
        }
    }
}

impl Ran {
    /// The same, where `session` is told of the answers that it awaits.
    fn awaiting(self, session: &mut Calling<'_, '_>) -> Self {
        match self {
            Self::Wants(wanted) => Self::Failed(session.want(wanted)),
            Self::Replied(_) | Self::Failed(_) | Self::Trapped(_) | Self::Refused(_) => self,
        }
    }

    /// What a call came to that does nothing but wait, for `wanted` if for
    /// anything that comes.
    fn waits(wanted: Option<Wanted>) -> Self {
        wanted.map_or(Self::Refused(Refused::Stalled), Self::Wants)
    }

    /// What it said: the reply, or why it failed.
    fn said(self) -> Vec<u8> {
        match self {
            Self::Replied(said) | Self::Failed(said) => said,
            Self::Trapped(error) => trapped(&error).into_bytes(),
            Self::Refused(refused) => refused.says().as_bytes().to_vec(),
            Self::Wants(_) => UNSENT.to_vec(),
        }
    }
}

impl From<Ran> for Interpreted {
    fn from(ran: Ran) -> Self {
        match ran {
            Ran::Replied(reply) => Self::Replied(reply),
            failed @ (Ran::Failed(_) | Ran::Trapped(_) | Ran::Refused(_) | Ran::Wants(_)) => {
                Self::Failed(failed.said())
            }
        }
    }
}

/// What a call that trapped replies: the same on every replica, so it
/// names the trap but none of the backtrace.
fn trapped(error: &wasmtime::Error) -> String {
    match error.downcast_ref::<Trap>() {
        Some(_) if is_too_deep(error) => "ERR the procedure called too deep".to_owned(),
        Some(Trap::OutOfFuel) => "ERR the procedure ran out of fuel".to_owned(),
        Some(trap) => format!("ERR the procedure trapped: {trap}"),
        None => "ERR the procedure could not be instantiated".to_owned(),
    }
}

#[cfg(test)]
mod tests;
