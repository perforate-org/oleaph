//! The calls of a height that run before their turn.
//!
//! Commands apply one after another, and most of what a call of an app takes
//! is to run it. So a height that holds several calls first runs them side by
//! side, on the state as the height finds it, and notes what each read. In
//! its turn, a call that would read the same comes to what it came to, and
//! only that is written ([`Tried`]).
//!
//! Which calls run so, and in how many threads, shows nowhere: it differs
//! from member to member.

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use oleaph_hands::Turns;
use oleaph_storage::{Call, End, Left, Tried};

use super::running::{Board, Running};
use crate::order::IngressId;
use crate::replica::rules::calls::HEIGHT_FUEL;

/// The calls that need not wait for the longest row of those that do, for
/// each thread it is worth waking for them: to wake one takes about as long as
/// a call or two run.
const FEW: usize = 32;

/// The same for calls of a height that is yet to come: nobody waits for those
/// to wake.
const FEW_LATER: usize = 4;

/// Who waits for calls to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Hurry {
    /// The height they are of.
    Now,
    /// Nobody yet: they run in threads beside the one that applies the height
    /// before theirs. Those of the height after find what they wrote, so they
    /// run however few they are.
    Later,
}

impl Hurry {
    /// In how many threads to run calls of which `beside` need not wait for
    /// the longest row of the others: `None` is in their turn alone.
    fn hands(self, most: NonZeroUsize, beside: usize) -> Option<NonZeroUsize> {
        match self {
            Self::Now => {
                let others = NonZeroUsize::new(beside.checked_div(FEW)?)?;
                Some(most.min(others.saturating_add(1)))
            }
            Self::Later => {
                let hands = beside.checked_div(FEW_LATER)?.max(1);
                NonZeroUsize::new(hands.min(most.get().saturating_sub(1)))
            }
        }
    }
}

/// Calls that run before their turn, by the ingress each came in.
#[derive(Debug, Clone, Default)]
pub(crate) struct Tries {
    /// Those that ran.
    tried: BTreeMap<IngressId, Tried>,
    /// What those wrote.
    left: Left,
    /// Those that may still run.
    running: Option<Arc<Running>>,
}

/// Always alike: which calls ran is not of the state.
impl PartialEq for Tries {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl Eq for Tries {}

impl Tries {
    /// Those that `ran`, which `left` this.
    pub(super) fn ran(ran: Board, left: Left) -> Self {
        Self {
            tried: ran.into_tried(),
            left,
            running: None,
        }
    }

    /// Those that `run` runs in other threads, after `earlier` ones, on what
    /// these leave, which it is given: it tells the board beside that of each,
    /// and gives what its own leave.
    pub(super) fn running(
        earlier: &Self,
        run: impl FnOnce(Left, &Board) -> Left + Send + 'static,
    ) -> Self {
        let before = (earlier.running.as_deref(), earlier.left.clone());
        Self {
            running: Some(Arc::new(Running::start(before, run))),
            ..Self::default()
        }
    }

    /// Whether they are those that run in other threads: then none of their
    /// height is to run but by them, or in its turn.
    pub(in crate::replica::ledger) const fn are_running(&self) -> bool {
        self.running.is_some()
    }

    /// Whether the one that ingress `id` carries is yet to run.
    pub(super) fn awaits(&self, id: IngressId) -> bool {
        self.running.as_ref().is_some_and(|own| own.awaits(id))
    }

    /// Takes out the one that ingress `id` carries, once it ran if it is to.
    pub(in crate::replica::ledger) fn take(&mut self, id: IngressId) -> Option<Tried> {
        let tried = self.tried.remove(&id);
        tried.or_else(|| self.running.as_ref()?.take(id))
    }

    /// Puts back `tried`, the one that ingress `id` carries.
    pub(super) fn put(&mut self, id: IngressId, tried: Tried) {
        let _none = self.tried.insert(id, tried);
    }
}

/// Runs `calls`, those of a height, in up to `most` threads, each by its place
/// with `run`, if they are enough to wake any for, and tells `board` of each:
/// `None` is one that is to run in its turn alone. One that declares keys that
/// a call before it does too waits for that, as it is likely to read what that
/// writes.
pub(super) fn run_calls(
    calls: &[(IngressId, &Call)],
    (most, hurry): (NonZeroUsize, Hurry),
    board: &Board,
    run: impl Fn(usize) -> Option<Tried> + Sync,
) {
    let turns = turns(calls.iter().map(|(_, call)| *call));
    let Some(hands) = hurry.hands(most, turns.beside()) else {
        return;
    };
    board.awaits(calls.iter().map(|(id, _)| *id));
    let burned = AtomicU64::new(0);
    let _ran = turns.run(hands, |place| {
        let (id, _) = calls.get(place)?;
        // As far as the calls of a height may burn.
        let goes_on = burned.load(Ordering::Relaxed) < HEIGHT_FUEL && board.goes_on();
        let tried = goes_on.then(|| run(place)).flatten();
        let fuel = tried.as_ref().map(Tried::burned);
        board.learn(*id, tried);
        let _before = burned.fetch_add(fuel?, Ordering::Relaxed);
        Some(())
    });
}

/// Which of `calls` wait for which: those that declare keys of the same
/// [zone](zones).
fn turns<'c>(calls: impl Iterator<Item = &'c Call>) -> Turns {
    let mut last: BTreeMap<usize, usize> = BTreeMap::new();
    let mut turns = Turns::default();
    for own in zones(calls) {
        let earlier = own.iter().filter_map(|zone| last.get(zone).copied());
        let place = turns.add(earlier);
        last.extend(own.into_iter().map(|zone| (zone, place)));
    }
    turns
}

/// The zones of the keys that each of `calls` declares, by number: a zone is
/// what the keys that some of them declare cover without a gap.
fn zones<'c>(calls: impl Iterator<Item = &'c Call>) -> Vec<BTreeSet<usize>> {
    let mut zones: Vec<BTreeSet<usize>> = Vec::new();
    let mut spans = Vec::new();
    for (place, call) in calls.enumerate() {
        spans.extend(call.spans().map(|span| (span, place)));
        zones.push(BTreeSet::new());
    }
    spans.sort_unstable_by(|(one, _), (other, _)| one.start().cmp(other.start()));
    let mut zone = 0_usize;
    let mut past: Option<&End> = None;
    for (span, place) in &spans {
        let within = past.filter(|past| past.is_after(span.start()));
        if within.is_none() {
            zone = zone.saturating_add(1);
        }
        past = Some(within.map_or_else(|| span.end(), |within| farther(within, span.end())));
        if let Some(own) = zones.get_mut(*place) {
            let _new = own.insert(zone);
        }
    }
    zones
}

/// The one of two ends that comes later.
fn farther<'e>(one: &'e End, other: &'e End) -> &'e End {
    if matches!(other, End::Before(there) if one.is_after(there)) {
        one
    } else {
        other
    }
}

#[cfg(test)]
mod tests;
