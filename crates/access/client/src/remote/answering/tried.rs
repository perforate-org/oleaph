//! What a call of an app runs with where a leader tries it, and what it came to.

use oleaph_shard::{Reading, Source};
use oleaph_storage::{Call, Kept, KvStateOn, LogEntry, Medium, Outcome, Touches, Wanted};

use super::beside::Beside;

/// What a call that was tried came to.
pub(in crate::remote) enum Tried {
    /// It writes nothing, and came to this.
    Came(Outcome),
    /// It would write, or may, and touched this.
    Writes(Touches),
    /// It awaits the answers to these, and touched this.
    Awaits(Box<Wanted>, Touches),
}

impl Tried {
    /// The same, of a call that the shard does not hold all of: what it came to
    /// is not to be told.
    pub(super) fn unfit(self) -> Self {
        match self {
            Self::Came(_) => Self::Writes(Touches::default()),
            tried @ (Self::Writes(_) | Self::Awaits(..)) => tried,
        }
    }

    /// What a call that stopped for `wanted` on `kv` came to.
    pub(super) fn awaits<M: Medium>(kv: &KvStateOn<M>, wanted: &Wanted, touches: &Touches) -> Self {
        let wanted = wanted.clone().to(kv.destinations().clone());
        Self::Awaits(Box::new(wanted), touches.clone())
    }
}

/// What a call that `state` answers runs with, of what it keeps for `call`: a
/// call that only reads may burn more than one that writes, but not where the
/// shard's writes wait for it. One that only reads may search the index of `beside`.
pub(super) fn answering<M>(
    state: Reading<'_, M>,
    beside: &Beside,
    kept: Kept,
    call: &Call,
) -> Kept {
    let kept = match state.source() {
        Source::Copy => {
            let whose = call.whose(state.shard().space().get());
            kept.answering(call.access(), whose)
        }
        Source::State | _ => kept,
    };
    kept.searching(beside.index())
}

/// Logs `logged`, what `call` leaves when `state` answers it.
pub(super) fn logs<M>(state: Reading<'_, M>, call: &Call, logged: Option<LogEntry>) {
    if let (Some(app), Some(entry)) = (call.app_name(), logged) {
        let on = (state.shard().space(), state.shard().id().get());
        oleaph_storage::log(on, (call.place(), app), entry);
    }
}
