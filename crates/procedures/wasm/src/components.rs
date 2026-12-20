//! Components compiled once, kept by their digest.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};

use oleaph_storage::{Digest, Readiness};
use wasmtime::Engine;
use wasmtime::component::{Component, HasSelf, Linker};

use wasmtime_wasi_http::p2::bindings::ProxyPre;

use crate::cache::Cache;
use crate::host::{Host, Procedures, ProceduresPre};
use crate::web::{self, Visitor};

/// How many bytes of compiled code it keeps: a component past them drops
/// those used longest ago.
const KEPT: usize = 256 << 20;

/// A compiled component, its size in bytes and when it was last used.
struct Compiled<T> {
    procedures: T,
    bytes: usize,
    used: u64,
}

/// The components kept, their bytes in all and a count of their uses.
struct Kept<T> {
    compiled: HashMap<Digest, Compiled<T>>,
    bytes: usize,
    uses: u64,
}

impl<T> Default for Kept<T> {
    fn default() -> Self {
        Self {
            compiled: HashMap::new(),
            bytes: 0,
            uses: 0,
        }
    }
}

impl<T: Clone> Kept<T> {
    /// The component of `digest`, now used last.
    fn get(&mut self, digest: Digest) -> Option<T> {
        self.uses = self.uses.saturating_add(1);
        let uses = self.uses;
        self.compiled.get_mut(&digest).map(|compiled| {
            compiled.used = uses;
            compiled.procedures.clone()
        })
    }

