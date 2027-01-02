//! Bringing spaces back as they were from this node's records.
//!
//! The owner of a space that shares its shard with others has the directory
//! bring it back as it was at a moment
//! ([`Ask::Recall`](oleaph_meta::tenants::Ask::Recall)). Another shard then takes
//! what the one that had it held of it, which that may not hold any more: a node
//! that keeps a [record](Chronicle) of that one plays its heights again, and
//! shows the other what comes of them. Nobody has to believe the node, since
//! whoever decided the shard then signed it.
//!
//! Each node that has a record does, as none knows which others do: one that comes
//! second finds it done. It plays one shard at a time, on a thread that gives way
//! to all else, and keeps the keys in files meanwhile.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use oleaph_bft::dag::Recollection;
use oleaph_bft::{KeysIn, Ledger, Slack, Time, Vouchers};
use oleaph_charter::{Charter, Keeps};
use oleaph_client::{Client, Returning, Unopened};
use oleaph_hands::give_way;
use oleaph_net::{Near, Wall};
use oleaph_raft::{Archive, Broken};
use oleaph_shard::ShardId;
use tokio::sync::oneshot;
use tokio::task::JoinSet;
use tokio::time::Instant;

use crate::charter::founding;
use crate::charter::past::chronicle::{Chronicle, Untold};
use crate::complaints::complain;

/// How often a node looks for spaces to bring back.
const EVERY: Duration = Duration::from_secs(5);

/// How long it waits before it tries one again that it could not.
const AGAIN: Duration = Duration::from_secs(600);

/// How many spaces that were on one shard it sees to at a time.
const MOST: u64 = 64;

/// The folder it plays in, beside its replicas.
const PLAYED: &str = "played";

