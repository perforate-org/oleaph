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
use std::sync::atomic::{AtomicU64, Ordering};

use oleaph_hands::Turns;
use oleaph_storage::{Call, End, Left, Tried};

use crate::order::IngressId;
use crate::replica::rules::calls::HEIGHT_FUEL;

/// The calls that need not wait for the longest row of those that do, for
/// each thread it is worth waking for them: to wake one takes about as long as
/// a call or two run.
const FEW: usize = 32;

/// The same for calls of a height that is yet to come, if it is worth waking
/// more than one: nobody waits for those to wake.
const FEW_LATER: usize = 4;

/// Who waits for calls to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::replica::ledger) enum Hurry {
    /// The height they are of.
    Now,
    /// Nobody yet: they run in threads beside the one that applies the height
    /// before theirs.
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
                let hands = beside.checked_div(FEW_LATER).filter(|hands| *hands > 1)?;
                NonZeroUsize::new(hands.min(most.get().saturating_sub(1)))
            }
        }
    }
}

/// Calls that ran before their turn, by the ingress each came in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Tries {
    tried: BTreeMap<IngressId, Tried>,
    /// What they wrote.
    left: Left,
}

impl Tries {
    /// Takes out the one that ingress `id` carries.
    pub(in crate::replica::ledger) fn take(&mut self, id: IngressId) -> Option<Tried> {
        self.tried.remove(&id)
    }

    /// Whether the one that ingress `id` carries ran.
    pub(in crate::replica::ledger) fn holds(&self, id: IngressId) -> bool {
        self.tried.contains_key(&id)
    }

    /// What they wrote.
    pub(in crate::replica::ledger) fn left(&self) -> Left {
        self.left.clone()
    }

    /// None yet, after those of `earlier`, as they left the keys.
    pub(in crate::replica::ledger) fn after(earlier: &Self) -> Self {
        Self::default().leaving(earlier.left())
    }

    /// The same, which wrote what is `left`.
    pub(in crate::replica::ledger) fn leaving(self, left: Left) -> Self {
        Self { left, ..self }
    }

    /// These and `others`, which ran after them.
    pub(in crate::replica::ledger) fn join(mut self, others: Self) -> Self {
        self.tried.extend(others.tried);
        self.left = self.left.then(others.left);
        self
    }

    /// Runs `calls`, those of a height, in up to `hands` threads, each by its
    /// place with `run`, if they are enough to wake any for: `None` is one
    /// that is to run in its turn alone. One that declares keys that a call
    /// before it does too waits for that, as it is likely to read what that
    /// writes.
    pub(in crate::replica::ledger) fn of(
        calls: &[(IngressId, &Call)],
        (most, hurry): (NonZeroUsize, Hurry),
        run: impl Fn(usize) -> Option<Tried> + Sync,
    ) -> Self {
        let turns = turns(calls.iter().map(|(_, call)| *call));
        let Some(hands) = hurry.hands(most, turns.beside()) else {
            return Self::default();
        };
        let burned = AtomicU64::new(0);
        let tried = turns.run(hands, |place| {
            // As far as the calls of a height may burn.
            if burned.load(Ordering::Relaxed) >= HEIGHT_FUEL {
                return None;
            }
            let tried = run(place)?;
            let _before = burned.fetch_add(tried.burned(), Ordering::Relaxed);
            Some(tried)
        });
        let tried = calls.iter().zip(tried);
        let tried = tried.filter_map(|((id, _), tried)| Some((*id, tried?)));
        Self {
            tried: tried.collect(),
            left: Left::default(),
        }
    }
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
