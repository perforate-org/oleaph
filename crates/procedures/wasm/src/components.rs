//! Components compiled once, kept by their digest.

mod cache;
mod carried;
mod compiler;
pub(crate) mod depth;
mod parted;
mod sections;
mod working;

use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};

use oleaph_rates::Rules;
use oleaph_storage::{Digest, Readiness};
use wasmtime::component::{Component, HasSelf, Linker};
use wasmtime::{Engine, Module};

use wasmtime_wasi_http::p2::bindings::ProxyPre;

use crate::host::results::{self, App, Question, Working};
use crate::host::{Host, Procedures, ProceduresPre, charge_log};
use crate::web::{self, Visitor};
use cache::Named;
use carried::Carried;
pub use carried::built;
pub(crate) use carried::carried;
use compiler::Compiler;
use parted::Parted;

/// How many bytes of compiled code it keeps: a component past them drops
/// those used longest ago.
const KEPT: usize = 256 << 20;

/// Something compiled, its size in bytes and when it was last used.
struct Compiled<T> {
    procedures: T,
    bytes: usize,
    used: u64,
}

/// What is kept compiled, by `K`: their bytes in all and a count of
/// their uses.
struct Kept<K, T> {
    compiled: HashMap<K, Compiled<T>>,
    bytes: usize,
    uses: u64,
}

impl<K, T> Default for Kept<K, T> {
    fn default() -> Self {
        Self {
            compiled: HashMap::new(),
            bytes: 0,
            uses: 0,
        }
    }
}

impl<K: Eq + Hash + Clone, T: Clone> Kept<K, T> {
    /// What is kept as `digest`, now used last.
    fn get(&mut self, digest: &K) -> Option<T> {
        self.uses = self.uses.saturating_add(1);
        let uses = self.uses;
        self.compiled.get_mut(digest).map(|compiled| {
            compiled.used = uses;
            compiled.procedures.clone()
        })
    }

    /// Keeps `procedures` of `bytes` as `digest`, dropping those used
    /// longest ago until all fit in `most` bytes. The newest stays even
    /// when it alone is larger.
    fn keep(&mut self, digest: &K, procedures: T, bytes: usize, most: usize) {
        self.uses = self.uses.saturating_add(1);
        let compiled = Compiled {
            procedures,
            bytes,
            used: self.uses,
        };
        if let Some(replaced) = self.compiled.insert(digest.clone(), compiled) {
            self.bytes = self.bytes.saturating_sub(replaced.bytes);
        }
        self.bytes = self.bytes.saturating_add(bytes);
        while self.bytes > most {
            let oldest = self
                .compiled
                .iter()
                .filter(|&(kept, _)| kept != digest)
                .min_by_key(|&(_, other)| other.used)
                .map(|(kept, _)| kept.clone());
            let Some(dropped) = oldest.and_then(|oldest| self.compiled.remove(&oldest)) else {
                break;
            };
            self.bytes = self.bytes.saturating_sub(dropped.bytes);
        }
    }
}

/// How a compilation apart from any call ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ended {
    /// The component is kept: or, when no thread could compile it, a
    /// call compiles it.
    Compiled,
    /// It did not compile.
    Unfit,
}

/// The components compiled apart from any call.
#[derive(Debug, Default)]
struct Apart {
    /// Those being compiled.
    running: HashSet<Digest>,
    /// Those that did not compile.
    unfit: HashSet<Digest>,
}

/// A component linked to the host as each world it may be: of
/// procedures, and of an HTTP handler.
#[derive(Clone)]
pub(crate) struct Linked {
    procedures: Option<Arc<Procedural>>,
    web: Option<ProxyPre<Visitor>>,
    /// The engine it carries, if it does.
    engine: Option<Carried>,
    /// How often each may ask it for something, once it said that.
    limits: Arc<OnceLock<Rules>>,
    /// The bytes of its own compiled code.
    image: usize,
}

/// The procedures of a component, linked as what it imports needs.
#[derive(Clone)]
pub(crate) enum Procedural {
    /// It imports the host alone: its procedures run on nothing more.
    Plain(ProceduresPre<Host>),
    /// It imports WASI too, as a handler does: its procedures run as a
    /// handler's call would, to take the replies of what it sent.
    Visited(ProceduresPre<Visitor>),
}

impl Linked {
    /// Its procedures, if it exports them.
    pub(crate) fn procedures(&self) -> Option<&Procedural> {
        self.procedures.as_deref()
    }

