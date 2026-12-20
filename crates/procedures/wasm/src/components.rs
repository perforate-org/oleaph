//! Components compiled once, kept by their digest.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use oleaph_storage::Digest;
use wasmtime::Engine;
use wasmtime::component::{Component, HasSelf, Linker};

use wasmtime_wasi_http::p2::bindings::ProxyPre;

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

/// A component linked to the host as each world it may be: of
/// procedures, and of an HTTP handler.
#[derive(Clone)]
pub(crate) struct Linked {
    procedures: Option<ProceduresPre<Host>>,
    web: Option<ProxyPre<Visitor>>,
}

impl Linked {
    /// Its procedures, if it exports them.
    pub(crate) const fn procedures(&self) -> Option<&ProceduresPre<Host>> {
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
        }
    }

    /// The component of `digest`, compiled from `body` unless kept.
    ///
    /// # Errors
    ///
    /// When `body` is not a component of either world.
    pub(crate) fn get(&self, digest: Digest, body: &[u8]) -> Result<Linked, wasmtime::Error> {
        let found = self.kept().get(digest);
        if let Some(kept) = found {
            return Ok(kept);
        }
        let component = Component::new(&self.engine, body)?;
        let image = component.image_range();
        let bytes = image.end.addr().saturating_sub(image.start.addr());
        let procedures = self
            .linker
            .instantiate_pre(&component)
            .and_then(ProceduresPre::new);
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

    fn kept(&self) -> std::sync::MutexGuard<'_, Kept<Linked>> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_storage::Digest;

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
}
