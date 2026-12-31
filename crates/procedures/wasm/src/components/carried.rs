//! The query engine an app carries.
//!
//! An app in a language that links no engine imports `oleaph:db/gql`, and
//! carries what answers it: a component of the world `querying`, in its
//! custom section [`SECTION`]. One that carries none is told so when it asks
//! ([`none`]): apps built with one SDK import alike, asking or not, and so
//! share the compiled code of the language's own engine. The host compiles each engine once, whichever
//! apps carry it, and a call that asks runs it in the call's own store. So
//! the engine sees what the call sees, burns the call's fuel, and is the same
//! on every replica, as the rest of the app is.

use std::sync::Arc;

use oleaph_storage::Recalled;
use wasmparser::BinaryReader;
use wasmtime::component::{
    Component, ComponentExportIndex, ComponentType, InstancePre, Lift, Linker, Lower,
};
use wasmtime::{AsContextMut as _, Store, StoreContextMut};

use super::sections::sections;
use crate::host::results::Work;
use crate::host::{Host, Hosting, pay};
use crate::web::Visitor;

/// The custom section of an app that holds its engine.
const SECTION: &str = "oleaph:gql";
/// What an engine exports, and an app that carries one imports.
const INTERFACE: &str = "oleaph:db/gql@0.1.0";
const QUERY: &str = "query";
/// What an app imports that asks its engine for results that may be kept.
const CACHED: &str = "oleaph:db/cached@0.1.0";
/// What the question of a result begins with that an engine answers.
const QUESTION: u8 = 0;

/// The engine the app `body` carries, if it does.
pub(crate) fn carried(body: &[u8]) -> Option<&[u8]> {
    let mut sections = sections(body)?.into_iter();
    sections.find_map(|section| {
        let mut held = BinaryReader::new(section.custom()?, 0);
        let named = held.read_string().ok()? == SECTION;
        let rest = held.bytes_remaining();
        named.then(|| held.read_bytes(rest).ok()).flatten()
    })
}

/// What kind of failure left a query without an answer, by the names of the
/// interface.
#[derive(Clone, Copy, ComponentType, Lift, Lower)]
#[component(enum)]
#[repr(u8)]
#[expect(
    dead_code,
    reason = "engines give the others, and apps take them, through the host"
)]
enum Code {
    #[component(name = "invalid-argument")]
    InvalidArgument,
    #[component(name = "already-exists")]
    AlreadyExists,
    #[component(name = "node-not-found")]
    NodeNotFound,
    #[component(name = "type-mismatch")]
    TypeMismatch,
    #[component(name = "constraint-violation")]
    ConstraintViolation,
    #[component(name = "limit-exceeded")]
    LimitExceeded,
    #[component(name = "query-failed")]
    QueryFailed,
    #[component(name = "rejected")]
    Rejected,
    #[component(name = "internal")]
    Internal,
}

/// Why a query has no answer.
#[derive(ComponentType, Lift, Lower)]
#[component(record)]
struct Failure {
    code: Code,
    message: String,
}

/// Whose eyes a query sees the graph with, by the names of the interface.
#[derive(Clone, Copy, ComponentType, Lift, Lower)]
#[component(enum)]
#[repr(u8)]
#[expect(
    dead_code,
    reason = "apps give them, and engines take them, through the host"
)]
enum Eyes {
    #[component(name = "app")]
    App,
    #[component(name = "caller")]
    Caller,
}

/// What a query comes to: a frame, or why it has no answer.
type Answered = (Result<Vec<u8>, Failure>,);

/// An engine as the calls of one world run it.
struct Asked<T: 'static> {
    engine: InstancePre<T>,
    query: ComponentExportIndex,
}

impl<T> Clone for Asked<T> {
    fn clone(&self) -> Self {
        Self {
            engine: self.engine.clone(),
            query: self.query,
        }
    }
}

impl<T: Hosting> Asked<T> {
    /// What the query of the frame `asked` answers in the call of `store`.
    async fn ask(
        self,
        mut store: StoreContextMut<'_, T>,
        asked: (Vec<u8>, Eyes),
    ) -> wasmtime::Result<Answered> {
        let running = *store.data_mut().host().engine();
        let instance = if let Some(instance) = running {
            instance
        } else {
            let instance = self.engine.instantiate_async(&mut store).await?;
            *store.data_mut().host().engine() = Some(instance);
            instance
        };
        let query = instance.get_typed_func::<_, Answered>(&mut store, self.query)?;
        query.call_async(&mut store, asked).await
    }
}

