//! Sending what the shards apply to the cluster's archive: see
//! [`oleaph_raft::Archive`].
//!
//! Every ten seconds, on tasks of its own, each node has the shards it leads
//! that applied nothing since the last round apply a tick, so that the
//! archive covers the time that passed, then sends what they applied. Beside
//! that, it checks the bases of those shards, one at a time, since a check
//! holds a shard's state in memory once more. Every hour, the node that
//! leads the meta shard removes what the archive need not keep any more.
//! A round comes sooner when the shards are written to so much that they
//! would let go of what they applied before it was sent (`Pace`).
//! What lies there of the bodies of a BFT shard's objects, each member sees to
//! itself, and gets those it missed from the others.
//! The bodies of large objects, which lie beside the shards, go before what
//! the shards applied: a node sends those it keeps ([`Bodies`]). One that
//! only other nodes keep yet follows with their next rounds. What this
//! node's replicas of BFT shards decided goes last, each member's for
//! itself ([`lines`]). Every hour each node sees to it that the program it runs
//! is there as well, which reads all of that when a later one does not.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use oleaph_consensus::{Duty, Replicated as _};
use oleaph_net::{BftReplica, Replica, Store};
use oleaph_program::{Program, Programs};
use oleaph_raft::{Archive, Audit, Broken, Checkup, Deadline, Sent, Trim};
use oleaph_shard::{ShardId, SpaceId};
use oleaph_storage::Command;
use tokio::task::{JoinError, JoinHandle, JoinSet};

use crate::charter::Committees;
use crate::charter::lineage::Cradles;
use crate::charter::past::restore::BODIES;
use crate::charter::past::restore::unsound;
use crate::chores::archive::bodies::{Bodies, Reach, Those, blocking, is_recent};
use crate::chores::archive::lines::Lines;
use crate::chores::archive::program::Noting;
use crate::chores::archive::tally::{Ended, Tally};

pub mod bodies;
pub mod lines;
mod program;
pub mod returns;
pub mod tally;

/// How often a node sends, at least.
pub const EVERY: Duration = Duration::from_secs(10);

/// How often a node looks whether it should send.
pub const LOOKS: Duration = Duration::from_secs(1);

/// How many bytes of what it applied each replica keeps to be sent.
pub const KEPT: u64 = 64 << 20;

/// How many bytes a replica keeps that are not sent when a round comes
/// sooner: as many more fit thrice, while it begins and sends them.
const MUCH: u64 = 16 << 20;

/// A node's rounds, one at a time.
#[derive(Debug)]
pub struct Archiving {
    archive: Archive,
    /// How far each shard was after the last round.
    seen: BTreeMap<ShardId, Option<u64>>,
    round: Option<Round>,
    pace: Pace,
    /// The records of BFT shards, unless a round has them.
    lines: Lines,
    checks: Checks,
    trims: Trims,
    noting: Option<Noting>,
    bodies: Option<Bodies>,
    /// When every body the archive lacked was sent last.
    whole: Option<SystemTime>,
    health: Health,
    tally: Tally,
}

/// A round that goes on.
#[derive(Debug)]
struct Round {
    began: SystemTime,
    going: JoinHandle<(Lines, Result<Sent, Broken>)>,
}

/// When rounds begin: a look at a time, each [`LOOKS`] after the last.
#[derive(Debug)]
struct Pace {
    /// How long ago the last round began: `None` before the first.
    since: Option<Duration>,
}

/// A node's checks, one at a time.
#[derive(Debug)]
struct Checks {
    /// The shards that may have a base to check: any this node did not see
    /// before, and those it sent one of.
    due: BTreeSet<ShardId>,
    going: Option<(ShardId, JoinHandle<Result<Checkup, Broken>>)>,
}

/// The trims of the archive, one at a time.
#[derive(Debug)]
struct Trims {
    kept: Duration,
    /// When the last began.
    last: Option<SystemTime>,
    going: Option<JoinHandle<Result<(), Broken>>>,
}

/// What a node trims, by the spaces whose bodies it sees to: the node
/// that leads the meta shard trims what the other shards sent too. The
/// record of a BFT shard, whoever keeps it trims ([`Lines`]).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Trimming(Those);

/// How often the archive is trimmed.
const TRIMMED: Duration = Duration::from_secs(60 * 60);

/// How the last round went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Health {
    Sending,
    Failing,
}