    /// Keeps `procedures` of `bytes` as the component of `digest`, dropping
    /// those used longest ago until all fit in `most` bytes. The newest
    /// stays even when it alone is larger.
    fn keep(&mut self, digest: Digest, procedures: T, bytes: usize, most: usize) {
        self.uses = self.uses.saturating_add(1);
        let compiled = Compiled {
            procedures,
            bytes,
            used: self.uses,
        };
        if let Some(replaced) = self.compiled.insert(digest, compiled) {
            self.bytes = self.bytes.saturating_sub(replaced.bytes);
        }
        self.bytes = self.bytes.saturating_add(bytes);
        while self.bytes > most {
            let oldest = self
                .compiled
                .iter()
                .filter(|&(&kept, _)| kept != digest)
                .min_by_key(|&(_, other)| other.used)
                .map(|(&kept, _)| kept);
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
    procedures: Option<Procedural>,
    web: Option<ProxyPre<Visitor>>,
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
    pub(crate) const fn procedures(&self) -> Option<&Procedural> {
        self.procedures.as_ref()
    }

    /// Its HTTP handler, if it exports one.
    pub(crate) const fn web(&self) -> Option<&ProxyPre<Visitor>> {
        self.web.as_ref()
    }
}

/// The components calls ran, compiled and linked to the host.
pub(crate) struct Components {
    engine: Engine,
    linker: Linker<Host>,
    visitors: Linker<Visitor>,
    kept: Mutex<Kept<Linked>>,
    most: usize,
    /// The components compiled apart from any call, by digest.
    apart: Mutex<Apart>,
    /// Woken as each of them is done.
    compiled: Condvar,
    /// Where compiled components are kept on disk, once given.
    cache: OnceLock<Cache>,
}

impl Components {
    /// None yet, to be compiled by `engine`.
    pub(crate) fn new(engine: &Engine) -> Self {
        let mut linker = Linker::new(engine);
        // Adding the world's imports to an empty linker defines each once.
        let defined = Procedures::add_to_linker::<Host, HasSelf<Host>>(&mut linker, |host| host);
        debug_assert!(defined.is_ok(), "the world's imports are defined once");
        Self {
            engine: engine.clone(),
            linker,
            visitors: web::linker(engine),
            kept: Mutex::new(Kept::default()),
            most: KEPT,
            apart: Mutex::default(),
            compiled: Condvar::new(),
            cache: OnceLock::new(),
        }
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
        let found = self.kept().get(digest);
        if let Some(kept) = found {
            return Ok(kept);
        }
        self.compile(digest, body)
    }

    /// Keeps the components it compiles in `dir` from now on, and reads
    /// them back from there: unless it keeps them somewhere already.
    pub(crate) fn keep_in(&self, dir: std::path::PathBuf) {
        let _kept = self.cache.set(Cache::new(dir, &self.engine));
    }

    /// Starts to compile `body`, of `digest`, on a thread of its own,
    /// unless it is kept or compiled apart already: how ready it is.
    pub(crate) fn prepare(self: &Arc<Self>, digest: Digest, body: Arc<[u8]>) -> Readiness {
        if self.kept().get(digest).is_some() {
            return Readiness::Ready;
        }
        let mut apart = self.apart();
        if apart.running.contains(&digest) {
            return Readiness::Preparing;
        }
        if apart.unfit.contains(&digest) {
            return Readiness::Unfit;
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

    /// `body`, of `digest`, compiled, linked and kept.
    fn compile(&self, digest: Digest, body: &[u8]) -> Result<Linked, wasmtime::Error> {
        let cache = self.cache.get();
        let kept = cache.and_then(|cache| cache.load(&self.engine, digest));
        let component = if let Some(component) = kept {
            component
        } else {
            let component = Component::new(&self.engine, body)?;
            if let Some(cache) = cache {
                cache.store(digest, &component);
            }
            component
        };
        let image = component.image_range();
        let bytes = image.end.addr().saturating_sub(image.start.addr());
        let procedures = self
            .linker
            .instantiate_pre(&component)
            .and_then(ProceduresPre::new)
            .map(Procedural::Plain)
            .or_else(|_| {
                self.visitors
                    .instantiate_pre(&component)
                    .and_then(ProceduresPre::new)
                    .map(Procedural::Visited)
            });
        let web = self
            .visitors
            .instantiate_pre(&component)
            .and_then(ProxyPre::new);
        let linked = match (procedures, web) {
            (Err(error), Err(_)) => return Err(error),
            (procedures, web) => Linked {
                procedures: procedures.ok(),
                web: web.ok(),
            },
        };
        self.kept().keep(digest, linked.clone(), bytes, self.most);
        Ok(linked)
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

    fn kept(&self) -> MutexGuard<'_, Kept<Linked>> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use oleaph_storage::{Digest, Readiness};

    use super::{Components, Kept};
    use crate::limits::Limits;

    const GUEST: &[u8] = include_bytes!("../tests/guest.wasm");

    #[test]
    fn components_as_large_as_the_guest_are_kept_by_the_dozen() {
        let engine = wasmtime::Engine::new(&Limits::default().config()).unwrap();
        let components = Components::new(&engine);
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
        let mut components = Components::new(&engine);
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
        let mut components = Components::new(&engine);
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
        kept.keep(digest(1), 1, 3, 5);
        kept.keep(digest(2), 2, 2, 5);
        assert_eq!(kept.bytes, 5, "exactly the bytes kept");
        assert_eq!(kept.get(digest(1)), Some(1), "none dropped");
        kept.keep(digest(2), 2, 1, 5);
        assert_eq!(kept.bytes, 4, "a component kept again replaces its bytes");
        kept.keep(digest(3), 3, 2, 5);
        assert_eq!(kept.get(digest(1)), None, "the one used longest ago");
        assert_eq!(kept.bytes, 3, "the bytes of those left");
    }

    #[test]
    fn a_component_prepared_apart_is_waited_on_then_kept() {
        let engine = wasmtime::Engine::new(&Limits::default().config()).unwrap();
        let components = Arc::new(Components::new(&engine));
        let digest = Digest::new([40; 20]);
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
    }

    #[test]
    fn a_body_that_does_not_compile_is_unfit() {
        let engine = wasmtime::Engine::new(&Limits::default().config()).unwrap();
        let components = Arc::new(Components::new(&engine));
        let digest = Digest::new([41; 20]);
        let bad: Arc<[u8]> = Arc::from(&b"not a component"[..]);
        assert_eq!(
            components.prepare(digest, Arc::clone(&bad)),
            Readiness::Preparing
        );
        assert!(components.get(digest, &bad).is_err(), "its calls fail");
        assert_eq!(components.prepare(digest, bad), Readiness::Unfit);
    }
}
