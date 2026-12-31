//! The versions of the apps of a shard, or of a space that shares it, that what
//! comes by new versions goes by.

use oleaph_storage::{
    Abort, AppName, Digest, Editions, FieldedState, Installed, Pauses, fits_in_area,
};

/// The apps that some rollouts are of, as a shard keeps them.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Lineups<'kv> {
    /// Its own.
    OfShard(&'kv FieldedState),
    /// Those of a space that shares it.
    OfSpace(&'kv Installed),
}

impl<'kv> Lineups<'kv> {
    /// The versions of `app` that it keeps.
    pub(super) fn of(self, app: &AppName) -> Option<&'kv Editions> {
        let is_it = |(name, _): &(&AppName, &Editions)| *name == app;
        let found = match self {
            Self::OfShard(kv) => kv.apps().find(is_it),
            Self::OfSpace(installed) => installed.apps().find(is_it),
        };
        found.map(|(_, editions)| editions)
    }

    /// As [`FieldedState::fits_beside`].
    pub(super) fn fits_beside(self, app: &AppName, digest: Digest) -> Result<(), Abort> {
        match self {
            Self::OfShard(kv) => kv.fits_beside(app, digest),
            Self::OfSpace(installed) => fits_in_area(installed, app, digest),
        }
    }

    /// Of what `app` is paused.
    pub(super) fn pauses_of(self, app: &AppName) -> Pauses {
        match self {
            Self::OfShard(kv) => kv.pauses_of(app),
            Self::OfSpace(installed) => installed.pauses_of(app),
        }
    }
}
