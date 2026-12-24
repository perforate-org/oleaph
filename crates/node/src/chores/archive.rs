//! Sending what the shards apply to the cluster's archive: see
//! [`oleaph_raft::Archive`].
//!
//! Every so often, on tasks of its own, each node has the shards it leads
//! that applied nothing since the last round apply a tick, so that the
//! archive covers the time that passed, then sends what they applied. Beside
//! that, it checks the bases of those shards, one at a time, since a check
//! holds a shard's state in memory once more. Every hour, the node that
//! leads the meta shard removes what the archive need not keep any more.
//! What lies there of the bodies of a BFT shard's objects, each member sees to
//! itself, and gets those it missed from the others.
//! The bodies of large objects, which lie beside the shards, go before what
//! the shards applied: a node sends those it keeps ([`Bodies`]). One that
//! only other nodes keep yet follows with their next rounds. What this
//! node's replicas of BFT shards decided goes last, each member's for
//! itself ([`lines`]).

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use oleaph_consensus::{Duty, NodeId, Replicated as _};
use oleaph_net::{BftReplica, Replica, Store};
use oleaph_raft::{Archive, Audit, Broken, Checkup, Deadline, Sent, Trim};
use oleaph_shard::{NamespaceId, ShardId};
use oleaph_storage::Command;
use tokio::task::{JoinError, JoinHandle, JoinSet};

use crate::charter::Committees;
use crate::chores::archive::bodies::{Bodies, Reach, Those, blocking, is_recent};
use crate::chores::archive::lines::Lines;
use crate::restore::unsound;

pub mod bodies;
pub mod lines;

/// How often a node sends.
pub const EVERY: Duration = Duration::from_secs(10);

/// How many bytes of what it applied each replica keeps to be sent.
pub const KEPT: u64 = 64 << 20;

/// A node's rounds, one at a time.
#[derive(Debug)]
pub struct Archiving {
    archive: Archive,
    /// How far each shard was after the last round.
    seen: BTreeMap<ShardId, Option<u64>>,
    round: Option<JoinHandle<(Lines, Result<Sent, Broken>)>>,
    /// The records of BFT shards, unless a round has them.
    lines: Lines,
    checks: Checks,
    trims: Trims,
    bodies: Option<Bodies>,
    /// When every body the archive lacked was sent last.
    whole: Option<SystemTime>,
    health: Health,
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

/// What a node trims, by the namespaces whose bodies it sees to: the node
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
    /// The last round is still going on.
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
    pub fn new(archive: Archive, kept: Duration, births: PathBuf) -> Self {
        Self {
            lines: Lines::new(archive.clone(), kept, births),
            archive,
            seen: BTreeMap::new(),
            round: None,
            checks: Checks::new(),
            trims: Trims::new(kept),
            bodies: None,
            whole: None,
            health: Health::Sending,
        }
    }

    /// The same, which send `bodies` too.
    #[must_use]
    pub fn with(mut self, bodies: Bodies) -> Self {
        self.bodies = Some(bodies);
        self
    }

