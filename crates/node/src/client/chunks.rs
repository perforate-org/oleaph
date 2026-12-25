//! The chunks a node keeps beside its replicas: what it answers of them,
//! and what it does, on its own, for them to stay whole and where their
//! shards are ([`Mending`]).

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use oleaph_client::{Chunk, ChunkName, Client, Shards as _};
use oleaph_consensus::NodeId;
use oleaph_metrics::{Exposition, Values};
use oleaph_net::{Near, Wall};
use oleaph_objects::{Depot, Mended, Mending};
use oleaph_shard::{NamespaceId, ShardId};

use tokio::time::Instant;

/// How often a node looks at which shards it holds: a chunk is pulled this
/// soon after its shard came.
const LOOK_EVERY: Duration = Duration::from_secs(10);

/// How often a node mends the chunks of a namespace whose shards stay.
const MEND_EVERY: Duration = Duration::from_secs(3600);

/// How long a node waits, at first, to mend again the chunks of a namespace
/// that it could not mend whole. Each time in a row doubles it, up to
/// [`MEND_EVERY`].
const MEND_AGAIN: Duration = LOOK_EVERY;

/// How long a node scrubs one of the 256 shares of its chunks: it reads
/// them all in 32 days.
const SCRUB_EVERY: Duration = Duration::from_secs(3 * 3600);

/// The chunks a node keeps beside its replicas, in its directory.
#[derive(Debug)]
pub struct Chunks {
    depot: Arc<Depot>,
    tally: Mutex<Tally>,
}

impl Chunks {
    /// The chunks kept under `dir`.
    ///
    /// # Errors
    ///
    /// When it cannot make `dir`.
    pub fn open(dir: &Path) -> io::Result<Self> {
        Ok(Self {
            depot: Arc::new(Depot::open(dir)?),
            tally: Mutex::default(),
        })
    }

    /// The chunks themselves.
    #[must_use]
    pub fn depot(&self) -> Arc<Depot> {
        Arc::clone(&self.depot)
    }

    /// Starts mending the chunks of each namespace that the node `me` keeps
    /// chunks or holds a shard of, reading the catalogs and reaching the
    /// other nodes through `client`, and scrubbing them all. It stops when
    /// dropped.
    #[must_use]
    pub fn tidy(self: Arc<Self>, me: NodeId, client: Client<Near, Wall>) -> Tidying {
        let task = tokio::spawn(async move {
            tokio::join!(self.mend(me, &client), self.scrub());
        });
        Tidying { task }
    }

    /// Mends the namespaces that are due, for good.
    async fn mend(&self, me: NodeId, client: &Client<Near, Wall>) {
        let mut rounds = Rounds::default();
        let began = Instant::now();
        let mut every = tokio::time::interval(LOOK_EVERY);
        loop {
            let _at = every.tick().await;
            // A look that learned nothing new goes by what it knew.
            let _learned = client.learn().await;
            let Ok(kept) = self.depot.namespaces() else {
                continue;
            };
            for namespace in rounds.due(holding(me, client, kept), began.elapsed()) {
                let mended = self.round(me, client, namespace).await;
                rounds.ended(namespace, mended.as_ref(), began.elapsed());
            }
        }
    }

    /// Mends the chunks of `namespace` once, and counts what it came to:
    /// `None` when it could not read what they are.
    async fn round(
        &self,
        me: NodeId,
        client: &Client<Near, Wall>,
        namespace: NamespaceId,
    ) -> Option<Mended> {
        let mending = Mending::new(client, &self.depot, me);
        let mended = mending.mend(namespace, SystemTime::now()).await.ok()?;
        let mut tally = self.tally.lock().unwrap_or_else(PoisonError::into_inner);
        tally.note(namespace, mended);
        drop(tally);
        Some(mended)
    }

