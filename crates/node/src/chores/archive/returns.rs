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
use std::io::{self, ErrorKind};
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

use crate::charter::chronicle::{Chronicle, Untold};
use crate::charter::founding;
use crate::complaints::complain;

/// How often a node looks for spaces to bring back.
const EVERY: Duration = Duration::from_secs(5);

/// How long it waits before it tries one again that it could not.
const AGAIN: Duration = Duration::from_secs(10 * 60);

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
                failed: Vec::new(),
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
    /// Which shard it sought in vain lately, as it was at which moment, and when.
    failed: Vec<((ShardId, Time), Instant)>,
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
        last: Option<Played>,
    ) -> Option<Played> {
        let from = returning.from();
        let sought = (from.shard(), Time::at(from.at()));
        self.failed.retain(|(_, at)| at.elapsed() < AGAIN);
        if self.failed.iter().any(|(failed, _)| *failed == sought) {
            return last;
        }
        let played = match last.filter(|(of, _)| *of == sought) {
            Some((_, past)) => Ok(past),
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
            Ok(past) => Some((sought, past)),
            // The clock of a shard that nobody writes to rests: it is to go past the
            // moment, and the record gets that before one of the next looks.
            Err(Unreturned::Early(shard)) => {
                let _did = self.client.rouse(shard, from.at()).await;
                None
            }
            Err(why) => {
                self.failed.push((sought, Instant::now()));
                let shard = from.shard();
                let told = format!("a space does not come back as it was on {shard}: {why}");
                drop(complain(&told).await);
                None
            }
        }
    }
}

/// A shard as it was, and what was sought of it.
type Played = ((ShardId, Time), Recollection);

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
    async fn played(&self, sought: (ShardId, Time)) -> Result<Recollection, Unreturned> {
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

    fn play(&self, (shard, at): (ShardId, Time)) -> Result<Recollection, Unreturned> {
        let mut untold = Unreturned::Untold(Untold::Late(shard));
        for (chronicle, ledger, vouchers) in self.beginnings(shard)? {
            let covered = chronicle.covered().map_err(Untold::from)?;
            if covered.is_none_or(|covered| covered.until().second() < at.second()) {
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
        match fs::remove_dir_all(&self.dir) {
            Err(error) if error.kind() != ErrorKind::NotFound => return Err(error),
            Ok(()) | Err(_) => {}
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
