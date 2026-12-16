//! Components compiled once, kept by their digest.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use oleaph_storage::Digest;
use wasmtime::Engine;
use wasmtime::component::{Component, HasSelf, Linker};

use crate::host::{Host, Procedures, ProceduresPre};

/// How many compiled components it keeps: one more drops one of them.
/// Tests keep two, to see one dropped.
const KEPT: usize = if cfg!(test) { 2 } else { 64 };

/// The components calls ran, compiled and linked to the host.
pub(crate) struct Components {
    engine: Engine,
    linker: Linker<Host>,
    kept: Mutex<HashMap<Digest, ProceduresPre<Host>>>,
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
            kept: Mutex::new(HashMap::new()),
        }
    }

    /// The component of `digest`, compiled from `body` unless kept.
    ///
    /// # Errors
    ///
    /// When `body` is not a component of the world.
    pub(crate) fn get(
        &self,
        digest: Digest,
        body: &[u8],
    ) -> Result<ProceduresPre<Host>, wasmtime::Error> {
        let found = self.kept().get(&digest).cloned();
        if let Some(kept) = found {
            return Ok(kept);
        }
        let component = Component::new(&self.engine, body)?;
        let procedures = ProceduresPre::new(self.linker.instantiate_pre(&component)?)?;
        self.keep(digest, procedures.clone());
        Ok(procedures)
    }

    /// Keeps `procedures` as the component of `digest`, dropping another
    /// when it keeps as many as it may.
    fn keep(&self, digest: Digest, procedures: ProceduresPre<Host>) {
        let mut kept = self.kept();
        if kept.len() >= KEPT
            && let Some(dropped) = kept.keys().next().copied()
        {
            let _dropped = kept.remove(&dropped);
        }
        let _replaced = kept.insert(digest, procedures);
    }

    fn kept(&self) -> std::sync::MutexGuard<'_, HashMap<Digest, ProceduresPre<Host>>> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_storage::Digest;

    use super::Components;
    use crate::limits::Limits;

    const GUEST: &[u8] = include_bytes!("../tests/guest.wasm");

    #[test]
    fn a_component_is_compiled_once_and_dropped_when_too_many_are_kept() {
        let engine = wasmtime::Engine::new(&Limits::default().config()).unwrap();
        let components = Components::new(&engine);
        let digest = |byte| Digest::new([byte; 20]);
        assert!(components.get(digest(1), GUEST).is_ok(), "compiled");
        assert!(components.get(digest(1), b"gone").is_ok(), "kept");
        assert!(components.get(digest(2), GUEST).is_ok(), "two kept");
        assert!(components.get(digest(3), GUEST).is_ok(), "one dropped");
        let kept = [1, 2, 3]
            .into_iter()
            .filter(|&byte| components.get(digest(byte), b"gone").is_ok())
            .count();
        assert_eq!(kept, 2, "as many as it may keep");
    }
}