    /// Scrubs a share of the chunks after another, for good.
    async fn scrub(&self) {
        let mut every = tokio::time::interval(SCRUB_EVERY);
        let mut turn = share(SystemTime::now());
        loop {
            let _at = every.tick().await;
            let share = turn;
            turn = turn.wrapping_add(1);
            let depot = Arc::clone(&self.depot);
            // What was not read is read when its turn comes again.
            drop(tokio::task::spawn_blocking(move || depot.scrub(share)).await);
        }
    }

    /// What became of the chunks, as a page of metrics.
    #[must_use]
    pub fn metrics(&self) -> String {
        let tally = self.tally.lock().unwrap_or_else(PoisonError::into_inner);
        tally.page(self.depot.rotted())
    }
}

/// The share of the chunks to scrub at `now`, by the first byte of their
/// names: as the clock says, so that a node that starts again goes on
/// where it was.
fn share(now: SystemTime) -> u8 {
    let since = now.duration_since(UNIX_EPOCH).unwrap_or_default();
    let turn = since.as_secs().checked_div(SCRUB_EVERY.as_secs());
    let [first, ..] = turn.unwrap_or_default().to_le_bytes();
    first
}

/// The shards the node `me` holds of each namespace, as `client` knows
/// them, and none of each of `kept` that it holds none of.
fn holding(
    me: NodeId,
    client: &Client<Near, Wall>,
    kept: Vec<NamespaceId>,
) -> BTreeMap<NamespaceId, BTreeSet<ShardId>> {
    let mut holding: BTreeMap<_, BTreeSet<ShardId>> =
        kept.into_iter().map(|id| (id, BTreeSet::new())).collect();
    for shard in client.shards() {
        let holders = client.holders(shard.id());
        if holders.is_some_and(|holders| holders.contains(&me)) {
            let _new = holding
                .entry(shard.namespace())
                .or_default()
                .insert(shard.id());
        }
    }
    holding
}

/// When the chunks of each namespace are mended next, on a clock that
/// starts with the rounds.
#[derive(Debug, Default)]
struct Rounds(BTreeMap<NamespaceId, Round>);

/// When the chunks of a namespace are mended next, and why.
#[derive(Debug)]
struct Round {
    /// The shards of it that the node held when it looked last.
    holding: BTreeSet<ShardId>,
    /// When, on the clock the rounds go by.
    due: Duration,
    /// How long to wait after a round that does not mend them whole.
    again: Duration,
}

impl Rounds {
    /// The namespaces of `held`, the shards of each that the node holds,
    /// that are due at `now`: one it did not hold these shards of when
    /// asked last, or whose wait is over.
    fn due(
        &mut self,
        held: BTreeMap<NamespaceId, BTreeSet<ShardId>>,
        now: Duration,
    ) -> Vec<NamespaceId> {
        self.0.retain(|namespace, _| held.contains_key(namespace));
        let mut due = Vec::new();
        for (namespace, holding) in held {
            let waits = self
                .0
                .get(&namespace)
                .is_some_and(|round| round.holding == holding && round.due > now);
            if waits {
                continue;
            }
            due.push(namespace);
            let round = self.0.entry(namespace).or_insert_with(|| Round {
                holding: BTreeSet::new(),
                due: now,
                again: MEND_AGAIN,
            });
            if round.holding != holding {
                round.holding = holding;
                round.again = MEND_AGAIN;
            }
        }
        due
    }

    /// Notes that a round of `namespace` ended at `now`, and what it came
    /// to, if it read the catalog.
    fn ended(&mut self, namespace: NamespaceId, mended: Option<&Mended>, now: Duration) {
        let Some(round) = self.0.get_mut(&namespace) else {
            return;
        };
        let wait = if mended.is_some_and(Mended::is_whole) {
            round.again = MEND_AGAIN;
            MEND_EVERY
        } else {
            let wait = round.again;
            round.again = wait.saturating_mul(2).min(MEND_EVERY);
            wait
        };
        round.due = now.saturating_add(wait);
    }
}

/// What the rounds came to since the node started.
#[derive(Debug, Default)]
struct Tally {
    swept: u64,
    pulled: u64,
    left: u64,
    /// What the last round of each namespace came to.
    last: BTreeMap<NamespaceId, Mended>,
}

