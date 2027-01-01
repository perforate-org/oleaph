//! What a height tells those who follow the shard: the nodes that keep answers
//! up to date, and whoever keeps what changed.

use std::mem::take;
use std::num::NonZeroUsize;

use oleaph_feed::{Acts, Done, Followers};
use oleaph_shard::{Applied, FieldedShard, Shard};
use oleaph_storage::{
    Chance, Coming, Command, Deadline, Noted, Notes, Outcome, PagedError, Prefix, Tried, Version,
};
use oleaph_watches::Watches;

use super::{Ledger, moment};
use crate::replica::certified::Touched;
use crate::replica::rules::apps::Apps;
use crate::replica::rules::spaces::Spaces;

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

    /// Tells `followers` which keys of `ledger` changed since it stood so, as
    /// [`Self::announce`] tells of them. They start over when it gave keys away or
    /// took some.
    pub(crate) fn tell(&self, ledger: &Ledger, followers: &mut Followers) {
        if *ledger.shard() != self.shard {
            followers.lose();
            return;
        }
        for key in ledger.touched.written() {
            followers.noted(Noted::Wrote(key));
        }
    }
}

/// What in a ledger is told of all that a command changes.
#[derive(Debug)]
pub(super) struct Hearers<'ledger> {
    /// Which tenant's keys the command is on.
    area: Option<&'ledger Prefix>,
    apps: &'ledger mut Apps,
    spaces: &'ledger mut Spaces,
    touched: &'ledger mut Touched,
    /// How much fuel it burned so far.
    burned: u64,
}

impl<'ledger> Hearers<'ledger> {
    pub(super) const fn new(
        area: Option<&'ledger Prefix>,
        (apps, spaces, touched): (&'ledger mut Apps, &'ledger mut Spaces, &'ledger mut Touched),
    ) -> Self {
        Self {
            area,
            apps,
            spaces,
            touched,
            burned: 0,
        }
    }

    /// Tells `change` to whom it is for.
    pub(super) fn hear(&mut self, change: Noted<'_>) {
        let area = self.area;
        match change {
            Noted::Burned(fuel) => self.burned = self.burned.saturating_add(fuel),
            Noted::Published(app, published) => self.apps.publish((area, app), published),
            Noted::Told(telling) => self.apps.tell(area, telling.message()),
            Noted::Logged(app, entry) => self.apps.log((area, app), entry),
            Noted::Took(..) => self.spaces.note(change),
            Noted::Key(..)
            | Noted::Txn(_)
            | Noted::Moment(_)
            | Noted::Partition(_)
            | Noted::Graphed(_)
            | Noted::Handed(_)
            | _ => self.touched.note(change),
        }
    }

    /// Tells what the command came to, once it told of all it changed.
    pub(super) fn end(self, applied: &Applied) {
        let area = self.area;
        self.apps.burn(area, self.burned);
        if let Applied::Data(Outcome::Called { reply, .. }) = applied {
            self.apps.reply(area, reply.bytes().len());
        }
    }
}

/// Takes what the commands since the last time did, while the space of `ledger`
/// has that kept.
pub(crate) fn take_done(ledger: &mut Ledger) -> Vec<Done> {
    take(&mut ledger.done)
}

/// Has `state` apply what is `coming` side by side, as
/// [`ShardStateOn::apply_apart`](oleaph_shard::ShardStateOn::apply_apart) does, and adds what they did to `done`: `hands` at once.
pub(super) fn apply_apart<N: Notes>(
    (state, hands, done): (&mut FieldedShard, NonZeroUsize, &mut Vec<Done>),
    (now, coming): (Deadline, Vec<(Version, Coming)>),
    notes: &mut N,
) -> Result<Option<Vec<Applied>>, PagedError> {
    let before = state.kv().version();
    let Some(acts) = Acts::of(state) else {
        return state.apply_apart(now, coming, hands, notes);
    };
    let mut both = (take(notes), acts);
    let applied = state.apply_apart(now, coming, hands, &mut both);
    *notes = both.0;
    let applied = applied?;
    if applied.is_some() {
        done.extend(Done::of(Some(both.1), state, before)?);
    }
    Ok(applied)
}

/// Has `state` apply `command`, as
/// [`ShardStateOn::apply_tried`](oleaph_shard::ShardStateOn::apply_tried) does,
/// and adds what it did to `done`.
pub(super) fn apply_tried(
    (state, done): (&mut FieldedShard, &mut Vec<Done>),
    stamp: (Version, Deadline),
    command: (Command, Option<Tried>, Chance),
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
