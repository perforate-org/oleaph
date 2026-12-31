//! What a height tells those who follow the shard: the nodes that keep answers
//! up to date, and whoever keeps what changed.

use std::mem::take;
use std::num::NonZeroUsize;

use oleaph_feed::{Acts, Done};
use oleaph_shard::{Applied, FieldedShard, Shard};
use oleaph_storage::{Command, Deadline, Noted, Notes, PagedError, Tried, Version};
use oleaph_watches::Watches;

use super::{Ledger, moment};

/// Where a ledger stood before a height.
#[derive(Debug)]
pub(crate) struct Stood {
    shard: Shard,
    version: Version,
}

impl Stood {
    /// Where `ledger` stands, for [`Self::announce`] once the next height ran.
    pub(crate) fn of(ledger: &Ledger) -> Self {
        Self {
            shard: ledger.shard().clone(),
            version: ledger.state.kv().version(),
        }
    }

    /// Has `watches` tell whoever watches `ledger` of what changed since it
    /// stood so: before the state is [named](Ledger::name). They may hear of
    /// what the heights before changed again, if none of those named theirs.
    ///
    /// Nobody watches any more when it gave keys away or took some, or when
    /// what is installed changed: what an app answers changes with the app.
    pub(crate) fn announce(&self, ledger: &Ledger, watches: &Watches) {
        if *ledger.shard() != self.shard || ledger.touched.installed_past(self.version) {
            watches.lose();
            return;
        }
        let newest = ledger.state.kv().version();
        let first = Version::new(self.version.get().saturating_add(1));
        if first > newest {
            return;
        }
        let Some(mut noting) = watches.noting_all(first..=newest) else {
            return;
        };
        for key in ledger.touched.written() {
            noting.key(key);
        }
        // None of them is of before the height.
        let since = moment(ledger.receipts.now());
        noting.settle(ledger.state.touched(self.version), since);
    }
}

/// Takes what the commands since the last time did, while the space of `ledger`
/// has that kept.
pub(crate) fn take_done(ledger: &mut Ledger) -> Vec<Done> {
    take(&mut ledger.done)
}

/// Has `state` apply `commands` side by side, as
/// [`ShardStateOn::apply_apart`](oleaph_shard::ShardStateOn::apply_apart) does,
/// and adds what they did to `done`: `hands` at once.
pub(super) fn apply_apart<N: Notes>(
    (state, hands, done): (&mut FieldedShard, NonZeroUsize, &mut Vec<Done>),
    (now, commands): (Deadline, Vec<(Version, Command)>),
    notes: &mut N,
) -> Result<Vec<Applied>, PagedError> {
    let before = state.kv().version();
    let Some(acts) = Acts::of(state) else {
        return state.apply_apart(now, commands, hands, notes);
    };
    let mut both = (take(notes), acts);
    let applied = state.apply_apart(now, commands, hands, &mut both);
    *notes = both.0;
    let applied = applied?;
    done.extend(Done::of(Some(both.1), state, before)?);
    Ok(applied)
}

/// Has `state` apply `command`, as
/// [`ShardStateOn::apply_tried`](oleaph_shard::ShardStateOn::apply_tried) does,
/// and adds what it did to `done`.
pub(super) fn apply_tried(
    (state, done): (&mut FieldedShard, &mut Vec<Done>),
    stamp: (Version, Deadline),
    command: (Command, Option<Tried>),
    mut noted: impl FnMut(Noted<'_>),
) -> Result<Applied, PagedError> {
    let (before, mut acts) = (state.kv().version(), Acts::of(state));
    let applied = state.apply_tried(stamp, command, |change| {
        if let Some(acts) = &mut acts {
            acts.note(change);
        }
        noted(change);
    })?;
    done.extend(Done::of(acts, state, before)?);
    Ok(applied)
}
