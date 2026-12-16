//! Chunks a [`super::Ground`] compiled before. Lua 5.1 gives a function a
//! new environment with `setfenv`, so one compiled chunk serves every
//! call of its script, each in an environment of its own, and a script
//! run again is not read again.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use mlua::{Function, Table};
use oleaph_storage::Digest;

/// How many chunks a state keeps.
const MOST: usize = 256;

/// How much memory, all told, compiling the chunks a state keeps took.
const MOST_BYTES: usize = 4 << 20;

/// What a chunk was compiled from: a script's body or a library's code,
/// by its digest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Source {
    Script(Digest),
    Library(Digest),
}

/// A compiled chunk, and the memory compiling it took.
struct Kept {
    function: Function,
    cost: usize,
}

/// The chunks a state compiled, up to [`MOST`] of them and [`MOST_BYTES`].
#[derive(Default)]
pub(super) struct Compiled {
    kept: RefCell<HashMap<Source, Kept>>,
    bytes: Cell<usize>,
    /// What compiling the chunks reused since [`Compiled::begin`] took:
    /// memory a new state would allocate that this one did not.
    spared: Cell<usize>,
}

impl Compiled {
    /// Starts counting what reused chunks spare, for a script about to run.
    pub(super) fn begin(&self) {
        self.spared.set(0);
    }

    /// What compiling the chunks reused since [`Compiled::begin`] took.
    pub(super) const fn spared(&self) -> usize {
        self.spared.get()
    }

    /// The chunk of `source` in `env`: one kept, or else the one
    /// `compile` makes, which took `cost` of memory as it reports.
    pub(super) fn chunk(
        &self,
        source: Source,
        env: Table,
        compile: impl FnOnce(Table) -> mlua::Result<(Function, usize)>,
    ) -> mlua::Result<Function> {
        if let Some(kept) = self.kept.borrow().get(&source) {
            let _set = kept.function.set_environment(env)?;
            self.spared.set(self.spared.get().saturating_add(kept.cost));
            return Ok(kept.function.clone());
        }
        let (function, cost) = compile(env)?;
        self.keep(source, function.clone(), cost);
        Ok(function)
    }

    /// Keeps `function`, first letting every kept chunk go when it would
    /// pass the bounds.
    fn keep(&self, source: Source, function: Function, cost: usize) {
        if cost > MOST_BYTES {
            return;
        }
        let mut kept = self.kept.borrow_mut();
        let bytes = self.bytes.get().saturating_add(cost);
        if kept.len() >= MOST || bytes > MOST_BYTES {
            kept.clear();
            self.bytes.set(cost);
        } else {
            self.bytes.set(bytes);
        }
        let _before = kept.insert(source, Kept { function, cost });
    }
}

#[cfg(test)]
mod tests;