/// What a look at the rounds found.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Looked {
    /// No round began: the last is still going on, or began not long ago.
    Busy,
    /// It ended, and another began: with what the console should say, when
    /// rounds began to fail, or to succeed again, or a base is not what the
    /// archive gives.
    Began(Vec<String>),
}

impl Archiving {
    /// Rounds that send to `archive`, which keeps the moments of the last
    /// `kept`, of a node that keeps its BFT replicas in `births`.
    #[must_use]
    pub fn new(archive: Archive, kept: Duration, births: Cradles) -> Self {
        Self {
            lines: Lines::new(archive.clone(), kept, births),
            archive,
            seen: BTreeMap::new(),
            round: None,
            pace: Pace { since: None },
            checks: Checks::new(),
            trims: Trims::new(kept),
            noting: None,
            bodies: None,
            whole: None,
            health: Health::Sending,
            tally: Tally::default(),
        }
    }

    /// The same, which send `bodies` too.
    #[must_use]
    pub fn with(mut self, bodies: Bodies) -> Self {
        self.bodies = Some(bodies);
        self
    }

    /// The same, of a node that runs `program`, if that is to be kept.
    #[must_use]
    pub fn running(mut self, program: Option<Program>) -> Self {
        self.noting = program.map(Noting::of);
        self
    }

    /// The archive they send to.
    #[must_use]
    pub const fn archive(&self) -> &Archive {
        &self.archive
    }

    /// How the rounds, checks and trims went, as a page in the Prometheus
    /// text format.
    #[must_use]
    pub fn metrics(&self) -> String {
        self.tally.page()
    }

    /// The next look begins a round, unless one is going on.
    pub const fn hurry(&mut self) {
        self.pace.since = None;
    }

    /// Whether no round is to begin while the archive may lack `unsent`
    /// bytes: one is going on, or none is due.
    fn is_busy(&self, unsent: u64) -> bool {
        self.round.as_ref().is_some_and(Round::goes_on) || !self.pace.is_due(self.health, unsent)
    }

    /// Begins a round of what `store` and `committees`, this node's replicas
    /// of BFT shards, hold, unless one is going on, or none is due. To be
    /// called every [`LOOKS`].
    pub async fn next(&mut self, store: &Store, committees: &Committees) -> Looked {
        let replicas = store.replicas();
        let unsent = unsent(&replicas, committees);
        self.pace.look();
        if self.is_busy(unsent) {
            return Looked::Busy;
        }
        self.pace.begin();
        let mut said = Vec::new();
        if let Some(round) = self.round.take() {
            let ended = round.going.await.map(|(lines, ended)| {
                self.lines = lines;
                ended
            });
            said.extend(self.heard(round.began, ended));
        }
        let new = replicas.iter().map(|replica| replica.shard_id());
        let new = new.filter(|shard| !self.seen.contains_key(shard));
        self.checks.expect(new);
        let checked = self.checks.next(&self.archive, &replicas, &mut self.tally);
        said.extend(checked.await);
        let trimming = Trimming::of(&led(&replicas), &of_all(committees));
        if let Some(trimming) = trimming {
            let bodies = self.bodies.as_ref();
            let on = (&self.archive, bodies);
            said.extend(self.trims.next(on, trimming, &mut self.tally).await);
        }
        if let Some(noting) = &mut self.noting {
            said.extend(noting.next(&self.archive).await);
        }
        let idle = self.idle(&replicas);
        let (archive, node) = (self.archive.clone(), store.id());
        let now = SystemTime::now();
        let reach = self.reach(now);
        let bodies = self.bodies.clone();
        // Those of a round that ended badly are read from the archive again.
        let resting = self.lines.resting(committees);
        let fresh = self.lines.afresh();
        let lines = std::mem::replace(&mut self.lines, fresh);
        let committees = committees.clone();
        let going = tokio::spawn(async move {
            let _ticked = tokio::join!(ticked(idle), lines::ticked(resting));
            let spaces = replicas.iter().map(|replica| replica.shard().space());
            let spaces = spaces.chain(of_all(&committees)).collect();
            let own = archive.clone();
            if let Err(error) = blocking(move || own.claim()).await {
                return (lines, Err(error));
            }
            let bodies = match bodies {
                Some(bodies) => bodies.send(archive.clone(), (node, spaces), reach).await,
                None => Ok(()),
            };
            // What the shards applied goes whether the bodies did or not.
            let now_at = || Deadline::of(SystemTime::now());
            let sent = blocking(move || archive.round(node, &replicas, now_at)).await;
            let sent = bodies.and(sent);
            let (lines, recorded) = recorded(lines, committees, now).await;
            (lines, sent.and_then(|sent| recorded.map(|()| sent)))
        });
        self.round = Some(Round { began: now, going });
        Looked::Began(said)
    }

