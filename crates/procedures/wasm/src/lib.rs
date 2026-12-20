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
//!   and nothing else of the world is imported.
//!
//! The host answers a procedure's reads and writes on the call's session
//! as it runs, without unsafe code: the procedure runs on a fiber, which
//! stops at each host call; the caller serves the call on the session and
//! resumes it.

mod admit;
mod cache;
mod cards;
mod components;
mod host;
mod limits;
mod mailbox;
mod serve;
mod slots;
mod web;

pub use limits::Limits;

use std::future::Future as _;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use oleaph_storage::{
    Body, Call, Caller, Calling, Card, Deadline, Digest, Face, Incoming, Interpret, Interpreted,
    Library, Readiness, Response, Sizes, Unadmitted,
};
use wasmtime::{Engine, Store, Trap};

use crate::components::Components;
use crate::host::{Host, ProceduresPre};
use crate::mailbox::Mailbox;
use crate::slots::Slots;
use crate::web::Visitor;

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
#[error("the Wasm engine refused its configuration: {0}")]
pub struct Unmade(#[source] wasmtime::Error);

impl Wasm {
    /// An interpreter that runs each call within `limits`.
    ///
    /// # Errors
    ///
    /// When the engine refuses the configuration `limits` ask for, as on
    /// a machine that cannot reserve the memory of its instances.
    pub fn new(limits: Limits) -> Result<Self, Unmade> {
        let engine = Engine::new(&limits.config()).map_err(Unmade)?;
        Ok(Self {
            components: Arc::new(Components::new(&engine)),
            slots: Slots::new(limits.instances()),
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
        let _slot = self.slots.take();
        // Its cards depend on no moment and no key: a body that asks the
        // host for one while it says them stalls.
        let mut store = Store::new(
            &self.engine,
            Host::new(
                Mailbox::default(),
                (Deadline::new(0), Caller::Anonymous),
                &self.limits,
            ),
        );
        store.limiter(Host::limits);
        store
            .set_fuel(body.fuel().get())
            .map_err(|_| Refused::Unmetered)?;
        let saying = async {
            let instance = procedures.instantiate_async(&mut store).await?;
            instance.call_catalog(&mut store).await
        };
        match pin!(saying).poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(Ok(cards)) => Ok(cards.into_iter().map(cards::card).collect()),
            Poll::Ready(Err(_)) => Err(Refused::Unsaid),
            Poll::Pending => Err(Refused::Stalled),
        }
    }

    /// Runs the procedure `name` of `body`, as `call` asks, on `session`.
    fn run(&self, body: Body<'_>, name: &str, call: &Call, session: &mut Calling<'_, '_>) -> Ran {
        let Ok(linked) = self.components.get(body.digest(), body.bytes()) else {
            return Ran::Refused(Refused::NotAComponent);
        };
        let Some(procedures) = linked.procedures() else {
            return Ran::Refused(Refused::NoProcedures);
        };
        let _slot = self.slots.take();
        let mailbox = Mailbox::default();
        let mut store = Store::new(
            &self.engine,
            Host::new(
                mailbox.clone(),
                (session.now(), call.caller()),
                &self.limits,
            ),
        );
        store.limiter(Host::limits);
        if store.set_fuel(body.fuel().get()).is_err() {
            return Ran::Refused(Refused::Unmetered);
        }
        let ran = drive(&mut store, (procedures, name, call), (&mailbox, session));
        // What ran burned, whatever it came to: fuel only goes down.
        let left = store.get_fuel().unwrap_or(0);
        session.burn(body.fuel().get().saturating_sub(left));
        ran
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
        let _slot = self.slots.take();
        let mailbox = Mailbox::default();
        let host = Host::new(
            mailbox.clone(),
            (session.now(), call.caller()),
            &self.limits,
        );
        let mut store = Store::new(&self.engine, Visitor::new(host, call));
        store.limiter(Visitor::limits);
        if store.set_fuel(body.fuel().get()).is_err() {
            return Err(Ran::Refused(Refused::Unmetered));
        }
        let served = web::serve(&mut store, handler, request, (&mailbox, call, session));
        // What ran burned, whatever it came to: fuel only goes down.
        let left = store.get_fuel().unwrap_or(0);
        session.burn(body.fuel().get().saturating_sub(left));
        served
    }
}

/// Runs the procedure `name` of `procedures`, as `call` asks, in
/// `store`, doing each errand the host leaves in `mailbox` on `session`.
fn drive(
    store: &mut Store<Host>,
    (procedures, name, call): (&ProceduresPre<Host>, &str, &Call),
    (mailbox, session): (&Mailbox, &mut Calling<'_, '_>),
) -> Ran {
    let running = async {
        let instance = procedures.instantiate_async(&mut *store).await?;
        instance
            .call_call(&mut *store, name, call.keys(), call.args())
            .await
    };
    let mut running = pin!(running);
    let mut context = Context::from_waker(Waker::noop());
    loop {
        match running.as_mut().poll(&mut context) {
            Poll::Ready(Ok(Ok(reply))) => return Ran::Replied(reply),
            Poll::Ready(Ok(Err(reason))) => return Ran::Failed(reason),
            Poll::Ready(Err(error)) => return Ran::Trapped(error),
            Poll::Pending => {}
        }
        let Some(errand) = mailbox.asked() else {
            return Ran::Refused(Refused::Stalled);
        };
        if errand(session, call).is_err() {
            return Ran::Refused(Refused::Unread);
        }
    }
}

impl Interpret for Wasm {
    fn interpret(&self, body: Body<'_>, call: &Call, session: &mut Calling<'_, '_>) -> Interpreted {
        let ran = match call.procedure_name().map(std::str::from_utf8) {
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
        self.cards(body)
            .map_err(|refused| refused.says().to_owned())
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
            .get(Digest::of(body), body)
            .map(drop)
            .map_err(|_| Unadmitted::Unfit(Refused::NotAComponent.says().to_owned()))
    }

    fn prepare(&self, digest: Digest, body: Arc<[u8]>) -> Readiness {
        self.components.prepare(digest, body)
    }

    fn face(&self, body: Body<'_>) -> Face {
        match self.components.get(body.digest(), body.bytes()) {
            Ok(linked) if linked.web().is_some() => Face::Handler,
            Ok(_) | Err(_) => Face::Procedures,
        }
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
}

/// Why the host would not run a call, or stopped it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refused {
    /// The call names no procedure.
    NotAProcedure,
    /// The procedure's name is not UTF-8.
    Unnamed,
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
    /// The handler waited on the clock, which stands still while a call
    /// runs.
    Waited,
    /// The handler ended without a response, or with one it could not
    /// finish.
    Unanswered,
    /// The response's body held more than [`web::MOST_BODY`] bytes.
    TooLarge,
}

impl Refused {
    /// What a call so refused replies.
    const fn says(self) -> &'static str {
        match self {
            Self::NotAProcedure => "ERR the call names no procedure",
            Self::Unnamed => "ERR the procedure's name is not UTF-8",
            Self::NotAComponent => "ERR the body is not a component of oleaph:db procedures",
            Self::Unmetered => "ERR the call could not be given its fuel",
            Self::Stalled => "ERR the procedure waited on nothing",
            Self::Unread => "ERR the shard could not read a key",
            Self::Unsaid => "ERR the component could not say its procedures' cards",
            Self::NoProcedures => "ERR the component exports no procedures",
            Self::NoHandler => "ERR the component exports no HTTP handler",
            Self::Unasked => "ERR the call holds no HTTP request the handler can take",
            Self::Waited => "ERR the handler waited on the clock, which stands still in a call",
            Self::Unanswered => "ERR the handler gave no whole response",
            Self::TooLarge => "ERR the handler's response is too large",
        }
    }
}

impl Ran {
    /// What it said: the reply, or why it failed.
    fn said(self) -> Vec<u8> {
        match self {
            Self::Replied(said) | Self::Failed(said) => said,
            Self::Trapped(error) => trapped(&error).into_bytes(),
            Self::Refused(refused) => refused.says().as_bytes().to_vec(),
        }
    }
}

impl From<Ran> for Interpreted {
    fn from(ran: Ran) -> Self {
        match ran {
            Ran::Replied(reply) => Self::Replied(reply),
            failed @ (Ran::Failed(_) | Ran::Trapped(_) | Ran::Refused(_)) => {
                Self::Failed(failed.said())
            }
        }
    }
}

/// What a call that trapped replies: the same on every replica, so it
/// names the trap but none of the backtrace.
fn trapped(error: &wasmtime::Error) -> String {
    match error.downcast_ref::<Trap>() {
        Some(Trap::OutOfFuel) => "ERR the procedure ran out of fuel".to_owned(),
        Some(trap) => format!("ERR the procedure trapped: {trap}"),
        None => "ERR the procedure could not be instantiated".to_owned(),
    }
}

#[cfg(test)]
mod tests;
