//! Whether a version of an app reads what the app keeps on a shard, and which
//! format it goes on to.
//!
//! The meta shard judges this for a crash fault tolerant space, whose shards
//! take what it records. A Byzantine fault tolerant one is told by the app's
//! controller, and judges it itself.

use oleaph_data::{Format, Formats};

use crate::command::body::Digest;
use crate::command::call::Language;
use crate::command::install::{AppName, Install};
use crate::command::kept::modules;
use crate::command::kept::running::{Body, Uncatalogued, formats};
use crate::outcome::Abort;
use crate::state::{KvStateOn, Medium};

/// Another version of an app.
enum Next<'install> {
    /// This is its body.
    Comes(&'install [u8]),
    /// The shard keeps the body of this digest.
    Kept(Digest),
}

impl<M: Medium> KvStateOn<M> {
    /// The formats of the data of the version of `digest` of an app.
    pub(super) fn formats_of(&self, digest: Digest) -> Result<Formats, Abort> {
        let bytes = modules::body(digest).ok_or(Abort::Unscripted)?;
        self.formats_in((digest, &bytes))
    }

    /// The same of the version whose body is `bytes`.
    fn formats_in(&self, (digest, bytes): (Digest, &[u8])) -> Result<Formats, Abort> {
        let body = Body::new(digest, bytes, self.procedures.allowance());
        formats(Language::Wasm, body).map_err(|unread| match unread {
            Uncatalogued::Uninterpreted => Abort::Uninterpreted,
            Uncatalogued::Unread(says) => Abort::Unstarted(says.into_bytes()),
        })
    }

    /// The app and the format that it has to write as soon as `install` applies, where
    /// it gives it another version that cannot write the one of now.
    ///
    /// # Errors
    ///
    /// [`Abort::Outdated`] when that version does not read all that the app
    /// may keep here, and why its formats cannot be told.
    pub(super) fn turning(&self, install: &Install) -> Result<Option<(AppName, Format)>, Abort> {
        let (app, next) = if let Install::App { app, body } | Install::Trial { app, body } = install
        {
            (app, Next::Comes(body))
        } else if let Install::Switch { app, digest } = install {
            (app, Next::Kept(*digest))
        } else {
            return Ok(None);
        };
        let Some(running) = self.procedures.running(app) else {
            return Ok(None);
        };
        let next = match next {
            Next::Comes(body) => self.formats_in((Digest::component(body), body)),
            Next::Kept(digest) => self.formats_of(digest),
        };
        // A process that runs no apps' components has no data of them.
        if next == Err(Abort::Uninterpreted) {
            return Ok(None);
        }
        let (next, writing) = (next?, running.writing());
        // All that is left of before, the version that runs reads.
        let reads = next.reads(writing)
            && (self.procedures.rewriting(app).is_none()
                || next.reads_all_of(&self.formats_of(running.digest())?));
        if !reads {
            return Err(Abort::Outdated(writing));
        }
        let is_live = !matches!(install, Install::Trial { .. });
        Ok((is_live && !next.writes(writing)).then(|| (app.clone(), next.newest())))
    }

    /// The format that `app` goes on to with its version of the digest `with`:
    /// see [`Install::Format`].
    ///
    /// # Errors
    ///
    /// [`Abort::Outdated`] when the two versions have none in common.
    pub(super) fn format_with(&self, app: &AppName, with: Digest) -> Result<Format, Abort> {
        let running = self.procedures.running(app).ok_or(Abort::Uninstalled)?;
        let runs = self.formats_of(running.digest())?;
        runs.shared_with(&self.formats_of(with)?)
            .ok_or_else(|| Abort::Outdated(running.writing()))
    }
}