    /// Which bodies a round that begins at `now` sends.
    fn reach(&mut self, now: SystemTime) -> Reach {
        let reach = Reach::since(self.whole, now);
        if reach == Reach::Whole {
            // One that fails keeps those left fresh.
            self.whole = Some(now);
        }
        reach
    }

    /// Those of `replicas` that lead and applied nothing since the last
    /// time.
    fn idle(&mut self, replicas: &[Arc<Replica>]) -> Vec<Arc<Replica>> {
        let before = std::mem::take(&mut self.seen);
        let mut idle = Vec::new();
        for replica in replicas {
            let shard = replica.shard_id();
            let applied = replica.status().applied();
            let still = before.get(&shard).is_none_or(|before| applied <= *before);
            let next = if replica.duty() == Duty::Mine && still {
                idle.push(Arc::clone(replica));
                // Its tick is an entry too: it is idle again if nothing but
                // that came until the next time.
                applied.map(|applied| applied.saturating_add(1))
            } else {
                applied
            };
            let _before = self.seen.insert(shard, next);
        }
        idle
    }

    /// Notes how a round that began at `began` `ended`: what to say of it.
    fn heard(
        &mut self,
        began: SystemTime,
        ended: Result<Result<Sent, Broken>, JoinError>,
    ) -> Option<String> {
        let failure = match ended {
            Ok(Ok(sent)) => {
                self.checks.expect(sent.bases);
                self.tally.sent(began);
                None
            }
            Ok(Err(error)) => Some(error.to_string()),
            Err(error) => Some(error.to_string()),
        };
        if failure.is_some() {
            self.tally.count(Ended::Unsent);
        }
        let before = std::mem::replace(
            &mut self.health,
            failure
                .as_ref()
                .map_or(Health::Sending, |_| Health::Failing),
        );
        match (before, failure) {
            (Health::Sending, Some(failure)) => Some(format!("archive: {failure}")),
            (Health::Failing, None) => Some("archive: sending again".to_owned()),
            (Health::Sending, None) | (Health::Failing, Some(_)) => None,
        }
    }
}

impl Round {
    fn goes_on(&self) -> bool {
        !self.going.is_finished()
    }
}

impl Pace {
    /// Another look: [`LOOKS`] went by.
    fn look(&mut self) {
        self.since = self.since.map(|since| since.saturating_add(LOOKS));
    }

    /// Whether a round should begin, when `unsent` bytes wait in one
    /// replica: every [`EVERY`], or at once when they are [`MUCH`], unless
    /// rounds fail anyway.
    fn is_due(&self, health: Health, unsent: u64) -> bool {
        let presses = health == Health::Sending && unsent >= MUCH;
        presses || self.since.is_none_or(|since| since >= EVERY)
    }

    /// A round begins.
    const fn begin(&mut self) {
        self.since = Some(Duration::ZERO);
    }
}

impl Checks {
    const fn new() -> Self {
        Self {
            due: BTreeSet::new(),
            going: None,
        }
    }

    /// `shards` may each have a base to check.
    fn expect(&mut self, shards: impl IntoIterator<Item = ShardId>) {
        self.due.extend(shards);
    }

    /// Begins a check of a shard that is due one and that one of `replicas`
    /// leads, unless a check is going on: what to say of the last, which
    /// `tally` counts.
    async fn next(
        &mut self,
        archive: &Archive,
        replicas: &[Arc<Replica>],
        tally: &mut Tally,
    ) -> Option<String> {
        if let Some((_, going)) = &self.going
            && !going.is_finished()
        {
            return None;
        }
        let said = match self.going.take() {
            Some((shard, going)) => self.heard(shard, going.await, tally),
            None => None,
        };
        let due = self.due.pop_first();
        let led = led(replicas);
        if let Some(shard) = due.filter(|shard| led.contains(shard)) {
            let archive = archive.clone();
            let going = tokio::task::spawn_blocking(move || checked(archive, shard));
            self.going = Some((shard, going));
        }
        said
    }