    /// It as what works out the results of the app.
    pub(crate) fn app(&self) -> Arc<dyn App<Host>> {
        Arc::new(self.clone())
    }

    /// How often each may ask it for something: empty until it said that.
    pub(crate) fn limits(&self) -> &OnceLock<Rules> {
        &self.limits
    }

    /// Its HTTP handler, if it exports one.
    pub(crate) const fn web(&self) -> Option<&ProxyPre<Visitor>> {
        self.web.as_ref()
    }
}

impl App<Host> for Linked {
    fn work<'a>(
        &'a self,
        engine: &'a Engine,
        host: Host,
        question: Question,
        fuel: u64,
    ) -> Option<Working<'a>> {
        match question {
            Question::App(asked) => {
                let procedures = self.procedures()?;
                Some(procedures.work(engine, host, asked, fuel))
            }
            Question::Engine(asked) => {
                let carried = self.engine.as_ref()?;
                Some(carried.work(engine, host, asked, fuel))
            }
        }
    }
}

/// What links a component to the host, as each world it may be.
#[derive(Clone)]
struct Linkers {
    procedures: Linker<Host>,
    visitors: Linker<Visitor>,
    /// The engine that the component carries.
    engine: Option<Carried>,
}

impl Linkers {
    /// Links to what the host has for every component.
    fn new(engine: &Engine) -> Self {
        let mut procedures = Linker::new(engine);
        // Adding the world's imports to an empty linker defines each once.
        let defined =
            Procedures::add_to_linker::<Host, HasSelf<Host>>(&mut procedures, |host| host)
                .and_then(|()| charge_log(&mut procedures))
                .and_then(|()| results::link(&mut procedures));
        debug_assert!(
            defined.is_ok(),
            "the world's imports are defined once, then the log again"
        );
        Self {
            procedures,
            visitors: web::linker(engine),
            engine: None,
        }
    }

    /// Links to `engine` too, which the component carries.
    fn carrying(mut self, engine: &Carried) -> Result<Self, wasmtime::Error> {
        engine.give(&mut self.procedures, &mut self.visitors)?;
        self.engine = Some(engine.clone());
        Ok(self)
    }

    /// The engine `component`, which others carry, linked as each world that they
    /// may be.
    fn as_engine(&self, component: &Component) -> Result<Carried, wasmtime::Error> {
        Carried::link(component, &self.procedures, &self.visitors)
    }

    /// Links a component that carries no engine: it is told so when it asks.
    fn carrying_none(mut self) -> Result<Self, wasmtime::Error> {
        carried::none(&mut self.procedures)?;
        carried::none(&mut self.visitors)?;
        Ok(self)
    }

    /// Links to `code` too, which the component imports as `name`.
    fn coding(mut self, name: &str, code: &Module) -> Result<Self, wasmtime::Error> {
        self.procedures.root().module(name, code)?;
        self.visitors.root().module(name, code)?;
        Ok(self)
    }

    /// `component` linked as each world it may be.
    fn link(&self, component: &Component) -> Result<Linked, wasmtime::Error> {
        let procedures = self
            .procedures
            .instantiate_pre(component)
            .and_then(ProceduresPre::new)
            .map(Procedural::Plain)
            .or_else(|_| {
                self.visitors
                    .instantiate_pre(component)
                    .and_then(ProceduresPre::new)
                    .map(Procedural::Visited)
            });
        let web = self
            .visitors
            .instantiate_pre(component)
            .and_then(ProxyPre::new);
        match (procedures, web) {
            (Err(error), Err(_)) => Err(error),
            (procedures, web) => Ok(Linked {
                procedures: procedures.ok().map(Arc::new),
                web: web.ok(),
                engine: self.engine.clone(),
                limits: Arc::default(),
                image: bytes(component.image_range()),
            }),
        }
    }
}

/// The components calls ran, compiled and linked to the host.
pub(crate) struct Components {
    compiler: Compiler,
    linkers: Linkers,
    kept: Mutex<Kept<Digest, Linked>>,
    most: usize,
    /// The code of parted components, by the name they import it as.
    codes: Mutex<Kept<String, Module>>,
    /// The engines that components carry, by digest.
    engines: Mutex<Kept<Digest, Carried>>,
    /// The components compiled apart from any call, by digest.
    apart: Mutex<Apart>,
    /// Woken as each of them is done.
    compiled: Condvar,
}

