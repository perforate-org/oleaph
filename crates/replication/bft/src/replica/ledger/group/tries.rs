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
use oleaph_storage::{Call, End, Tried};

use crate::order::{Docket, IngressId, Order};
use crate::replica::imports::moment;
use crate::replica::ledger::Ledger;
use crate::replica::rules::Commands;
use crate::replica::rules::calls::HEIGHT_FUEL;
use crate::view::Time;

/// The calls that need not wait for the longest row of those that do, for
/// each thread it is worth waking for them: to wake one takes about as long as
/// a call or two run.
const FEW: usize = 32;

/// Calls that ran before their turn, by the ingress each came in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(in crate::replica::ledger) struct Tries(BTreeMap<IngressId, Tried>);

impl Tries {
    /// Takes out the one that ingress `id` carries.
    pub(in crate::replica::ledger) fn take(&mut self, id: IngressId) -> Option<Tried> {
        self.0.remove(&id)
    }

    /// Runs `calls`, those of a height, in up to `hands` threads, each by its
    /// place with `run`, if they are enough to wake any for: `None` is one
    /// that is to run in its turn alone. One that declares keys that a call
    /// before it does too waits for that, as it is likely to read what that
    /// writes.
    pub(in crate::replica::ledger) fn of(
        calls: &[(IngressId, &Call)],
        hands: NonZeroUsize,
        run: impl Fn(usize) -> Option<Tried> + Sync,
    ) -> Self {
        let turns = turns(calls.iter().map(|(_, call)| *call));
        let others = turns.beside().checked_div(FEW).unwrap_or(0);
        if others == 0 {
            return Self::default();
        }
        let hands = hands.min(NonZeroUsize::MIN.saturating_add(others));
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
        Self(tried.collect())
    }
}

/// What runs calls before their turn.
pub(in crate::replica::ledger) trait Foretries {
    /// Runs the calls that `dockets`, those of a height in a block made at
    /// `time`, ask of apps, before their turn: nothing changes.
    fn try_calls(&self, dockets: &[&Docket], time: Time) -> Tries;
}

impl Foretries for Ledger {
    fn try_calls(&self, dockets: &[&Docket], time: Time) -> Tries {
        if self.hands == NonZeroUsize::MIN || self.commands != Commands::KeyValue {
            return Tries::default();
        }
        let gists = dockets.iter().filter_map(|docket| {
            let gist = docket.read(&self.callers).ok()?;
            matches!(**gist, Order::Command(_) | Order::Batch(_)).then_some(gist)
        });
        let gists: Vec<_> = gists.collect();
        let spoken = gists.iter().filter_map(|gist| {
            let spoken = gist.spoken((self.state.shard(), &self.callers), time, &self.trust);
            spoken.ok()
        });
        let asks: Vec<_> = spoken
            .flatten()
            .filter_map(|(ingress, asked)| Some((ingress, asked, asked.call()?)))
            .collect();
        let calls = asks.iter().map(|(ingress, _, call)| (ingress.id(), *call));
        let at = (moment(self.receipts.now()), self.chances.chance());
        let trials = self.state.kv().trials(at);
        Tries::of(&calls.collect::<Vec<_>>(), self.hands, |place| {
            let (ingress, asked, call) = asks.get(place)?;
            let open = self.is_open_to((ingress, asked), call);
            open.then(|| self.state.try_call(&trials, call))?
        })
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