    /// Notes how the check of `shard` `ended`, in `tally` too: what to say
    /// of it. One that could not read the archive is made again after the next base.
    fn heard(
        &mut self,
        shard: ShardId,
        ended: Result<Result<Checkup, Broken>, JoinError>,
        tally: &mut Tally,
    ) -> Option<String> {
        let failure = match ended {
            Ok(Ok(Checkup::Checked(check))) => {
                // It may have more to check.
                let _new = self.due.insert(shard);
                let unsound = unsound(&check);
                let found = unsound.as_ref().map_or(Ended::Sound, |_| Ended::Unsound);
                tally.count(found);
                return unsound.map(|said| format!("archive: {said}"));
            }
            Ok(Ok(Checkup::Pending)) => {
                let _new = self.due.insert(shard);
                return None;
            }
            Ok(Ok(_)) => return None,
            Ok(Err(error)) => error.to_string(),
            Err(error) => error.to_string(),
        };
        tally.count(Ended::Unchecked);
        Some(format!("archive: {shard} was not checked: {failure}"))
    }
}

impl Trims {
    const fn new(kept: Duration) -> Self {
        Self {
            kept,
            last: None,
            going: None,
        }
    }

    /// Begins a trim of the archive and `bodies`, when the last ended and
    /// began long enough ago: what to say of that one, which `tally` counts.
    async fn next(
        &mut self,
        (archive, bodies): (&Archive, Option<&Bodies>),
        trimming: Trimming,
        tally: &mut Tally,
    ) -> Option<String> {
        if self
            .going
            .as_ref()
            .is_some_and(|going| !going.is_finished())
        {
            return None;
        }
        let failed = match self.going.take() {
            Some(going) => match going.await {
                Ok(Ok(())) => {
                    tally.count(Ended::Trimmed);
                    None
                }
                Ok(Err(error)) => Some(error.to_string()),
                Err(error) => Some(error.to_string()),
            },
            None => None,
        };
        let now = SystemTime::now();
        if !is_recent(self.last, now, TRIMMED) {
            self.last = Some(now);
            let kept = now.checked_sub(self.kept).unwrap_or(UNIX_EPOCH);
            let (archive, bodies) = (archive.clone(), bodies.cloned());
            self.going = Some(tokio::spawn(trimming.trim(archive, bodies, (kept, now))));
        }
        failed.map(|error| {
            tally.count(Ended::Untrimmed);
            format!("archive: old files stay: {error}")
        })
    }
}

/// Checks the next base of `shard` in `archive`, which keeps the verdict.
fn checked(archive: Archive, shard: ShardId) -> Result<Checkup, Broken> {
    archive.claim()?;
    Audit::of(archive).check(shard, BODIES)
}

/// How many bytes the replica of `replicas` and `committees` keeps that
/// keeps most of what the archive may not hold yet.
fn unsent(replicas: &[Arc<Replica>], committees: &Committees) -> u64 {
    let applied = replicas.iter().map(|replica| replica.unarchived());
    let decided = committees.values().map(|replica| replica.unrecorded());
    applied.chain(decided).max().unwrap_or_default()
}

/// The spaces of the shards of `committees`.
fn of_all(committees: &Committees) -> BTreeSet<SpaceId> {
    let of = |replica: &Arc<BftReplica>| replica.shard().space();
    committees.values().map(of).collect()
}

/// Adds to `lines` what `committees` decided, at `now`: the records, and
/// whether all went.
async fn recorded(
    mut lines: Lines,
    committees: Committees,
    now: SystemTime,
) -> (Lines, Result<(), Broken>) {
    let fresh = lines.afresh();
    let recording = tokio::task::spawn_blocking(move || {
        let recorded = lines.record(&committees, now);
        (lines, recorded)
    });
    let ended = recording.await;
    ended.unwrap_or_else(|error| (fresh, Err(io::Error::other(error).into())))
}

impl Trimming {
    /// What a node that leads `led`, and holds BFT shards of the spaces
    /// `ours`, trims, if anything.
    fn of(led: &BTreeSet<ShardId>, ours: &BTreeSet<SpaceId>) -> Option<Self> {
        if led.contains(&ShardId::META) {
            Some(Self(Those::Every(ours.clone())))
        } else if ours.is_empty() {
            None
        } else {
            Some(Self(Those::Of(ours.clone())))
        }
    }