impl Components {
    /// None yet, to be compiled for `engine`.
    ///
    /// # Errors
    ///
    /// When the process may not start the threads that compile them.
    pub(crate) fn new(engine: &Engine) -> Result<Self, wasmtime::Error> {
        Ok(Self {
            compiler: Compiler::new(engine)?,
            linkers: Linkers::new(engine),
            kept: Mutex::new(Kept::default()),
            most: KEPT,
            codes: Mutex::new(Kept::default()),
            engines: Mutex::new(Kept::default()),
            apart: Mutex::default(),
            compiled: Condvar::new(),
        })
    }

    /// The component of `digest`, compiled from `body` unless kept. When
    /// it is being compiled apart, it waits for that first.
    ///
    /// # Errors
    ///
    /// When `body` is not a component of either world.
    pub(crate) fn get(&self, digest: Digest, body: &[u8]) -> Result<Linked, wasmtime::Error> {
        let mut apart = self.apart();
        while apart.running.contains(&digest) {
            apart = self
                .compiled
                .wait(apart)
                .unwrap_or_else(PoisonError::into_inner);
        }
        drop(apart);
        let found = self.kept().get(&digest);
        if let Some(kept) = found {
            return Ok(kept);
        }
        self.compile(digest, body)
    }

    /// Keeps the components it compiles in `dir` from now on, and reads
    /// them back from there: unless it keeps them somewhere already.
    pub(crate) fn keep_in(&self, dir: std::path::PathBuf) {
        self.compiler.keep_in(dir);
    }

    /// Starts to compile `body`, of `digest`, on a thread of its own,
    /// unless it is kept or compiled apart already: how ready it is.
    pub(crate) fn prepare(self: &Arc<Self>, digest: Digest, body: Arc<[u8]>) -> Readiness {
        let mut apart = self.apart();
        if let Some(readiness) = self.standing(&apart, digest) {
            return readiness;
        }
        let _new = apart.running.insert(digest);
        drop(apart);
        let components = Arc::clone(self);
        let started = std::thread::Builder::new()
            .name("oleaph-compile".to_owned())
            .spawn(move || {
                let compiled = components.compile(digest, &body);
                components.done(
                    digest,
                    if compiled.is_ok() {
                        Ended::Compiled
                    } else {
                        Ended::Unfit
                    },
                );
            });
        if started.is_err() {
            // A call compiles it instead.
            self.done(digest, Ended::Compiled);
            return Readiness::Ready;
        }
        Readiness::Preparing
    }

    /// How ready the component of `digest` is, or `None` when it is neither
    /// kept nor compiled apart.
    pub(crate) fn readiness(&self, digest: Digest) -> Option<Readiness> {
        self.standing(&self.apart(), digest)
    }

    /// As [`Components::readiness`], as of `apart`: a compilation under way
    /// keeps its component before it is done, so one that is neither was
    /// never begun or has been dropped.
    fn standing(&self, apart: &Apart, digest: Digest) -> Option<Readiness> {
        if apart.running.contains(&digest) {
            Some(Readiness::Preparing)
        } else if apart.unfit.contains(&digest) {
            Some(Readiness::Unfit)
        } else {
            self.kept().get(&digest).map(|_| Readiness::Ready)
        }
    }

    /// `body`, of `digest`, compiled, linked and kept: parted from its
    /// code when it parts, or whole. It counts how deep it calls.
    fn compile(&self, digest: Digest, body: &[u8]) -> Result<Linked, wasmtime::Error> {
        let linkers = self.linkers.clone();
        let counted = counted(body)?;
        let linkers = match carried(body) {
            Some(engine) => linkers.carrying(&self.engine(engine)?)?,
            None => linkers.carrying_none()?,
        };
        let named = Digest::component(&counted);
        let parted = Parted::of(&counted)
            .and_then(|parted| self.compile_parted(named, &parted, linkers.clone()).ok());
        let linked = if let Some(linked) = parted {
            linked
        } else {
            linkers.link(&self.compiler.component(Named::Whole(named), &counted)?)?
        };
        self.kept()
            .keep(&digest, linked.clone(), linked.image, self.most);
        Ok(linked)
    }

    /// `parted`, of `digest`, compiled and linked by `linkers` and to its
    /// code.
    fn compile_parted(
        &self,
        digest: Digest,
        parted: &Parted,
        linkers: Linkers,
    ) -> Result<Linked, wasmtime::Error> {
        let code = self.code(parted)?;
        let component = self
            .compiler
            .component(Named::Parted(digest), parted.component())?;
        linkers.coding(parted.name(), &code)?.link(&component)
    }