const LACKING: Values = Values::gauge(
    "oleaph_chunks_lacking",
    "Chunks of large objects this node is to keep and could not get from any node.",
);
const STAYING: Values = Values::gauge(
    "oleaph_chunks_staying",
    "Chunks this node is not to keep, whose holders did not all say that they have them.",
);
const PULLED: Values = Values::counter(
    "oleaph_chunks_pulled_total",
    "Chunks this node lacked and got from another node.",
);
const LEFT: Values = Values::counter(
    "oleaph_chunks_left_total",
    "Chunks this node let go of, as others hold their shard now.",
);
const SWEPT: Values = Values::counter(
    "oleaph_chunks_swept_total",
    "Chunks this node removed, as no object is made of them.",
);
const ROTTED: Values = Values::counter(
    "oleaph_chunks_rotted_total",
    "Chunks this node removed, as their bytes had changed on its disk.",
);

impl Tally {
    /// Counts what a round of `namespace` came to.
    fn note(&mut self, namespace: NamespaceId, mended: Mended) {
        self.swept = self.swept.saturating_add(mended.swept());
        self.pulled = self.pulled.saturating_add(mended.pulled());
        self.left = self.left.saturating_add(mended.left());
        let _last = self.last.insert(namespace, mended);
    }

    /// Its page of metrics, of a node that found `rotted` chunks bad.
    fn page(&self, rotted: u64) -> String {
        let sum = |of: fn(&Mended) -> u64| self.last.values().map(of).fold(0, u64::saturating_add);
        let mut out = Exposition::default();
        for (family, value) in [
            (LACKING, sum(Mended::lacking)),
            (STAYING, sum(Mended::staying)),
            (PULLED, self.pulled),
            (LEFT, self.left),
            (SWEPT, self.swept),
            (ROTTED, rotted),
        ] {
            out.value(&family, &[], value);
        }
        out.into_text()
    }
}