    /// Removes at `now` what of `archive` no moment from `kept` on needs, and
    /// sees to the `bodies` it names.
    async fn trim(
        self,
        archive: Archive,
        bodies: Option<Bodies>,
        (kept, now): (SystemTime, SystemTime),
    ) -> Result<(), Broken> {
        // It sends the bodies that the archive lacks, maybe before any round.
        let own = archive.clone();
        blocking(move || {
            own.claim()?;
            Ok(Programs::of(own.vault()).trim(kept)?)
        })
        .await?;
        if matches!(self.0, Those::Every(_)) {
            let trim = Trim::of(archive.clone());
            let _trimmed = blocking(move || trim.before(Deadline::of(kept), now)).await?;
        }
        match bodies {
            Some(bodies) => bodies.tend(archive, self.0, kept).await,
            None => Ok(()),
        }
    }
}

/// The shards that one of `replicas` leads.
fn led(replicas: &[Arc<Replica>]) -> BTreeSet<ShardId> {
    let duties = replicas
        .iter()
        .map(|replica| (replica.shard_id(), replica.duty()));
    led_by(duties)
}

/// The shards that a node leads, by the `duties` of its replicas.
fn led_by(duties: impl Iterator<Item = (ShardId, Duty)>) -> BTreeSet<ShardId> {
    duties
        .filter(|(_, duty)| *duty == Duty::Mine)
        .map(|(shard, _)| shard)
        .collect()
}

