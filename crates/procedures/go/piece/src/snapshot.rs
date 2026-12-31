//! The app as it stands once `main` has run.

use std::collections::BTreeMap;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use wasmtime_wizer::{InstanceState, SnapshotVal, ValType, Wizer};

use crate::Failure;

/// What the app exports to have its `main` run.
const INIT: &str = "oleaph_init";

/// `core`, exporting its memory and globals.
pub(crate) fn instrumented(core: &[u8]) -> Result<Vec<u8>, Failure> {
    let wizer = wizer();
    let (_, instrumented) = wizer.instrument(core).map_err(failed)?;
    Ok(instrumented)
}

/// `core`, holding `state` from the start.
pub(crate) fn kept(core: &[u8], mut state: State) -> Result<Vec<u8>, Failure> {
    let wizer = wizer();
    let (context, _) = wizer.instrument(core).map_err(failed)?;
    let snapshot = pin!(wizer.snapshot(&context, &mut state));
    match snapshot.poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(kept) => kept.map_err(failed),
        Poll::Pending => Err(Failure::State("it is waited for")),
    }
}

fn wizer() -> Wizer {
    let mut wizer = Wizer::new();
    let _named = wizer.init_func(INIT);
    wizer
}

fn failed(why: impl std::fmt::Debug) -> Failure {
    Failure::Wizer(format!("{why:?}"))
}

/// The memory and the globals of an app that ran.
pub(crate) struct State {
    memory: Vec<u8>,
    globals: BTreeMap<String, u64>,
}

impl State {
    /// `memory`, and `globals` as lines of a name and the bits of a value.
    pub(crate) fn read(memory: Vec<u8>, globals: &str) -> Result<Self, Failure> {
        let globals = globals
            .lines()
            .map(|line| {
                let (name, value) = line.split_once(' ')?;
                Some((name.to_owned(), value.parse().ok()?))
            })
            .collect::<Option<_>>()
            .ok_or(Failure::State("a line of its globals"))?;
        Ok(Self { memory, globals })
    }
}

impl InstanceState for State {
    async fn global_get(&mut self, name: &str, ty: ValType) -> SnapshotVal {
        // Wizer asks for the globals it had exported, each of which was read.
        let bits = self.globals.get(name).copied().unwrap_or_default();
        let [low, _] =
            [bits, bits >> 32].map(|half| u32::try_from(half & 0xffff_ffff).unwrap_or(0));
        match ty {
            ValType::I32 => SnapshotVal::I32(low.cast_signed()),
            ValType::F32 => SnapshotVal::F32(low),
            ValType::F64 => SnapshotVal::F64(bits),
            // Go has no globals of the other types.
            _ => SnapshotVal::I64(bits.cast_signed()),
        }
    }

    async fn memory_contents(&mut self, _: &str, contents: impl FnOnce(&[u8]) + Send) {
        contents(&self.memory);
    }
}