    /// Begins a round of what `store` and `committees`, this node's replicas
    /// of BFT shards, hold, unless one is going on.
    pub async fn next(&mut self, store: &Store, committees: &Committees) -> Looked {
        let mut said = Vec::new();
        if let Some(round) = self.round.take_if(|round| round.is_finished()) {
            let ended = round.await.map(|(lines, ended)| {
                self.lines = lines;
                ended
            });
            said.extend(self.heard(ended));
        } else if self.round.is_some() {
            return Looked::Busy;
        }
        let replicas = store.replicas();
        let new = replicas.iter().map(|replica| replica.shard_id());
        let new = new.filter(|shard| !self.seen.contains_key(shard));
        self.checks.expect(new);
        said.extend(self.checks.next(&self.archive, &replicas).await);
        let trimming = Trimming::of(&led(&replicas), &of_all(committees));
        if let Some(trimming) = trimming {
            let bodies = self.bodies.as_ref();
            said.extend(self.trims.next(&self.archive, trimming, bodies).await);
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
        self.round = Some(tokio::spawn(async move {
            let _ticked = tokio::join!(ticked(idle), lines::ticked(resting));
            let namespaces = replicas.iter().map(|replica| replica.shard().namespace());
            let namespaces = namespaces.chain(of_all(&committees)).collect();
            let sending = move || {
                let bodies = bodies.map(|bodies| (bodies, reach));
                sent(&archive, node, &replicas, (bodies, &namespaces))
            };
            let sent = blocking(sending).await;
            let (lines, recorded) = recorded(lines, committees, now).await;
            (lines, sent.and_then(|sent| recorded.map(|()| sent)))
        }));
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

    /// Notes how a round `ended`: what to say of it.
    fn heard(&mut self, ended: Result<Result<Sent, Broken>, JoinError>) -> Option<String> {
        let failure = match ended {
            Ok(Ok(sent)) => {
                self.checks.expect(sent.bases);
                None
            }
            Ok(Err(error)) => Some(error.to_string()),
            Err(error) => Some(error.to_string()),
        };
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
    /// leads, unless a check is going on: what to say of the last.
    async fn next(&mut self, archive: &Archive, replicas: &[Arc<Replica>]) -> Option<String> {
        if let Some((_, going)) = &self.going
            && !going.is_finished()
        {
            return None;
        }
        let said = match self.going.take() {
            Some((shard, going)) => self.heard(shard, going.await),
            None => None,
        };
        let due = self.due.pop_first();
        let led = led(replicas);
        if let Some(shard) = due.filter(|shard| led.contains(shard)) {
            let audit = Audit::of(archive.clone());
            let going = tokio::task::spawn_blocking(move || audit.check(shard));
            self.going = Some((shard, going));
        }
        said
    }

    /// Notes how the check of `shard` `ended`: what to say of it. One that
    /// could not read the archive is made again after the next base.
    fn heard(
        &mut self,
        shard: ShardId,
        ended: Result<Result<Checkup, Broken>, JoinError>,
    ) -> Option<String> {
        match ended {
            Ok(Ok(Checkup::Checked(check))) => {
                // It may have more to check.
                let _new = self.due.insert(shard);
                unsound(&check).map(|said| format!("archive: {said}"))
            }
            Ok(Ok(Checkup::Pending)) => {
                let _new = self.due.insert(shard);
                None
            }
            Ok(Ok(_)) => None,
            Ok(Err(error)) => Some(format!("archive: {shard} was not checked: {error}")),
            Err(error) => Some(format!("archive: {shard} was not checked: {error}")),
        }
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

    /// Begins a trim, when the last ended and began long enough ago: what
    /// to say of that one.
    async fn next(
        &mut self,
        archive: &Archive,
        trimming: Trimming,
        bodies: Option<&Bodies>,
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
                Ok(Ok(())) => None,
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
        failed.map(|error| format!("archive: old files stay: {error}"))
    }
}

/// Sends to `archive` what the shards of `replicas`, those of `node`, applied
/// since the last round, once it sent those `bodies` of the namespaces that
/// are to go.
fn sent(
    archive: &Archive,
    node: NodeId,
    replicas: &[Arc<Replica>],
    (bodies, namespaces): (Option<(Bodies, Reach)>, &BTreeSet<NamespaceId>),
) -> Result<Sent, Broken> {
    let bodies = bodies.map_or(Ok(()), |(bodies, reach)| {
        bodies.send(archive.clone(), namespaces, reach)
    });
    // What the shards applied goes whether the bodies did or not.
    let sent = archive.round(node, replicas, Deadline::of(SystemTime::now()))?;
    bodies.map(|()| sent)
}

/// The namespaces of the shards of `committees`.
fn of_all(committees: &Committees) -> BTreeSet<NamespaceId> {
    let of = |replica: &Arc<BftReplica>| replica.shard().namespace();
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
    /// What a node that leads `led`, and holds BFT shards of the namespaces
    /// `ours`, trims, if anything.
    fn of(led: &BTreeSet<ShardId>, ours: &BTreeSet<NamespaceId>) -> Option<Self> {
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

    use oleaph_raft::{Archive, Broken, Check, Checkup, Deadline, Sent, Verdict};
    use oleaph_shard::{NamespaceId, ShardId};

    use super::{Archiving, Checks, Duty, Reach, TRIMMED, Those, Trimming, Trims, led_by};

    #[test]
    fn a_failure_is_told_once_and_so_is_its_end() {
        let mut archiving =
            Archiving::new(Archive::new(PathBuf::new()), Duration::ZERO, PathBuf::new());
        let failed = || Ok(Err(Broken::Io(io::Error::other("full"))));
        assert_eq!(
            archiving.heard(Ok(Ok(Sent::default()))),
            None,
            "as it should"
        );
        let told = archiving.heard(failed()).unwrap();
        assert!(told.contains("full"), "{told}");
        assert_eq!(archiving.heard(failed()), None, "still");
        let again = archiving.heard(Ok(Ok(Sent::default())));
        assert_eq!(again.as_deref(), Some("archive: sending again"));
        assert_eq!(archiving.heard(Ok(Ok(Sent::default()))), None);
    }

    #[test]
    fn a_check_tells_what_is_wrong_and_is_made_again_while_there_may_be_more() {
        let checked = |verdict| {
            let (from, to) = (Deadline::new(1_000), Deadline::new(2_000));
            Ok(Checkup::Checked(Check::new(
                ShardId::FIRST,
                from,
                to,
                verdict,
            )))
        };
        let unread = Err(Broken::Io(io::Error::other("gone")));
        let cases = [
            (Ok(Checkup::Clear), None, false),
            (Ok(Checkup::Pending), None, true),
            (checked(Verdict::Sound), None, true),
            (
                checked(Verdict::Unsound("astray".into())),
                Some("astray"),
                true,
            ),
            (unread, Some("gone"), false),
        ];
        for (ended, says, again) in cases {
            let case = format!("{ended:?}");
            let mut checks = Checks {
                due: BTreeSet::new(),
                going: None,
            };
            let told = checks.heard(ShardId::FIRST, Ok(ended));
            assert_eq!(told.is_some(), says.is_some(), "{case}: {told:?}");
            assert!(
                told.unwrap_or_default().contains(says.unwrap_or_default()),
                "{case}"
            );
            assert_eq!(checks.due.contains(&ShardId::FIRST), again, "{case}");
        }
    }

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
        let all = || Trimming(Those::Every(BTreeSet::new()));
        let mut trims = Trims::new(Duration::from_secs(60));
        assert_eq!(trims.next(&archive, all(), None).await, None);
        let began = trims.last;
        while trims
            .going
            .as_ref()
            .is_some_and(|going| !going.is_finished())
        {
            tokio::task::yield_now().await;
        }
        assert_eq!(std::fs::read_dir(&base).unwrap().count(), 1, "the last");
        let told = trims.next(&archive, all(), None).await.unwrap();
        assert!(told.contains("damaged"), "the last is empty: {told}");
        assert_eq!((trims.last, trims.going.is_some()), (began, false), "soon");
        trims.last = began.and_then(|began| began.checked_sub(TRIMMED));
        assert_eq!(trims.next(&archive, all(), None).await, None);
        assert!(trims.going.is_some(), "an hour later");
    }

    #[test]
    fn a_round_sends_every_body_once_a_day() {
        let mut archiving =
            Archiving::new(Archive::new(PathBuf::new()), Duration::ZERO, PathBuf::new());
        let now = SystemTime::UNIX_EPOCH;
        assert_eq!(archiving.reach(now), Reach::Whole, "the first");
        assert_eq!(archiving.reach(now), Reach::Fresh);
        let tomorrow = now + Duration::from_hours(24);
        assert_eq!(archiving.reach(tomorrow), Reach::Whole);
    }

    #[test]
    fn a_node_trims_the_archive_or_its_committees_bodies() {
        let (meta, first) = ([ShardId::META].into(), [ShardId::FIRST].into());
        let (none, ours) = (BTreeSet::new(), BTreeSet::from([NamespaceId::new(7)]));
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