/// Mends and scrubs the chunks a node keeps, now and then, as
/// [`Chunks::tidy`] says. It stops when dropped.
#[derive(Debug)]
pub struct Tidying {
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Tidying {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl oleaph_net::Holding for Chunks {
    fn hold(&self, namespace: NamespaceId, chunk: &Chunk) -> io::Result<()> {
        self.depot.hold(namespace, chunk)
    }

    fn chunk(&self, namespace: NamespaceId, name: ChunkName) -> io::Result<Option<Chunk>> {
        self.depot.chunk(namespace, name)
    }

    fn affirm(&self, namespace: NamespaceId, name: ChunkName) -> io::Result<Option<ChunkName>> {
        self.depot.affirm(namespace, name)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::time::{Duration, UNIX_EPOCH};

    use oleaph_client::Chunk;
    use oleaph_net::Holding as _;
    use oleaph_objects::Mended;
    use oleaph_shard::{NamespaceId, ShardId};

    use super::{Chunks, MEND_AGAIN, MEND_EVERY, Rounds, SCRUB_EVERY, Tally, Tidying, share};

    const NOTES: NamespaceId = NamespaceId::new(7);

    fn holding(shards: &[u64]) -> BTreeMap<NamespaceId, BTreeSet<ShardId>> {
        let shards = shards.iter().copied().map(ShardId::new).collect();
        BTreeMap::from([(NOTES, shards)])
    }

    #[test]
    fn a_namespace_is_due_each_hour_and_as_soon_as_its_shards_change() {
        let mut rounds = Rounds::default();
        let start = Duration::from_secs(5);
        let hour = start.saturating_add(MEND_EVERY);
        let before = hour.saturating_sub(Duration::from_secs(1));
        assert_eq!(rounds.due(holding(&[1]), start), [NOTES], "at first");
        rounds.ended(NOTES, Some(&Mended::default()), start);
        assert_eq!(rounds.due(holding(&[1]), before), []);
        assert_eq!(rounds.due(holding(&[1]), hour), [NOTES], "hourly");
        rounds.ended(NOTES, Some(&Mended::default()), start);
        assert_eq!(rounds.due(holding(&[1, 2]), start), [NOTES], "one came");
        rounds.ended(NOTES, Some(&Mended::default()), start);
        assert_eq!(rounds.due(holding(&[1, 2]), start), []);
        assert_eq!(rounds.due(holding(&[]), start), [NOTES], "both left");
        assert_eq!(rounds.due(BTreeMap::new(), start), []);
        assert!(rounds.0.is_empty(), "nothing kept of it");
    }

    #[test]
    fn a_round_that_failed_is_made_again_later_and_later() {
        let mut rounds = Rounds::default();
        let start = Duration::from_secs(5);
        assert_eq!(rounds.due(holding(&[1]), start), [NOTES]);
        let mut waits = Vec::new();
        for _ in 0..10 {
            rounds.ended(NOTES, None, start);
            waits.push(rounds.0[&NOTES].due.saturating_sub(start).as_secs());
        }
        assert_eq!(waits, [10, 20, 40, 80, 160, 320, 640, 1280, 2560, 3600]);
        rounds.ended(NOTES, Some(&Mended::default()), start);
        assert_eq!(rounds.0[&NOTES].again, MEND_AGAIN, "from the start");
        rounds.ended(NOTES, None, start);
        assert_eq!(rounds.due(holding(&[2]), start), [NOTES]);
        assert_eq!(rounds.0[&NOTES].again, MEND_AGAIN, "for other shards");
    }

    #[test]
    fn each_share_is_scrubbed_in_turn() {
        assert_eq!(SCRUB_EVERY * 256, Duration::from_secs(32 * 24 * 3600));
        let at = |turn: u32| share(UNIX_EPOCH + SCRUB_EVERY * turn);
        assert_eq!([at(0), at(1), at(255), at(256)], [0, 1, 255, 0]);
        assert_eq!(share(UNIX_EPOCH + SCRUB_EVERY / 2), 0);
    }

    #[test]
    fn the_page_counts_from_zero() {
        let mut tally = Tally::default();
        tally.note(NOTES, Mended::default());
        let page = tally.page(3);
        let lines: Vec<_> = page.lines().filter(|line| !line.starts_with('#')).collect();
        assert_eq!(
            lines,
            [
                "oleaph_chunks_lacking 0",
                "oleaph_chunks_staying 0",
                "oleaph_chunks_pulled_total 0",
                "oleaph_chunks_left_total 0",
                "oleaph_chunks_swept_total 0",
                "oleaph_chunks_rotted_total 3",
            ]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn what_rotted_is_found_in_a_cycle() {
        let dir = tempfile::tempdir().unwrap();
        let chunks = Chunks::open(dir.path()).unwrap();
        let chunk = Chunk::new(b"whole".to_vec()).unwrap();
        let name = chunk.name();
        assert_eq!(chunks.affirm(NOTES, name).unwrap(), None, "not yet");
        chunks.hold(NOTES, &chunk).unwrap();
        assert_eq!(chunks.affirm(NOTES, name).unwrap(), Some(name));
        assert_eq!(chunks.chunk(NOTES, name).unwrap(), Some(chunk));
        let hex = name.to_string();
        let shelf = dir.path().join("7").join(hex.get(..2).unwrap());
        std::fs::write(shelf.join(&hex), b"rot").unwrap();
        let cycle = tokio::time::timeout(SCRUB_EVERY * 256, chunks.scrub());
        assert!(cycle.await.is_err(), "it goes on");
        let page = chunks.metrics();
        assert!(page.contains("oleaph_chunks_rotted_total 1\n"), "{page}");
        assert_eq!(chunks.chunk(NOTES, name).unwrap(), None, "gone");
    }

    #[tokio::test]
    async fn tidying_stops_once_dropped() {
        let (held, let_go) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            let _held = held;
            std::future::pending::<()>().await;
        });
        drop(Tidying { task });
        assert!(
            tokio::time::timeout(Duration::from_secs(10), let_go)
                .await
                .is_ok_and(|ended| ended.is_err()),
            "stopped"
        );
    }
}
