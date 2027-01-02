//! What the setup of an app is to the shard that applies its install: whether
//! it is that shard's to run, and what came of it.
//!
//! The one that holds the app's first key runs it. What the setup writes, the
//! key that says that it ran ([`group::setup_of`]) and that the app takes calls
//! here are one write: a setup that fails leaves nothing. That key moves with
//! the first of the app's own, so no shard runs the setup again, and it stays
//! when the app is uninstalled, as they do. `specs/setup` checks this.

use oleaph_data::Format;

use crate::command::app::AppName;
use crate::command::install::{Install, Start};
use crate::group;
use crate::outcome::{Abort, Interpreted, Outcome};
use crate::span::Spans;

/// The most of why a setup failed that is told.
const REASON: usize = 1024;

/// What the key that says that a setup ran holds: every change up to this format
/// did what it does once. A setup does all that those of before would have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Mark(Format);

impl Mark {
    /// That of an app whose changes up to `format` did theirs.
    pub(super) const fn new(format: Format) -> Self {
        Self(format)
    }

    /// The format that they come to.
    pub(super) const fn ran(self) -> Format {
        self.0
    }

    /// What the key holds.
    pub(super) fn bytes(self) -> Vec<u8> {
        self.0.to_string().into_bytes()
    }

    /// Reads what [`Mark::bytes`] made.
    pub(super) fn read(bytes: &[u8]) -> Option<Self> {
        let number = std::str::from_utf8(bytes).ok()?;
        number.parse().map(Format::new).map(Self).ok()
    }
}

/// Why a setup, or another thing that the shard has an app do, did not work whose
/// call `ended` so, if it did not: [`Abort::Uninterpreted`] where the process
/// runs no setup, and an abort that may pass as it is.
pub(super) fn failed(ended: Outcome) -> Option<Abort> {
    if let Outcome::Called {
        reply: Interpreted::Failed(mut reason),
        ..
    } = ended
    {
        reason.truncate(REASON);
        return Some(Abort::Unstarted(reason));
    }
    let Outcome::Aborted(abort) = ended else {
        return None;
    };
    let is_told = matches!(
        abort,
        Abort::Uninterpreted
            | Abort::Locked { .. }
            | Abort::Held { .. }
            | Abort::Undrawn
            | Abort::Crowded
            | Abort::Exhausted
    );
    Some(if is_told {
        abort
    } else {
        Abort::Unstarted(abort.to_string().into_bytes())
    })
}

/// The app whose setup a shard of the keys `held`, or of every key, may have to
/// run before what `install` says is so. One that the meta shard records as
/// running was set up.
pub(super) fn begun_by<'install>(
    install: &'install Install,
    held: Option<&Spans>,
) -> Option<&'install AppName> {
    let given = install.version().filter(|(_, _, debut)| debut.is_live());
    let app = if let Some((app, _, _)) = given {
        app
    } else if let Install::Setup { app, editions, .. } = install
        && matches!(editions.start(), Start::Starting(_))
    {
        app
    } else {
        return None;
    };
    let is_held = held.is_none_or(|held| {
        [group::setup_of(app.as_str()), app.area()]
            .iter()
            .all(|key| held.contains(key))
    });
    is_held.then_some(app)
}
