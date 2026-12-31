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

use oleaph_logs::{Entry, Lines, Logs, Moment, Outcome, Owner, Place, RequestId, Trigger, Work};

use crate::across::Deadline;
use crate::command::app::AppName;
use crate::command::body::Digest;
use crate::outcome::Interpreted;
use crate::span::{Prefix, SpaceId};

/// Who keeps what the apps of a node log.
pub trait Scribe: Send + Sync + fmt::Debug {
    /// Keeps `entry`, of a call of `app` that runs in `place`. It is called
    /// where the shard waits: it does not wait itself.
    fn log(&self, place: Place, app: &AppName, entry: Entry);
}

/// The scribe of this process, once it has one.
static SCRIBE: OnceLock<Weak<dyn Scribe>> = OnceLock::new();

/// The logs of a node keep what its apps log, on its disk.
impl Scribe for Logs {
    fn log(&self, place: Place, app: &AppName, entry: Entry) {
        if let Some(owner) = Owner::new(place, app.as_str()) {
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

/// Hands `entry`, of a call of `app`, one of `area` if that is a part of the
/// shard, on the shard of `space` with the id `shard`, to the scribe of this
/// process, if it has one.
pub fn log((space, shard): (SpaceId, u64), (area, app): (Option<&Prefix>, &AppName), entry: Entry) {
    if let Some(scribe) = SCRIBE.get().and_then(Weak::upgrade) {
        let place = area.map_or_else(
            || Place::Space(space.get().into()),
            |area| place_of(shard, area),
        );
        scribe.log(place, app, entry.on(shard));
    }
}

/// Where the apps of `area` run, a part of the shard with the id `shard`.
#[must_use]
pub fn place_of(shard: u64, area: &Prefix) -> Place {
    Place::Area {
        shard,
        prefix: area.key(b"").into(),
    }
}

/// What a run of a call leaves to be logged, if anything. Two runs that come
/// to the same are the same, whatever they left.
#[derive(Debug, Clone, Default)]
pub(super) struct Logged(Option<Box<Entry>>);

impl PartialEq for Logged {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl Eq for Logged {}

impl Logged {
    /// The entry, if there is one.
    pub(super) fn entry(&self) -> Option<&Entry> {
        self.0.as_deref()
    }
}

/// A run of a call of an app that is to be logged.
#[derive(Debug)]
pub(super) struct Logging {
    version: Digest,
    at: Deadline,
    began: Instant,
}

impl Logging {
    /// The run that begins now, of the version `version` of an app at the
    /// shard's moment `at`: `None` when nobody keeps what is logged.
    pub(super) fn begun(version: Digest, at: Deadline) -> Option<Self> {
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
    pub(super) fn ended(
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

/// What a call that replied `reply` came to, unless it answered a request.
pub(super) fn done(reply: &Interpreted) -> Outcome {
    match reply {
        Interpreted::Replied(_) => Outcome::Done,
        Interpreted::Failed(reason) => {
            Outcome::Failed(String::from_utf8_lossy(reason).into_owned())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Weak};

    use oleaph_logs::{
        Entry, Level, Limits, Lines, Logs, Moment, Outcome, Owner, Place, Query, Trigger, Work,
    };

    use super::{Deadline, Digest, Logged, Logging, Scribe, log_with};

    fn sold() -> Entry {
        let mut lines = Lines::NONE;
        lines.push(Level::Info, "sold");
        let work = Work::new([1; 32], Trigger::Http, "/buy");
        Entry::new(Moment::from_millis(5), work, Outcome::Answered(200), lines)
    }

    #[test]
    fn the_logs_of_a_node_keep_what_an_app_of_a_space_logs() {
        let dir = tempfile::tempdir().unwrap();
        let logs = Logs::open(dir.path(), Limits::default()).unwrap();
        logs.log(Place::Space(2), &"shop".parse().unwrap(), sold());
        let kept = |space| {
            let owner = Owner::new(Place::Space(space), "shop").unwrap();
            let found = logs.find(&owner, &Query::last(9)).unwrap();
            let texts = found
                .entries()
                .iter()
                .flat_map(|entry| entry.lines().iter().map(|line| line.text().to_owned()));
            texts.collect::<Vec<_>>()
        };
        assert_eq!(kept(2), ["sold"]);
        assert!(kept(1).is_empty(), "another space");
    }

    #[test]
    fn what_a_run_leaves_makes_it_no_other_run() {
        assert_eq!(Logged(Some(Box::new(sold()))), Logged::default());
    }

    #[test]
    fn a_run_is_logged_only_while_someone_keeps_it() {
        let run = || Logging::begun(Digest::of(b"shop"), Deadline::from_millis(5));
        assert!(run().is_none(), "nobody yet");
        let dir = tempfile::tempdir().unwrap();
        let logs: Arc<dyn Scribe> = Arc::new(Logs::open(dir.path(), Limits::default()).unwrap());
        let scribe: Weak<dyn Scribe> = Arc::downgrade(&logs);
        log_with(scribe).unwrap();
        assert!(run().is_some());
        drop(logs);
        assert!(run().is_none(), "nobody any more");
    }
}