/// An engine as the calls of one world ask it for results that may be kept.
struct Cached<T: 'static> {
    /// It within the call's own store.
    within: Asked<T>,
    /// It in a store of its own: what it learnt of the space for the call
    /// before, and so what the result was made from, it does not know.
    apart: Asked<Host>,
}

impl<T> Clone for Cached<T> {
    fn clone(&self) -> Self {
        Self {
            within: self.within.clone(),
            apart: self.apart.clone(),
        }
    }
}

impl<T: Hosting> Cached<T> {
    /// What the query of the frame `asked`, which changes nothing, answers in
    /// the call of `store`: as it is kept, or as the engine finds it now.
    async fn ask(
        self,
        mut store: StoreContextMut<'_, T>,
        (asked,): (Vec<u8>,),
    ) -> wasmtime::Result<Answered> {
        let question = Arc::<[u8]>::from([[QUESTION].as_slice(), &asked].concat());
        let mailbox = store.data_mut().host().mailbox().clone();
        let recalling = Arc::clone(&question);
        let recalled = mailbox.ask(move |session, _| Ok(session.recall(&recalling)));
        match recalled.await {
            Recalled::Kept(result) => {
                pay(&mut store, &result)?;
                Ok((Ok(result.to_vec()),))
            }
            Recalled::Begun => {
                let ((answered,), work) = self.apart.work(&mut store, asked).await?;
                store.data_mut().host().uses(&work, &answered);
                let worked = work.kept(&answered);
                let ended = mailbox.ask(move |session, _| {
                    session.end_work(&question, worked);
                    Ok(())
                });
                ended.await;
                if let Ok(result) = &answered {
                    pay(&mut store, result)?;
                }
                Ok((answered,))
            }
            // As much of the call's fuel goes wherever it runs.
            Recalled::Nowhere | _ => {
                store.data_mut().host().begin_result();
                let answered = self
                    .within
                    .ask(store.as_context_mut(), (asked, Eyes::App))
                    .await;
                store.data_mut().host().end_result();
                answered
            }
        }
    }
}

impl Asked<Host> {
    /// What the query of the frame `asked` answers in a store of its own, on
    /// what the call of `store` has to spare.
    async fn work<T: Hosting>(
        self,
        store: &mut StoreContextMut<'_, T>,
        asked: Vec<u8>,
    ) -> wasmtime::Result<(Answered, Work)> {
        let host = store.data_mut().host().apart();
        let mut apart = Store::new(store.engine(), host);
        apart.limiter(Host::limits);
        let spare = *store.data_mut().host().spare();
        apart.set_fuel(spare)?;
        let answered = self.ask(apart.as_context_mut(), (asked, Eyes::App)).await;
        let left = apart.get_fuel()?;
        *store.data_mut().host().spare() = left;
        let work = apart.data().did(spare.saturating_sub(left));
        Ok((answered?, work))
    }
}

/// An engine compiled and linked to the host, for the calls of each world.
#[derive(Clone)]
pub(super) struct Carried {
    hosts: Asked<Host>,
    visitors: Asked<Visitor>,
}

impl Carried {
    /// `engine`, linked by `linker` and `visitors`.
    ///
    /// # Errors
    ///
    /// When it is no engine: it exports no query, or imports what the host
    /// does not have.
    pub(super) fn link(
        engine: &Component,
        linker: &Linker<Host>,
        visitors: &Linker<Visitor>,
    ) -> wasmtime::Result<Self> {
        let interface = engine.get_export_index(None, INTERFACE);
        let query = interface.and_then(|within| engine.get_export_index(Some(&within), QUERY));
        let query = query.ok_or_else(|| wasmtime::Error::msg("the engine answers no query"))?;
        Ok(Self {
            hosts: Asked {
                engine: linker.instantiate_pre(engine)?,
                query,
            },
            visitors: Asked {
                engine: visitors.instantiate_pre(engine)?,
                query,
            },
        })
    }

    /// Has the apps that `linker` and `visitors` link ask it.
    pub(super) fn give(
        &self,
        linker: &mut Linker<Host>,
        visitors: &mut Linker<Visitor>,
    ) -> wasmtime::Result<()> {
        give((&self.hosts, &self.hosts), linker)?;
        give((&self.visitors, &self.hosts), visitors)
    }
}