/// Why a node does not bring a space back.
#[derive(Debug, thiserror::Error)]
enum Unreturned {
    /// Its records do not show the shard as it was.
    #[error(transparent)]
    Untold(#[from] Untold),
    /// They do not reach the moment yet.
    #[error("the record of {0} does not reach the moment yet")]
    Early(ShardId),
    /// The shard that is to take it does not.
    #[error(transparent)]
    Untaken(#[from] Unopened),
    /// The thread that plays ended early.
    #[error("the record was not played to its end")]
    Ended,
}

impl From<io::Error> for Unreturned {
    fn from(error: io::Error) -> Self {
        Self::Untold(Broken::Io(error).into())
    }
}

/// The task of a node that does so. Dropping it ends that.
#[derive(Debug)]
pub struct Returns {
    _task: JoinSet<()>,
}

impl Returns {
    /// Starts to look for spaces to bring back from `archive`, in the directories
    /// that the shared shards follow which `charters` are of, with `client`, which
    /// signs and believes those. The node keeps its data in `dir`.
    ///
    /// # Errors
    ///
    /// When a charter does not read.
    pub fn start(
        client: Client<Near, Wall>,
        archive: Archive,
        (charters, dir): (&[PathBuf], &Path),
    ) -> Result<Self, oleaph_charter::Error> {
        let mut shared = Vec::new();
        for path in charters {
            let charter = Charter::read(path)?;
            if let Keeps::Shared(rules) = charter.keeps() {
                shared.push((rules.directory(), charter, path.clone()));
            }
        }
        let past = Past {
            archive,
            shared: shared.into(),
            dir: dir.join(PLAYED),
        };
        let mut task = JoinSet::new();
        if !past.shared.is_empty() {
            let round = Round {
                client,
                past,
                failed: Failed::default(),
            };
            let _abort = task.spawn(round.go_on());
        }
        Ok(Self { _task: task })
    }
}

/// What a node brings back, a look at a time.
#[derive(Debug)]
struct Round {
    client: Client<Near, Wall>,
    past: Past,
    failed: Failed,
}

/// Which shard, as it was as the second of a moment began.
type Sought = (ShardId, Time);

/// What was sought in vain lately, and when.
#[derive(Debug, Default)]
struct Failed(Vec<(Sought, Instant)>);

impl Failed {
    fn add(&mut self, sought: Sought) {
        self.0.push((sought, Instant::now()));
    }

    /// Whether `sought` is to wait before it is tried again.
    fn holds(&mut self, sought: Sought) -> bool {
        self.0.retain(|(_, at)| at.elapsed() < AGAIN);
        self.0.iter().any(|(failed, _)| *failed == sought)
    }
}

/// What came of what was sought last.
#[derive(Debug)]
struct Last<T> {
    sought: Sought,
    past: T,
}

impl<T> Last<T> {
    /// What came of it, if that was `sought`.
    fn of(self, sought: Sought) -> Option<T> {
        (self.sought == sought).then_some(self.past)
    }
}

impl Round {
    /// Looks for spaces to bring back again and again.
    async fn go_on(mut self) {
        loop {
            Box::pin(self.next()).await;
            tokio::time::sleep(EVERY).await;
        }
    }

    /// Brings back what there is to.
    async fn next(&mut self) {
        let Ok(recorded) = self.past.recorded() else {
            // The rounds that record tell of it.
            return;
        };
        let directories: BTreeSet<_> = self.past.directories().collect();
        for directory in directories {
            let lodging = self.client.lodging();
            let Ok(mut returning) = lodging.returning(directory, (&recorded, MOST)).await else {
                continue;
            };
            // Those of one moment come from one state.
            returning.sort_by_key(|one| (one.from().shard(), one.from().at()));
            let mut last = None;
            for one in returning {
                last = Box::pin(self.bring(directory, &one, last)).await;
            }
        }
    }

    /// Brings `returning` back from what `last` gave, if it is of the same, or else
    /// from what a record gives: that, for the next.
    async fn bring(
        &mut self,
        directory: ShardId,
        returning: &Returning,
        last: Option<Last<Recollection>>,
    ) -> Option<Last<Recollection>> {
        let from = returning.from();
        let sought = (from.shard(), Time::at(from.at()));
        if self.failed.holds(sought) {
            return last;
        }
        let played = match last.and_then(|last| last.of(sought)) {
            Some(past) => Ok(past),
            None => self.past.played(sought).await,
        };
        let brought = match played {
            Ok(past) => {
                let brought = self.client.lodging();
                let brought = brought.bring_back(directory, returning, &past).await;
                brought.map(|()| past).map_err(Unreturned::from)
            }
            Err(why) => Err(why),
        };
        match brought {
            Ok(past) => Some(Last { sought, past }),
            // The clock of a shard that nobody writes to rests: it is to go past the
            // moment, and the record gets that before one of the next looks.
            Err(Unreturned::Early(shard)) => {
                let _did = self.client.rouse(shard, from.at()).await;
                None
            }
            Err(why) => {
                self.failed.add(sought);
                let shard = from.shard();
                let told = format!("a space does not come back as it was on {shard}: {why}");
                drop(complain(&told).await);
                None
            }
        }
    }
}

/// Whether a record that leaves nothing out before `until` shows its shard as it
/// was as the second of `at` began.
const fn reaches(until: Time, at: Time) -> bool {
    until.second() >= at.second()
}

/// The records of a node, and what it takes to play them.
#[derive(Debug, Clone)]
struct Past {
    archive: Archive,
    /// The charters of shared shards, each with its directory, and where it is.
    shared: Arc<[(ShardId, Charter, PathBuf)]>,
    /// Where it plays: nothing else is there.
    dir: PathBuf,
}

impl Past {
    fn directories(&self) -> impl Iterator<Item = ShardId> {
        self.shared.iter().map(|(directory, ..)| *directory)
    }

    /// The shards of which there is a record.
    fn recorded(&self) -> Result<BTreeSet<ShardId>, Broken> {
        let all = Chronicle::all(&self.archive)?;
        Ok(all.iter().map(Chronicle::shard).collect())
    }

    /// A shard as it was as the second of a moment began, as the first record that
    /// shows it does, played on a thread of its own.
    async fn played(&self, sought: Sought) -> Result<Recollection, Unreturned> {
        let (past, (told, played)) = (self.clone(), oneshot::channel());
        let play = move || {
            give_way();
            // Nobody waits for it any more once the node stops.
            drop(told.send(past.play(sought)));
        };
        let name = "oleaph-returns".to_owned();
        let _detached = std::thread::Builder::new().name(name).spawn(play)?;
        played.await.map_err(|_| Unreturned::Ended)?
    }

    fn play(&self, (shard, at): Sought) -> Result<Recollection, Unreturned> {
        let mut untold = Unreturned::Untold(Untold::Late(shard));
        for (chronicle, ledger, vouchers) in self.beginnings(shard)? {
            let covered = chronicle.covered().map_err(Untold::from)?;
            if !covered.is_some_and(|covered| reaches(covered.until(), at)) {
                untold = Unreturned::Early(shard);
                continue;
            }
            self.clear()?;
            let ledger = ledger.keeping_in(KeysIn::Files(Slack::DEFAULT));
            let ledger = ledger.housed(&self.dir)?;
            let lineage = chronicle.lineage(vouchers);
            let past = lineage.and_then(|all| chronicle.recollect(&ledger, &all, at));
            match past {
                // One that holds nothing of then says less than any other.
                Err(Untold::Late(_)) => {}
                Err(why) => untold = why.into(),
                Ok(past) => return Ok(past),
            }
        }
        Err(untold)
    }

    /// An empty folder to play in.
    fn clear(&self) -> io::Result<()> {
        if self.dir.try_exists()? {
            fs::remove_dir_all(&self.dir)?;
        }
        fs::create_dir_all(&self.dir)
    }

    /// The records there may be of `shard`, each with what the shard started from
    /// and who decided its first epoch: as its charter says, or, of one that was
    /// founded beside another, as the record does. What comes of a record shows
    /// whether that is true.
    fn beginnings(&self, shard: ShardId) -> Result<Vec<(Chronicle, Ledger, Vouchers)>, Untold> {
        let broken = |error| Untold::from(Broken::Io(error));
        let mut beginnings = Vec::new();
        for (_, charter, path) in self.shared.iter() {
            if charter.shard() != shard {
                continue;
            }
            // A node that came later may have no state to found it with.
            let Ok(state) = founding::state(charter, path) else {
                continue;
            };
            let vouchers = founding::vouchers(charter);
            let chronicle = Chronicle::of(self.archive.clone(), shard, vouchers.domain());
            let ledger = founding::ledger(charter, state).map_err(broken)?;
            beginnings.push((chronicle, ledger, vouchers));
        }
        for chronicle in Chronicle::all(&self.archive)? {
            if chronicle.shard() != shard {
                continue;
            }
            let Some(told) = chronicle.told()? else {
                continue;
            };
            let born = chronicle.born()?;
            for (_, charter, _) in self.shared.iter() {
                let ledger = founding::descendant(charter, shard, born.clone());
                let ledger = ledger.map_err(broken)?;
                beginnings.push((chronicle.clone(), ledger, told.vouchers().clone()));
            }
        }
        Ok(beginnings)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_crypto::{KeyPurpose, NodeSecret};
    use oleaph_storage::SpaceId;

    use super::*;
    use crate::charter::past::chronicle::Told;

    const SHARD: ShardId = ShardId::new(40);
    const BESIDE: ShardId = ShardId::new(41);

    /// The moment `nanos` after the second `second` begins.
    fn moment(second: u64, nanos: u64) -> Time {
        let began = second.checked_mul(1_000_000_000).unwrap();
        Time::new(began.checked_add(nanos).unwrap())
    }

    #[tokio::test(start_paused = true)]
    async fn what_was_sought_in_vain_waits_before_it_is_tried_again() {
        let mut failed = Failed::default();
        let sought = (SHARD, moment(3, 0));
        assert!(!failed.holds(sought));
        failed.add(sought);
        assert!(failed.holds(sought));
        assert!(!failed.holds((BESIDE, moment(3, 0))));
        assert!(!failed.holds((SHARD, moment(4, 0))));
        tokio::time::advance(AGAIN.saturating_sub(Duration::from_nanos(1))).await;
        assert!(failed.holds(sought));
        tokio::time::advance(Duration::from_nanos(1)).await;
        assert!(!failed.holds(sought), "it may have come meanwhile");
    }

    #[test]
    fn only_what_is_sought_again_comes_of_the_last() {
        let last = || Last {
            sought: (SHARD, moment(3, 0)),
            past: "then",
        };
        assert_eq!(last().of((SHARD, moment(3, 0))), Some("then"));
        assert_eq!(last().of((SHARD, moment(4, 0))), None);
        assert_eq!(last().of((BESIDE, moment(3, 0))), None);
    }

    #[test]
    fn a_record_reaches_a_moment_once_it_shows_any_of_its_second() {
        assert!(!reaches(moment(2, 999_999_999), moment(3, 0)));
        assert!(reaches(moment(3, 0), moment(3, 5)));
        assert!(reaches(moment(4, 0), moment(3, 5)));
    }

    #[test]
    fn a_shard_begins_as_its_own_charter_and_records_say() {
        let dir = tempfile::tempdir().unwrap();
        let key = |purpose| NodeSecret::from_seed([1; 32]).public_key(purpose);
        let (transport, vote) = (key(KeyPurpose::Transport), key(KeyPurpose::Enrolment));
        let member = format!("member 1 127.0.0.1:7000 {transport} {vote} alice");
        let charter = Charter::parse(&format!("shard 40\n{member}")).unwrap();
        let archive = Archive::new(dir.path().join("archive"));
        // One that was founded beside it, whose record says who decided it.
        let vouchers = Vouchers::first(BESIDE, charter.first());
        let beside = Chronicle::of(archive.clone(), BESIDE, vouchers.domain());
        let told = Told::new(SpaceId::DEFAULT, vouchers);
        beside.begin(&told, None).unwrap();

        let past = Past {
            archive,
            shared: Arc::new([(ShardId::new(50), charter, dir.path().join("charter"))]),
            dir: dir.path().join(PLAYED),
        };
        for shard in [SHARD, BESIDE] {
            let beginnings = past.beginnings(shard).unwrap();
            let of = beginnings
                .iter()
                .map(|(chronicle, ledger, _)| (chronicle.shard(), ledger.shard().id()));
            assert_eq!(of.collect::<Vec<_>>(), [(shard, shard)]);
        }
    }
}