    /// The engine `body`, which a component carries: kept, or compiled once
    /// and kept, one at a time as [`Self::code`] does.
    fn engine(&self, body: &[u8]) -> Result<Carried, wasmtime::Error> {
        let digest = Digest::component(body);
        let mut engines = self.engines.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(engine) = engines.get(&digest) {
            return Ok(engine);
        }
        let counted = counted(body)?;
        let named = Named::Whole(Digest::component(&counted));
        let component = self.compiler.component(named, &counted)?;
        let engine = self.linkers.as_engine(&component)?;
        let bytes = bytes(component.image_range());
        engines.keep(&digest, engine.clone(), bytes, self.most);
        drop(engines);
        Ok(engine)
    }

    /// The code of `parted`: kept, or compiled once and kept. Codes are
    /// compiled one at a time, a component waiting for the code another
    /// is compiling rather than compiling it too.
    fn code(&self, parted: &Parted) -> Result<Module, wasmtime::Error> {
        let mut codes = self.codes();
        let name = parted.name().to_owned();
        if let Some(code) = codes.get(&name) {
            return Ok(code);
        }
        let code = self
            .compiler
            .module(Named::Code(parted.name()), parted.code())?;
        codes.keep(&name, code.clone(), bytes(code.image_range()), self.most);
        drop(codes);
        Ok(code)
    }

    /// Ends the compilation of `digest` apart as it `ended`, waking the calls that wait on it.
    fn done(&self, digest: Digest, ended: Ended) {
        let mut apart = self.apart();
        let _was = apart.running.remove(&digest);
        if ended == Ended::Unfit {
            let _new = apart.unfit.insert(digest);
        }
        drop(apart);
        self.compiled.notify_all();
    }

