//! Compiles components, on some of the machine's cores.

use rayon::{ThreadPool, ThreadPoolBuilder};
use wasmtime::component::Component;
use wasmtime::{Engine, Module};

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
        })
    }

    /// What it compiles for.
    pub(super) const fn engine(&self) -> &Engine {
        &self.engine
    }

    /// The core module `body`, compiled.
    pub(super) fn module(&self, body: &[u8]) -> Result<Module, wasmtime::Error> {
        self.threads.install(|| Module::new(&self.engine, body))
    }

    /// The component `body`, compiled.
    pub(super) fn component(&self, body: &[u8]) -> Result<Component, wasmtime::Error> {
        self.threads.install(|| Component::new(&self.engine, body))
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