/// Has the apps that `linker` links ask `engine`, which is `apart` in a store of
/// its own.
fn give<T: Hosting>(
    (engine, apart): (&Asked<T>, &Asked<Host>),
    linker: &mut Linker<T>,
) -> wasmtime::Result<()> {
    let cached = Cached {
        within: engine.clone(),
        apart: apart.clone(),
    };
    linker
        .instance(CACHED)?
        .func_wrap_async(QUERY, move |store, asked| {
            Box::new(cached.clone().ask(store, asked))
        })?;
    let engine = engine.clone();
    linker
        .instance(INTERFACE)?
        .func_wrap_async(QUERY, move |store, asked| {
            Box::new(engine.clone().ask(store, asked))
        })
}

/// Has the apps that `linker` links, which carry no engine, told so when they
/// ask.
pub(super) fn none<T: 'static>(linker: &mut Linker<T>) -> wasmtime::Result<()> {
    let nobody = || {
        let message = "the app carries no engine that answers GQL or SQL".to_owned();
        let code = Code::Internal;
        Ok::<Answered, _>((Err(Failure { code, message }),))
    };
    linker
        .instance(INTERFACE)?
        .func_wrap(QUERY, move |_, _asked: (Vec<u8>, Eyes)| nobody())?;
    linker
        .instance(CACHED)?
        .func_wrap(QUERY, move |_, _asked: (Vec<u8>,)| nobody())
}

#[cfg(test)]
mod tests {
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    use oleaph_storage::{Allowance, Body, Caller, Deadline, Digest};
    use wasmtime::component::{Component, Linker};
    use wasmtime::{Engine, Store};

    use crate::components::Components;
    use crate::host::{Host, Hosting, ProceduresPre};
    use crate::limits::Limits;
    use crate::mailbox::Mailbox;
    use crate::web::Visitor;

    /// What `tests/asking-guest` builds: an app, and an engine that says how
    /// many queries its instance was asked.
    const ASKING: &[u8] = include_bytes!("../../tests/asking.wasm");
    const ASKED: &[u8] = include_bytes!("../../tests/asked.wasm");

    /// What the app replies in `store`, asking twice.
    fn twice<T: Hosting>(mut store: Store<T>, linker: &Linker<T>, app: &Component) -> Vec<u8> {
        store.set_fuel(1 << 30).unwrap();
        let app = ProceduresPre::new(linker.instantiate_pre(app).unwrap()).unwrap();
        let running = async {
            let app = app.instantiate_async(&mut store).await?;
            let args = [b"a".to_vec(), b"b".to_vec()];
            app.call_call(&mut store, "", &[], &args).await
        };
        match pin!(running).poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(told) => told.unwrap().unwrap(),
            Poll::Pending => panic!("it asks the host nothing"),
        }
    }

    #[test]
    fn a_procedure_and_a_handler_ask_one_instance_each() {
        let limits = Limits::default();
        let engine = Engine::new(&limits.config()).unwrap();
        let components = Components::new(&engine).unwrap();
        let linkers = components.linkers.clone();
        let linkers = linkers.carrying(&components.engine(ASKED).unwrap());
        let linkers = linkers.unwrap();
        let app = Component::new(&engine, ASKING).unwrap();
        let host = || {
            let told = (Deadline::ZERO, Caller::Anonymous);
            let body = Body::new(Digest::component(ASKING), ASKING, Allowance::default());
            Host::new(Mailbox::default(), told, &body)
        };
        let store = Store::new(&engine, host());
        assert_eq!(twice(store, &linkers.procedures, &app), b"1 a\n2 b");
        let visited = Store::new(&engine, Visitor::new(host(), &[]));
        assert_eq!(twice(visited, &linkers.visitors, &app), b"1 a\n2 b");
    }

    #[test]
    fn an_engine_is_compiled_once_and_kept() {
        let engine = Engine::new(&Limits::default().config()).unwrap();
        let components = Components::new(&engine).unwrap();
        let kept = || {
            let engines = components.engines.lock().unwrap();
            (engines.compiled.len(), engines.bytes)
        };
        assert!(components.engine(ASKED).is_ok());
        let once = kept();
        assert_eq!(once.0, 1);
        assert!(once.1 > 0, "its compiled code has bytes");
        let digest = Digest::component(ASKED);
        let used = || {
            let engines = components.engines.lock().unwrap();
            engines.compiled.get(&digest).map(|held| held.used)
        };
        let first = used();
        assert!(components.engine(ASKED).is_ok());
        assert!(used() > first, "used again");
        assert_eq!(kept(), once);
        assert!(components.engine(b"none").is_err());
    }
}