    fn apart(&self) -> MutexGuard<'_, Apart> {
        self.apart.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn kept(&self) -> MutexGuard<'_, Kept<Digest, Linked>> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn codes(&self) -> MutexGuard<'_, Kept<String, Module>> {
        self.codes.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// `body`, counting how deep its functions call each other. What is kept on
/// disk is named by it, not by `body`, so a release that counts otherwise
/// compiles it again.
fn counted(body: &[u8]) -> Result<Vec<u8>, wasmtime::Error> {
    depth::counted(body).map_err(wasmtime::Error::new)
}

/// The bytes of compiled code `image` spans.
fn bytes<T>(image: std::ops::Range<*const T>) -> usize {
    image.end.addr().saturating_sub(image.start.addr())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use oleaph_storage::{Digest, Readiness};

    use super::parted::Parted;
    use super::{Components, Kept, counted};
    use crate::limits::Limits;

    const GUEST: &[u8] = include_bytes!("../tests/guest.wasm");

    #[test]
    fn components_as_large_as_the_guest_are_kept_by_the_dozen() {
        let engine = wasmtime::Engine::new(&Limits::default().config()).unwrap();
        let components = Components::new(&engine).unwrap();
        let digest = |byte| Digest::new([byte; 20]);
        for byte in 0..12 {
            assert!(components.get(digest(byte), GUEST).is_ok(), "compiled");
        }
        let kept = (0..12)
            .filter(|&byte| components.get(digest(byte), b"gone").is_ok())
            .count();
        assert_eq!(kept, 12, "all kept");
    }

    #[test]
    fn components_past_the_bytes_kept_drop_those_used_longest_ago() {
        let engine = wasmtime::Engine::new(&Limits::default().config()).unwrap();
        let mut components = Components::new(&engine).unwrap();
        let digest = |byte| Digest::new([byte; 20]);
        assert!(components.get(digest(1), GUEST).is_ok(), "compiled");
        let one = components.kept().bytes;
        assert!(one > 0, "a compiled component has bytes");
        components.most = one * 3 - 1;
        assert!(components.get(digest(1), b"gone").is_ok(), "kept");
        assert!(components.get(digest(2), GUEST).is_ok(), "two kept");
        assert!(components.get(digest(1), b"gone").is_ok(), "one used again");
        assert!(components.get(digest(3), GUEST).is_ok(), "two dropped");
        assert_eq!(components.kept().bytes, one * 2, "the bytes of those kept");
        let kept = |byte| components.get(digest(byte), b"gone").is_ok();
        assert!(kept(1) && kept(3), "the ones used last are kept");
        assert!(!kept(2), "the one used longest ago is dropped");
    }

    #[test]
    fn a_component_larger_than_all_the_bytes_kept_is_kept_alone() {
        let engine = wasmtime::Engine::new(&Limits::default().config()).unwrap();
        let mut components = Components::new(&engine).unwrap();
        components.most = 1;
        let digest = |byte| Digest::new([byte; 20]);
        assert!(components.get(digest(1), GUEST).is_ok(), "compiled");
        assert!(components.get(digest(2), GUEST).is_ok(), "compiled");
        assert!(
            components.get(digest(2), b"gone").is_ok(),
            "the newest kept"
        );
        assert!(
            components.get(digest(1), b"gone").is_err(),
            "the other dropped"
        );
    }

    #[test]
    fn components_fill_the_bytes_kept_exactly_and_replace_their_own_bytes() {
        let digest = |byte| Digest::new([byte; 20]);
        let mut kept = Kept::default();
        kept.keep(&digest(1), 1, 3, 5);
        kept.keep(&digest(2), 2, 2, 5);
        assert_eq!(kept.bytes, 5, "exactly the bytes kept");
        assert_eq!(kept.get(&digest(1)), Some(1), "none dropped");
        kept.keep(&digest(2), 2, 1, 5);
        assert_eq!(kept.bytes, 4, "a component kept again replaces its bytes");
        kept.keep(&digest(3), 3, 2, 5);
        assert_eq!(kept.get(&digest(1)), None, "the one used longest ago");
        assert_eq!(kept.bytes, 3, "the bytes of those left");
    }

    #[test]
    fn components_that_part_alike_share_their_code() {
        let engine = wasmtime::Engine::new(&Limits::default().config()).unwrap();
        let components = Components::new(&engine).unwrap();
        let mut other = GUEST.to_vec();
        other.extend_from_slice(&[0, 5, 4]);
        other.extend_from_slice(b"note");
        let [one, two] = [GUEST, &other].map(|body| counted(body).unwrap());
        let one = Parted::of(&one).unwrap();
        let two = Parted::of(&two).unwrap();
        let first = components.code(&one).unwrap();
        assert!(
            wasmtime::Module::same(&first, &components.code(&two).unwrap()),
            "the code compiled once"
        );
        assert!(components.get(Digest::new([1; 20]), GUEST).is_ok());
        assert!(components.get(Digest::new([2; 20]), &other).is_ok());
        assert_eq!(components.codes().compiled.len(), 1, "one code kept");
        assert_eq!(
            components.codes().bytes,
            first.image_range().end.addr() - first.image_range().start.addr(),
            "its bytes counted once"
        );
    }

    #[test]
    fn a_component_prepared_apart_is_waited_on_then_kept() {
        let engine = wasmtime::Engine::new(&Limits::default().config()).unwrap();
        let components = Arc::new(Components::new(&engine).unwrap());
        let digest = Digest::new([40; 20]);
        assert_eq!(components.readiness(digest), None, "not told to");
        assert_eq!(
            components.prepare(digest, Arc::from(GUEST)),
            Readiness::Preparing
        );
        assert!(
            components.get(digest, b"not the body").is_ok(),
            "a call waits for the compilation under way, not compiling what it carries"
        );
        assert_eq!(
            components.prepare(digest, Arc::from(GUEST)),
            Readiness::Ready
        );
        assert_eq!(components.readiness(digest), Some(Readiness::Ready));
    }

    #[test]
    fn a_component_being_compiled_is_not_ready_yet() {
        let engine = wasmtime::Engine::new(&Limits::default().config()).unwrap();
        let components = Components::new(&engine).unwrap();
        let digest = Digest::new([42; 20]);
        let _new = components.apart().running.insert(digest);
        assert_eq!(components.readiness(digest), Some(Readiness::Preparing));
    }

    #[test]
    fn a_body_that_does_not_compile_is_unfit() {
        let engine = wasmtime::Engine::new(&Limits::default().config()).unwrap();
        let components = Arc::new(Components::new(&engine).unwrap());
        let digest = Digest::new([41; 20]);
        let bad: Arc<[u8]> = Arc::from(&b"not a component"[..]);
        assert_eq!(
            components.prepare(digest, Arc::clone(&bad)),
            Readiness::Preparing
        );
        assert!(components.get(digest, &bad).is_err(), "its calls fail");
        assert_eq!(components.prepare(digest, bad), Readiness::Unfit);
        assert_eq!(components.readiness(digest), Some(Readiness::Unfit));
    }
}
