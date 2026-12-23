//! Compiles components, on some of the machine's cores, unless they are
//! kept on disk.

use std::path::PathBuf;
use std::sync::OnceLock;

use rayon::{ThreadPool, ThreadPoolBuilder};
use wasmtime::component::Component;
use wasmtime::{Engine, Module};

use super::cache::{Cache, Named};

/// Compiles for an engine, on threads of its own.
///
/// The engine compiles a component's functions side by side, on as many
/// threads as it is given. A JS engine takes it 20 s of one core, so it
/// is given several; but a node compiles while its shards serve, and on
/// every core at once their writes ran at 40% of their rate. On half of
/// them they ran within 10% of what they do while one core compiles.
pub(super) struct Compiler {
    engine: Engine,
    threads: ThreadPool,
    /// Where what it compiled is kept on disk, once given.
    cache: OnceLock<Cache>,
}

impl Compiler {
    /// Compiles for `engine` on half of the cores the process may use.
    ///
    /// # Errors
    ///
    /// When the process may start no more threads.
    pub(super) fn new(engine: &Engine) -> Result<Self, wasmtime::Error> {
        let cores = std::thread::available_parallelism().map_or(1, usize::from);
        let threads = ThreadPoolBuilder::new()
            .num_threads(half(cores))
            .thread_name(|index| format!("oleaph-compile-{index}"))
            .build()
            .map_err(wasmtime::Error::new)?;
        Ok(Self {
            engine: engine.clone(),
            threads,
            cache: OnceLock::new(),
        })
    }

    /// Keeps what it compiles in `dir` from now on, and reads it back
    /// from there: unless it keeps it somewhere already.
    pub(super) fn keep_in(&self, dir: PathBuf) {
        let _kept = self.cache.set(Cache::new(dir, &self.engine));
    }

    /// The core module `named`, compiled from `body` unless kept on disk.
    pub(super) fn module(&self, named: Named<'_>, body: &[u8]) -> Result<Module, wasmtime::Error> {
        let cache = self.cache.get();
        if let Some(module) = cache.and_then(|cache| cache.code(&self.engine, named)) {
            return Ok(module);
        }
        let module = self.threads.install(|| Module::new(&self.engine, body))?;
        if let Some(cache) = cache {
            cache.keep_code(named, &module);
        }
        Ok(module)
    }

    /// The component `named`, compiled from `body` unless kept on disk.
    pub(super) fn component(
        &self,
        named: Named<'_>,
        body: &[u8],
    ) -> Result<Component, wasmtime::Error> {
        let cache = self.cache.get();
        if let Some(component) = cache.and_then(|cache| cache.component(&self.engine, named)) {
            return Ok(component);
        }
        let component = self
            .threads
            .install(|| Component::new(&self.engine, body))?;
        if let Some(cache) = cache {
            cache.keep_component(named, &component);
        }
        Ok(component)
    }
}

/// Half of `cores`, and at least one.
fn half(cores: usize) -> usize {
    cores.div_euclid(2).max(1)
}

#[cfg(test)]
mod tests {
    use super::{Compiler, half};
    use crate::limits::Limits;

    #[test]
    fn it_compiles_on_half_of_the_cores_and_at_least_one() {
        assert_eq!([1, 2, 3, 4, 16].map(half), [1, 1, 1, 2, 8]);
        let engine = wasmtime::Engine::new(&Limits::default().config()).unwrap();
        let cores = std::thread::available_parallelism().unwrap().get();
        let compiler = Compiler::new(&engine).unwrap();
        assert_eq!(compiler.threads.current_num_threads(), half(cores));
    }
}
