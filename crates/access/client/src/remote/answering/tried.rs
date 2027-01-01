//! What a call of an app runs with where a leader tries it, and what it came to.

pub(in crate::remote) mod stopped;
pub(super) mod writers;

use oleaph_shard::{Reading, Source};
use oleaph_storage::{
    Call, Destinations, Kept, KvStateOn, LogEntry, Medium, Outcome, Touches, Wanted,
};

use self::stopped::Stopped;
use super::beside::Beside;
use crate::remote::Reply;

/// What a call that was tried came to.
pub(in crate::remote) enum Tried {
    /// It writes nothing, and came to this.
    Came(Outcome),
    /// It would write, or may, and touched this.
    Writes(Touches),
    /// It awaits an answer, and touched this.
    Awaits(Awaited, Touches),
}

/// The requests whose answers a call awaits, and where its app may send them.
pub(in crate::remote) struct Awaited {
    wanted: Box<Wanted>,
    places: Destinations,
}

impl Awaited {
    /// Whether none of them does more than read: those may be sent for
    /// nothing.
    pub(super) fn only_reads(&self) -> bool {
        let mut requests = self.wanted.requests();
        requests.all(|(_, _, request)| request.method().only_reads())
    }

    /// What whoever made the call is told.
    pub(super) fn told(self) -> Reply {
        Reply::Stopped(Stopped::Wants(self.wanted, self.places))
    }
}

impl Tried {
    /// The same, of a call that the shard does not hold all of: what it came to
    /// is not to be told, and what it awaits not to be sent. It did not find what
    /// lies elsewhere.
    pub(super) fn unfit(self) -> Self {
        match self {
            Self::Came(_) | Self::Awaits(..) => Self::Writes(Touches::default()),
            writes @ Self::Writes(_) => writes,
        }
    }

    /// What a call that stopped for `wanted` on `kv` came to.
    pub(super) fn awaits<M: Medium>(kv: &KvStateOn<M>, wanted: &Wanted, touches: &Touches) -> Self {
        let awaited = Awaited {
            wanted: Box::new(wanted.clone()),
            places: kv.destinations().clone(),
        };
        Self::Awaits(awaited, touches.clone())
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