/// Has each of `idle` apply a tick. One that cannot is no leader any more,
/// or ticks on the next round.
async fn ticked(idle: Vec<Arc<Replica>>) {
    let mut ticks = JoinSet::new();
    for replica in idle {
        let _ticking = ticks.spawn(async move {
            drop(replica.propose(Command::Tick).await);
        });
    }
    let _done = ticks.join_all().await;
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::io;
    use std::path::PathBuf;
    use std::time::{Duration, SystemTime};

    use oleaph_program::{Program, Programs};
    use oleaph_raft::{Archive, Broken, Check, Checkup, Deadline, Sent, Verdict};
    use oleaph_release::RELEASE;
    use oleaph_shard::{ShardId, SpaceId};

    use super::{
        Archiving, Checks, Cradles, Duty, Health, KEPT, Lines, MUCH, Pace, Reach, Round, TRIMMED,
        Tally, Those, Trimming, Trims, checked, led_by,
    };

    #[tokio::test]
    async fn a_round_goes_on_until_it_ended() {
        let (end, ended) = tokio::sync::oneshot::channel::<()>();
        let round = Round {
            began: SystemTime::UNIX_EPOCH,
            going: tokio::spawn(async move {
                ended.await.unwrap();
                let archive = Archive::new(PathBuf::new());
                let lines = Lines::new(archive, Duration::ZERO, Cradles::default());
                (lines, Ok(Sent::default()))
            }),
        };
        let mut archiving = Archiving::new(
            Archive::new(PathBuf::new()),
            Duration::ZERO,
            Cradles::default(),
        );
        assert!(!archiving.is_busy(0), "the first is due at once");
        archiving.round = Some(round);
        tokio::task::yield_now().await;
        assert!(archiving.is_busy(u64::MAX), "however much waits");
        end.send(()).unwrap();
        while archiving.is_busy(0) {
            tokio::task::yield_now().await;
        }
        archiving.pace.begin();
        assert!(archiving.is_busy(0), "the next is not due yet");
        archiving.round = None;
        assert!(archiving.is_busy(0), "nor with none before it");
        archiving.hurry();
        assert!(!archiving.is_busy(0), "unless somebody waits for it");
    }

    //= docs/backup.md#backup-and-restore
    //# A node with `--archive` sends what was committed to an archive every
    //# ten seconds, or sooner under many writes.
    #[test]
    fn a_round_comes_every_ten_seconds_or_once_much_waits() {
        let mut pace = Pace { since: None };
        assert!(pace.is_due(Health::Failing, 0), "the first");
        pace.begin();
        for second in 1..10 {
            pace.look();
            assert!(!pace.is_due(Health::Sending, MUCH - 1), "after {second} s");
        }
        assert!(pace.is_due(Health::Sending, MUCH), "much waits");
        assert!(!pace.is_due(Health::Failing, MUCH), "it could not go");
        pace.look();
        assert!(pace.is_due(Health::Failing, 0), "ten");
        assert_eq!(MUCH * 4, KEPT);
    }

    #[test]
    fn a_failure_is_told_once_and_so_is_its_end() {
        let mut archiving = Archiving::new(
            Archive::new(PathBuf::new()),
            Duration::ZERO,
            Cradles::default(),
        );
        let began = SystemTime::UNIX_EPOCH + Duration::from_secs(5);
        let failed = || Ok(Err(Broken::Io(io::Error::other("full"))));
        assert_eq!(
            archiving.heard(began, Ok(Ok(Sent::default()))),
            None,
            "as it should"
        );
        let told = archiving.heard(began, failed()).unwrap();
        assert!(told.contains("full"), "{told}");
        assert_eq!(archiving.heard(began, failed()), None, "still");
        let again = archiving.heard(began, Ok(Ok(Sent::default())));
        assert_eq!(again.as_deref(), Some("archive: sending again"));
        let later = began + Duration::from_secs(10);
        assert_eq!(archiving.heard(later, Ok(Ok(Sent::default()))), None);
        let latest = later + Duration::from_secs(10);
        assert!(archiving.heard(latest, failed()).is_some(), "once more");
        let page = archiving.metrics();
        for sample in [
            "oleaph_archive_sent_timestamp_seconds 15\n",
            "oleaph_archive_rounds_total{result=\"ok\"} 3\n",
            "oleaph_archive_rounds_total{result=\"failed\"} 3\n",
        ] {
            assert!(page.contains(sample), "{sample:?} in {page}");
        }
    }

    #[test]
    fn a_check_tells_what_is_wrong_and_is_made_again_while_there_may_be_more() {
        let checked = |verdict| {
            let (from, to) = (Deadline::from_millis(1_000), Deadline::from_millis(2_000));
            Ok(Checkup::Checked(Check::new(
                ShardId::FIRST,
                from,
                to,
                verdict,
            )))
        };
        let unread = Err(Broken::Io(io::Error::other("gone")));
        let cases = [
            (Ok(Checkup::Clear), None, false, None),
            (Ok(Checkup::Pending), None, true, None),
            (checked(Verdict::Sound), None, true, Some("sound")),
            (
                checked(Verdict::Unsound("astray".into())),
                Some("astray"),
                true,
                Some("unsound"),
            ),
            (unread, Some("gone"), false, Some("failed")),
        ];
        for (ended, says, again, counted) in cases {
            let case = format!("{ended:?}");
            let mut checks = Checks {
                due: BTreeSet::new(),
                going: None,
            };
            let mut tally = Tally::default();
            let told = checks.heard(ShardId::FIRST, Ok(ended), &mut tally);
            assert_eq!(told.is_some(), says.is_some(), "{case}: {told:?}");
            assert!(
                told.unwrap_or_default().contains(says.unwrap_or_default()),
                "{case}"
            );
            assert_eq!(checks.due.contains(&ShardId::FIRST), again, "{case}");
            let page = tally.page();
            for result in ["sound", "unsound", "failed"] {
                let count = u8::from(counted == Some(result));
                let sample =
                    format!("oleaph_archive_checks_total{{result=\"{result}\"}} {count}\n");
                assert!(page.contains(&sample), "{case}: {sample:?} in {page}");
            }
        }
    }

    //= docs/backup.md#backup-and-restore
    //# Older files are removed every hour.
    #[tokio::test]
    async fn old_files_are_removed_every_hour() {
        let root = tempfile::tempdir().unwrap();
        // Of long ago.
        let base = root.path().join("base").join(format!("{:016x}", 1));
        std::fs::create_dir_all(&base).unwrap();
        for clock in 1..=2 {
            std::fs::write(base.join(format!("{clock:016x}-{clock:016x}")), "").unwrap();
        }
        assert_eq!(TRIMMED, Duration::from_hours(1));
        let archive = Archive::new(root.path().to_owned());
        archive.vault().put("release", RELEASE, b"").unwrap();
        let all = || Trimming(Those::Every(BTreeSet::new()));
        let mut tally = Tally::default();
        let mut trims = Trims::new(Duration::from_secs(60));
        assert_eq!(trims.next((&archive, None), all(), &mut tally).await, None);
        let began = trims.last;
        while trims
            .going
            .as_ref()
            .is_some_and(|going| !going.is_finished())
        {
            tokio::task::yield_now().await;
        }
        assert_eq!(std::fs::read_dir(&base).unwrap().count(), 1, "the last");
        let told = trims
            .next((&archive, None), all(), &mut tally)
            .await
            .unwrap();
        assert!(told.contains("damaged"), "the last is empty: {told}");
        assert_eq!((trims.last, trims.going.is_some()), (began, false), "soon");
        trims.last = began.and_then(|began| began.checked_sub(TRIMMED));
        assert_eq!(trims.next((&archive, None), all(), &mut tally).await, None);
        assert!(trims.going.is_some(), "an hour later");
        let page = tally.page();
        for sample in ["{result=\"ok\"} 0\n", "{result=\"failed\"} 1\n"] {
            let sample = format!("oleaph_archive_trims_total{sample}");
            assert!(page.contains(&sample), "{sample:?} in {page}");
        }
    }

    #[tokio::test]
    async fn trims_and_checks_leave_the_archive_of_another_release_alone() {
        let root = tempfile::tempdir().unwrap();
        let trim = |archive| {
            let all = Trimming(Those::Every(BTreeSet::new()));
            all.trim(
                archive,
                None,
                (SystemTime::UNIX_EPOCH, SystemTime::UNIX_EPOCH),
            )
        };
        // A trim may be the first to write to an archive.
        let archive = Archive::new(root.path().join("new"));
        trim(archive.clone()).await.unwrap();
        assert_eq!(archive.vault().names("release").unwrap(), [RELEASE]);

        // Of two programs, the one that ran before goes.
        for name in ["one", "two"] {
            let path = root.path().join(name);
            std::fs::write(&path, name).unwrap();
            let programs = Programs::of(archive.vault());
            programs.note(&Program::at(&path).unwrap()).unwrap();
        }
        trim(archive.clone()).await.unwrap();
        let kept = || Programs::of(archive.vault()).kept().unwrap().len();
        assert_eq!(kept(), 2, "since the start of 1970");
        let all = Trimming(Those::Every(BTreeSet::new()));
        let far = SystemTime::UNIX_EPOCH + Duration::from_hours(24 * 365 * 1000);
        all.trim(archive.clone(), None, (far, far)).await.unwrap();
        assert_eq!(kept(), 1);

        let foreign = Archive::new(root.path().join("foreign"));
        foreign.vault().put("release", "7.7.0", b"").unwrap();
        let trimmed = trim(foreign.clone()).await;
        assert!(matches!(trimmed, Err(Broken::Release(_))), "{trimmed:?}");
        let checked = checked(foreign.clone(), ShardId::FIRST);
        assert!(matches!(checked, Err(Broken::Release(_))), "{checked:?}");
        assert_eq!(foreign.vault().names("release").unwrap(), ["7.7.0"]);
    }

    #[test]
    fn a_round_sends_every_body_once_a_day() {
        let mut archiving = Archiving::new(
            Archive::new(PathBuf::new()),
            Duration::ZERO,
            Cradles::default(),
        );
        let now = SystemTime::UNIX_EPOCH;
        assert_eq!(archiving.reach(now), Reach::Whole, "the first");
        assert_eq!(archiving.reach(now), Reach::Fresh);
        let tomorrow = now + Duration::from_hours(24);
        assert_eq!(archiving.reach(tomorrow), Reach::Whole);
    }

    #[test]
    fn a_node_trims_the_archive_or_its_committees_bodies() {
        let (meta, first) = ([ShardId::META].into(), [ShardId::FIRST].into());
        let (none, ours) = (BTreeSet::new(), BTreeSet::from([SpaceId::new(7)]));
        let every = |own: &BTreeSet<_>| Some(Trimming(Those::Every(own.clone())));
        assert_eq!(Trimming::of(&meta, &none), every(&none));
        assert_eq!(Trimming::of(&meta, &ours), every(&ours));
        assert_eq!(Trimming::of(&first, &none), None);
        let own = Some(Trimming(Those::Of(ours.clone())));
        assert_eq!(Trimming::of(&first, &ours), own);
    }

    #[test]
    fn a_node_sees_to_the_shards_it_leads() {
        let duties = [(ShardId::META, Duty::Mine), (ShardId::FIRST, Duty::Others)];
        assert_eq!(led_by(duties.into_iter()), [ShardId::META].into());
    }
}
