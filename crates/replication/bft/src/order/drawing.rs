//! Which parts of apps lately drew random values, for a member to ask for one
//! with each call of theirs.
//!
//! A call that draws where its height has no value comes to nothing
//! ([`Abort::Undrawn`](oleaph_storage::Abort::Undrawn)), and is made again. A
//! member that knows by then that such calls draw has the height that runs the
//! call take a value ([`Docket::asking`]), which costs one or two more messages before
//! the height is answered: so it asks for no other calls, not even for others of
//! the same app. One does for a call that [asks for a
//! value](oleaph_storage::Random::Wanted) itself. What it knows only saves a round of that, so each member keeps
//! its own, for as long as its process runs.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use oleaph_storage::{Call, Command};
use parking_lot::Mutex;

use self::routes::Routes;
use super::{Docket, Gist};
use crate::view::Time;

mod routes;

/// For how long what drew is taken to draw still: the next version of the app
/// may not.
const KEPT: Duration = Duration::from_secs(60 * 60);

/// How many are remembered: with more, all are learned anew.
const MOST: usize = 4096;

/// Who draws random values: an app, by the space it is of and its name, or a
/// component, by its digest. All apps count as one where the shard sets them up.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Drawer {
    /// What a call names.
    Called(Vec<u8>),
    /// The setup of an app.
    Setup,
}

/// Who may draw as a command applies, and which part of its code would.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Drew {
    drawer: Drawer,
    /// What tells that part from the others: see [`Call::route`].
    route: Vec<Box<[u8]>>,
}

impl Drew {
    /// What may draw as `command` applies, if anything.
    pub(crate) fn of(command: &Command) -> Option<Self> {
        if matches!(command, Command::Install(_)) {
            return Some(Self {
                drawer: Drawer::Setup,
                route: Vec::new(),
            });
        }
        let call = command.call()?;
        let area = call.place().map(|place| place.key(&[]));
        let called = [area.unwrap_or_default(), call.body_key()].concat();
        Some(Self {
            drawer: Drawer::Called(called),
            route: call.route(),
        })
    }
}

/// Those that drew lately, shared by a member and whoever gives it commands.
#[derive(Debug, Clone, Default)]
pub(crate) struct Drawing(Arc<Mutex<BTreeMap<Drawer, Routes>>>);

impl Drawing {
    /// Learns that `drew` drew at a height that ran at `now`.
    pub(crate) fn learn(&self, drew: BTreeSet<Drew>, now: Time) {
        let mut known = self.0.lock();
        if known.values().map(Routes::count).sum::<usize>() >= MOST {
            known.clear();
        }
        for Drew { drawer, route } in drew {
            known.entry(drawer).or_default().learn(route, now);
        }
    }

    /// `docket`, the order of `gist`, handed in at `now`: one that asks for a
    /// random value if a call in it may draw one.
    pub(crate) fn asking(&self, docket: Docket, gist: &Gist, now: Time) -> Docket {
        let known = self.0.lock();
        let draws = |command: &Command| {
            if command.call().is_some_and(Call::awaits_draw) {
                return true;
            }
            let last = Drew::of(command).and_then(|may| {
                let routes = known.get(&may.drawer)?;
                routes.last(&may.route)
            });
            last.is_some_and(|last| now < last.after(KEPT))
        };
        let is_drawing = gist.runs_any(draws);
        drop(known);
        if is_drawing { docket.asking() } else { docket }
    }
}

#[cfg(test)]
mod tests;
