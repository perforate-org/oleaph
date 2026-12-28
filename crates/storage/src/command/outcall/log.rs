//! What a call of an app leaves for whoever looks after the app: what it
//! printed, what it came to, and how long it took.
//!
//! It is no part of what the call comes to. Whoever takes the call's outcome
//! hands it on with [`log`]: the replica that proposed the call, each member
//! of a committee, or the node that ran it without a log. A run that comes to
//! nothing, as one ahead of its turn that has to run again, logs nothing.

use std::fmt;
use std::sync::{OnceLock, Weak};
use std::time::Instant;

use oleaph_logs::{Entry, Lines, Logs, Moment, Outcome, Owner, RequestId, Trigger, Work};

use super::Response;
use crate::across::Deadline;
use crate::command::body::Digest;
use crate::command::install::AppName;
use crate::outcome::Interpreted;
use crate::span::SpaceId;

/// Who keeps what the apps of a node log.
pub trait Scribe: Send + Sync + fmt::Debug {
    /// Keeps `entry`, of a call of `app` of `space`. It is called where the
    /// shard waits: it does not wait itself.
    fn log(&self, space: SpaceId, app: &AppName, entry: Entry);
}

/// The scribe of this process, once it has one.
static SCRIBE: OnceLock<Weak<dyn Scribe>> = OnceLock::new();

/// The logs of a node keep what its apps log, on its disk.
impl Scribe for Logs {
    fn log(&self, space: SpaceId, app: &AppName, entry: Entry) {
        if let Some(owner) = Owner::new(space.get().into(), app.as_str()) {
            self.of(owner).keep(entry);
        }
    }
}

/// Has `scribe` keep what the apps of this process log from now on, for as
/// long as someone else holds it. Until then nothing is made ready to be
/// kept.
///
/// # Errors
///
/// `scribe` back when the process has one already.
pub fn log_with(scribe: Weak<dyn Scribe>) -> Result<(), Weak<dyn Scribe>> {
    SCRIBE.set(scribe)
}

/// Hands `entry`, of a call of `app` of `space` on the shard with the id
/// `shard`, to the scribe of this process, if it has one.
pub fn log(space: SpaceId, shard: u64, app: &AppName, entry: Entry) {
    if let Some(scribe) = SCRIBE.get().and_then(Weak::upgrade) {
        scribe.log(space, app, entry.on(shard));
    }
}

/// What a run of a call leaves to be logged, if anything. Two runs that come
/// to the same are the same, whatever they left.
#[derive(Debug, Clone, Default)]
pub(crate) struct Logged(Option<Box<Entry>>);

impl PartialEq for Logged {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl Eq for Logged {}

impl Logged {
    /// The entry, if there is one.
    pub(crate) fn entry(&self) -> Option<&Entry> {
        self.0.as_deref()
    }
}

/// A run of a call of an app that is to be logged.
#[derive(Debug)]
pub(crate) struct Logging {
    version: Digest,
    at: Deadline,
    began: Instant,
}

impl Logging {
    /// The run that begins now, of the version `version` of an app at the
    /// shard's moment `at`: `None` when nobody keeps what is logged.
    pub(crate) fn begun(version: Digest, at: Deadline) -> Option<Self> {
        let scribe = SCRIBE.get()?;
        (scribe.strong_count() > 0).then(|| Self {
            version,
            at,
            began: Instant::now(),
        })
    }

    /// The run ended, having printed `lines` and burned `fuel`, and came to
    /// `outcome`: what is to be logged of it. It was made by `trigger`, which
    /// asked for `asked`, for the request of the number that `request` finds.
    pub(crate) fn ended(
        self,
        (trigger, asked): (Trigger, &str),
        (outcome, lines, fuel): (Outcome, Lines, u64),
        request: impl FnOnce() -> RequestId,
    ) -> Logged {
        let took = self.began.elapsed();
        let mut version = [0; 32];
        for (into, byte) in version.iter_mut().zip(self.version.bytes()) {
            *into = *byte;
        }
        let work = Work::new(version, trigger, asked);
        let at = Moment::from_millis(self.at.millis());
        let entry = Entry::new(at, work, outcome, lines).costing(took, fuel);
        // Its number may take a hash of the whole call.
        Logged((!entry.is_quiet()).then(|| Box::new(entry.of(request()))))
    }
}

/// What a call of an HTTP handler that `visited` came to.
pub(crate) fn answered(visited: &Result<Response, Vec<u8>>) -> Outcome {
    match visited {
        Ok(response) => Outcome::Answered(response.status()),
        Err(reason) => failed(reason),
    }
}

/// What a call of a procedure that replied `reply` came to.
pub(crate) fn done(reply: &Interpreted) -> Outcome {
    match reply {
        Interpreted::Replied(_) => Outcome::Done,
        Interpreted::Failed(reason) => failed(reason),
    }
}

fn failed(reason: &[u8]) -> Outcome {
    Outcome::Failed(String::from_utf8_lossy(reason).into_owned())
}
