//! The chunks a node keeps beside its replicas.
//!
//! What it answers of them, what it does, on its own, for them to stay whole
//! and with the nodes that are to keep them ([`Mending`]), and how it finds
//! out whether the others do ([`Auditing`]).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use oleaph_client::{Audited, ChunkName, Client, Direct, Part, Shards, Share, Stake};
use oleaph_consensus::NodeId;
use oleaph_meta::Assurance;
use oleaph_metrics::{Exposition, Label, Values};
use oleaph_net::{Near, Offer, Wall};
use oleaph_objects::{Auditing, Audits, Depot, Doubts, Marked, Mended, Mending, Seed};
use oleaph_shard::NamespaceId;
use tokio::time::Instant;

/// How often a node looks at which shards it holds, and whether it is to keep
/// pieces: a chunk is pulled this soon after its shard came.
const LOOK_EVERY: Duration = Duration::from_secs(10);

/// How often a node mends the chunks of a namespace whose shards, and those
/// that keep its pieces, stay.
const MEND_EVERY: Duration = Duration::from_secs(3600);

/// How long a node waits, at first, to mend again the chunks of a namespace
/// that it could not mend whole. Each time in a row doubles it, up to
/// [`MEND_EVERY`].
const MEND_AGAIN: Duration = LOOK_EVERY;

/// How long a node scrubs one of the 256 shares of its chunks: it reads
/// them all in 32 days.
const SCRUB_EVERY: Duration = Duration::from_secs(3 * 3600);

/// The chunks a node keeps beside its replicas, in its directory, and `S`
/// that it reaches its cluster through.
#[derive(Debug)]
pub struct Chunks<S = Client<Near, Wall>> {
    depot: Arc<Depot>,
    offer: Offer,
    tally: Mutex<Tally>,
    /// What says how each namespace is kept, once the node mends.
    client: OnceLock<Arc<S>>,
}

impl<S: Shards> Chunks<S> {
    /// The chunks kept under `dir`, by a node that `offer`s to keep pieces
    /// of those of other shards or not.
    ///
    /// # Errors
    ///
    /// When it cannot make `dir`.
    pub fn open(dir: &Path, offer: Offer) -> io::Result<Self> {
        Ok(Self {
            depot: Arc::new(Depot::open(dir)?),
            offer,
            tally: Mutex::default(),
            client: OnceLock::new(),
        })
    }

    /// How `namespace` is kept, as far as the node can tell. It waits for what
    /// another node says of one it does not know, so it is not for the
    /// runtime's own threads.
    fn assurance(&self, namespace: NamespaceId) -> Option<Assurance> {
        let client = self.client.get()?;
        client.assurance(namespace).or_else(|| {
            let runtime = tokio::runtime::Handle::try_current().ok()?;
            let _learned = runtime.block_on(client.refresh());
            client.assurance(namespace)
        })
    }

    /// The chunks themselves.
    #[must_use]
    pub fn depot(&self) -> Arc<Depot> {
        Arc::clone(&self.depot)
    }
}

impl Chunks {
    /// Starts mending the chunks of each namespace that the node `me` keeps
    /// chunks or holds a shard of, or is to keep pieces of, reading the
    /// catalogs and reaching the other nodes through `client`, and scrubbing
    /// them all. It stops when dropped.
    #[must_use]
    pub fn tidy(self: Arc<Self>, me: NodeId, client: Client<Near, Wall>) -> Tidying {
        let client = Arc::new(client);
        let _first = self.client.set(Arc::clone(&client));
        let task = tokio::spawn(async move {
            tokio::join!(self.mend(me, &client), self.scrub());
        });
        Tidying { task }
    }

    /// Mends the namespaces that are due, for good.
    async fn mend(&self, me: NodeId, client: &Client<Near, Wall>) {
        let mut rounds = Rounds::default();
        let mut doubts = BTreeMap::<NamespaceId, Doubts>::new();
        let began = Instant::now();
        let mut every = tokio::time::interval(LOOK_EVERY);
        loop {
            let _at = every.tick().await;
            // A look that learned nothing new goes by what it knew.
            let _learned = client.learn().await;
            let Ok(kept) = self.depot.namespaces() else {
                continue;
            };
            let stakes = Direct::new(client).stakes(me, client.shards(), kept);
            doubts.retain(|namespace, _| stakes.contains_key(namespace));
            self.tally()
                .keep(|namespace| stakes.contains_key(namespace));
            for namespace in rounds.due(stakes, began.elapsed()) {
                let doubts = doubts.entry(namespace).or_default();
                let mended = self.round(me, client, (namespace, doubts)).await;
                rounds.ended(namespace, mended.as_ref(), began.elapsed());
            }
        }
    }

    /// Mends the chunks of `namespace` once, has the other nodes show that
    /// they have theirs, and counts what both came to: `None` when it could
    /// not read what the chunks are.
    async fn round(
        &self,
        me: NodeId,
        client: &Client<Near, Wall>,
        (namespace, doubts): (NamespaceId, &mut Doubts),
    ) -> Option<Mended> {
        let marked = Marked::read(client, namespace, SystemTime::now())
            .await
            .ok()?;
        let mended = Mending::new(client, &self.depot, me)
            .mend(&marked)
            .await
            .ok()?;
        self.tally().note(namespace, mended);
        let auditing = Auditing::new(client, &self.depot, me);
        // What was not asked for now is as likely to be the next time.
        if let Some(seed) = seed()
            && let Ok(audits) = auditing.audit(&marked, seed, doubts).await
        {
            self.tally().audited(namespace, &audits, doubts);
        }
        Some(mended)
    }

    /// What the rounds came to.
    fn tally(&self) -> MutexGuard<'_, Tally> {
        self.tally.lock().unwrap_or_else(PoisonError::into_inner)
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
        self.tally().page(self.depot.rotted())
    }
}

/// What picks what a round of audits asks for: `None` when the system has no
/// random bytes.
fn seed() -> Option<Seed> {
    let mut random = [0; 32];
    getrandom::fill(&mut random).ok()?;
    Some(Seed::new(random))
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

/// When the chunks of each namespace are mended next, on a clock that
/// starts with the rounds.
#[derive(Debug, Default)]
struct Rounds(BTreeMap<NamespaceId, Round>);

/// When the chunks of a namespace are mended next, and why.
#[derive(Debug)]
struct Round {
    /// What had the node keep chunks of it when it looked last.
    stake: Stake,
    /// When, on the clock the rounds go by.
    due: Duration,
    /// How long to wait after a round that does not mend them whole.
    again: Duration,
}

impl Rounds {
    /// The namespaces of `stakes` that are due at `now`: one it had another
    /// stake in when asked last, or whose wait is over.
    fn due(&mut self, stakes: BTreeMap<NamespaceId, Stake>, now: Duration) -> Vec<NamespaceId> {
        self.0.retain(|namespace, _| stakes.contains_key(namespace));
        let mut due = Vec::new();
        for (namespace, stake) in stakes {
            let waits = self
                .0
                .get(&namespace)
                .is_some_and(|round| round.stake == stake && round.due > now);
            if waits {
                continue;
            }
            due.push(namespace);
            let round = self.0.entry(namespace).or_insert_with(|| Round {
                stake: Stake::default(),
                due: now,
                again: MEND_AGAIN,
            });
            if round.stake != stake {
                round.stake = stake;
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
    /// What each node was found to have, or not to, when it was to show it.
    audited: BTreeMap<(NodeId, Audited), u64>,
    /// How many parts each node fails to show again and again, by namespace.
    failing: BTreeMap<NamespaceId, BTreeMap<NodeId, u64>>,
}

const LACKING: Values = Values::gauge(
    "oleaph_chunks_lacking",
    "Chunks of large objects, or pieces of them, this node is to keep and could not get from the others.",
);
const STAYING: Values = Values::gauge(
    "oleaph_chunks_staying",
    "Chunks or pieces this node is not to keep, where those that are to did not all say that they have theirs.",
);
const PULLED: Values = Values::counter(
    "oleaph_chunks_pulled_total",
    "Chunks or pieces this node lacked and got from the others.",
);
const LEFT: Values = Values::counter(
    "oleaph_chunks_left_total",
    "Chunks or pieces this node let go of, as others are to keep them now.",
);
const SWEPT: Values = Values::counter(
    "oleaph_chunks_swept_total",
    "Chunks or pieces this node removed, as no object is made of them.",
);
const ROTTED: Values = Values::counter(
    "oleaph_chunks_rotted_total",
    "Chunks or pieces this node removed, as their bytes had changed on its disk.",
);

const AUDITED: Values = Values::counter(
    "oleaph_audits_total",
    "Chunks or pieces this node had another show that it keeps, by that node and what it did.",
);
const FAILING: Values = Values::gauge(
    "oleaph_audits_failing",
    "Chunks or pieces that a node is to keep and did not show for a day or longer, by that node.",
);

/// How the page calls what was `found` of a node.
const fn called(found: Audited) -> &'static str {
    match found {
        Audited::Kept => "kept",
        Audited::Lacking => "lacking",
        Audited::Wrong => "wrong",
        Audited::Silent => "silent",
        _ => "other",
    }
}

impl Tally {
    /// Forgets what the last rounds came to of the namespaces that `are_kept`
    /// does not say this node keeps chunks of still.
    fn keep(&mut self, are_kept: impl Fn(&NamespaceId) -> bool) {
        self.last.retain(|namespace, _| are_kept(namespace));
        self.failing.retain(|namespace, _| are_kept(namespace));
    }

    /// Counts what a round of audits of `namespace` found, and what it leaves
    /// to doubt.
    fn audited(&mut self, namespace: NamespaceId, audits: &Audits, doubts: &Doubts) {
        for (node, found, count) in audits.iter() {
            let total = self.audited.entry((node, found)).or_default();
            *total = total.saturating_add(count);
        }
        let _last = self.failing.insert(namespace, doubts.failing());
    }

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
        for ((node, found), count) in &self.audited {
            let labels = [
                Label::new("node", &node.get()),
                Label::new("found", &called(*found)),
            ];
            out.value(&AUDITED, &labels, *count);
        }
        let nodes: BTreeSet<NodeId> = self.audited.keys().map(|(node, _)| *node).collect();
        for node in nodes {
            let each = self
                .failing
                .values()
                .filter_map(|failing| failing.get(&node));
            let failing = each.copied().fold(0, u64::saturating_add);
            out.value(&FAILING, &[Label::new("node", &node.get())], failing);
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

impl<S: Shards + fmt::Debug + Send + Sync + 'static> oleaph_net::Holding for Chunks<S> {
    fn offer(&self) -> Offer {
        self.offer
    }

    /// Any node may hand it something, and it checks a chunk by its name, but
    /// a piece only by what comes with it: it takes one of a crash fault
    /// tolerant namespace alone, where no node is taken to lie. A member of
    /// a committee goes by the pieces it has as its own.
    fn hold(&self, namespace: NamespaceId, share: &Share) -> io::Result<()> {
        let is_whole = share.part() == Part::Whole;
        if !is_whole && self.assurance(namespace) != Some(Assurance::Cft) {
            return Err(io::Error::other(
                "a piece is taken only in a crash fault tolerant namespace",
            ));
        }
        self.depot.hold(namespace, share)
    }

    fn give(
        &self,
        namespace: NamespaceId,
        name: ChunkName,
        part: Part,
    ) -> io::Result<Option<Share>> {
        self.depot.give(namespace, name, part)
    }

    fn shares(&self, namespace: NamespaceId, name: ChunkName) -> io::Result<Vec<Share>> {
        self.depot.shares(namespace, name)
    }

    fn affirm(
        &self,
        namespace: NamespaceId,
        name: ChunkName,
        part: Part,
    ) -> io::Result<Option<ChunkName>> {
        self.depot.affirm(namespace, name, part)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::{Arc, OnceLock};
    use std::time::{Duration, UNIX_EPOCH};

    use oleaph_client::{Audited, Call, Chunk, Client, Part, Reply, Shards, Share, Stake};
    use oleaph_consensus::NodeId;
    use oleaph_meta::Assurance;
    use oleaph_net::{Holding as _, Near, Offer, Wall};
    use oleaph_objects::{Audits, Doubts, Mended};
    use oleaph_shard::{NamespaceId, Shard, ShardId};
    use oleaph_storage::{Deadline, TxnId};

    use super::{Chunks, MEND_AGAIN, MEND_EVERY, Rounds, SCRUB_EVERY, Tally, Tidying, share};

    const NOTES: NamespaceId = NamespaceId::new(7);
    const ME: NodeId = NodeId::new(1);

    fn holding(shards: &[u64]) -> BTreeMap<NamespaceId, Stake> {
        laid_out(shards, 0)
    }

    /// A stake in [`NOTES`]: `shards`, and the pieces of the layout `layout`.
    fn laid_out(shards: &[u64], layout: u64) -> BTreeMap<NamespaceId, Stake> {
        let shards = shards.iter().copied().map(ShardId::new);
        let shards = shards.map(|id| (id, BTreeSet::from([ME]))).collect();
        BTreeMap::from([(NOTES, Stake::new(shards, layout))])
    }

    /// A cluster where the namespace 8 is Byzantine fault tolerant, and the
    /// namespace 9 is not known until it is asked for.
    #[derive(Debug, Default)]
    struct Laid {
        learned: OnceLock<()>,
    }

    impl Shards for Laid {
        fn locate(&self, _namespace: NamespaceId, _key: &[u8]) -> Option<ShardId> {
            None
        }

        fn assurance(&self, namespace: NamespaceId) -> Option<Assurance> {
            match namespace.get() {
                8 => Some(Assurance::Bft),
                9 => self.learned.get().map(|()| Assurance::Cft),
                _ => Some(Assurance::Cft),
            }
        }

        async fn refresh(&self) -> Vec<Shard> {
            let _first = self.learned.get_or_init(|| ());
            Vec::new()
        }

        async fn call(&self, _shard: ShardId, _call: Call) -> Option<Reply> {
            None
        }

        fn now(&self) -> Deadline {
            Deadline::ZERO
        }

        fn next_txn(&self) -> TxnId {
            TxnId::new(1)
        }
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
        rounds.ended(NOTES, Some(&Mended::default()), start);
        assert_eq!(rounds.due(laid_out(&[], 1), start), [NOTES], "in pieces");
        rounds.ended(NOTES, Some(&Mended::default()), start);
        assert_eq!(rounds.due(laid_out(&[], 1), start), []);
        assert_eq!(rounds.due(laid_out(&[], 2), start), [NOTES], "moved");
        rounds.ended(NOTES, Some(&Mended::default()), start);
        assert_eq!(rounds.due(holding(&[2]), start), [NOTES], "one again");
        rounds.ended(NOTES, Some(&Mended::default()), start);
        let both = BTreeSet::from([ME, NodeId::new(2)]);
        let joined = Stake::new(BTreeMap::from([(ShardId::new(2), both)]), 0);
        let joined = BTreeMap::from([(NOTES, joined)]);
        assert_eq!(rounds.due(joined, start), [NOTES], "with another node");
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

    /// What the page of `tally` tells of the audits.
    fn lines(tally: &Tally) -> Vec<String> {
        let page = tally.page(0);
        let audits = page
            .lines()
            .filter(|line| line.starts_with("oleaph_audits"));
        audits.map(ToOwned::to_owned).collect()
    }

    #[test]
    fn the_page_tells_of_each_node_what_it_showed() {
        let other = NamespaceId::new(8);
        let two = NodeId::new(2);
        let mut tally = Tally::default();
        tally.audited.extend([
            ((two, Audited::Kept), 5),
            ((two, Audited::Lacking), 4),
            ((two, Audited::Wrong), 3),
            ((two, Audited::Silent), 2),
            ((NodeId::new(3), Audited::Kept), 1),
        ]);
        let failing = |count| BTreeMap::from([(two, count)]);
        tally
            .failing
            .extend([(NOTES, failing(1)), (other, failing(2))]);
        assert_eq!(
            lines(&tally),
            [
                "oleaph_audits_total{node=\"2\",found=\"kept\"} 5",
                "oleaph_audits_total{node=\"2\",found=\"lacking\"} 4",
                "oleaph_audits_total{node=\"2\",found=\"wrong\"} 3",
                "oleaph_audits_total{node=\"2\",found=\"silent\"} 2",
                "oleaph_audits_total{node=\"3\",found=\"kept\"} 1",
                "oleaph_audits_failing{node=\"2\"} 3",
                "oleaph_audits_failing{node=\"3\"} 0",
            ]
        );
        tally.note(NOTES, Mended::default());
        tally.keep(|namespace| *namespace == other);
        assert_eq!(tally.last.len(), 0);
        assert!(lines(&tally).contains(&"oleaph_audits_failing{node=\"2\"} 2".to_owned()));
        // Of a namespace, what the last round left to doubt counts.
        tally.audited(other, &Audits::default(), &Doubts::default());
        assert!(lines(&tally).contains(&"oleaph_audits_failing{node=\"2\"} 0".to_owned()));
    }

    #[tokio::test(start_paused = true)]
    async fn what_rotted_is_found_in_a_cycle() {
        let dir = tempfile::tempdir().unwrap();
        let chunks = Chunks::<Client<Near, Wall>>::open(dir.path(), Offer::Room).unwrap();
        assert_eq!(chunks.offer(), Offer::Room);
        let chunk = Chunk::new(b"whole".to_vec()).unwrap();
        let (name, whole) = (chunk.name(), Share::Whole(chunk));
        let affirm = || chunks.affirm(NOTES, name, Part::Whole).unwrap();
        assert_eq!(affirm(), None, "not yet");
        let piece = Share::of(
            &Chunk::new(b"whole".to_vec()).unwrap(),
            ["4+2.0".parse().unwrap()],
        );
        assert!(chunks.hold(NOTES, &piece[0]).is_err(), "no one vouches");
        assert_eq!(chunks.shares(NOTES, name).unwrap(), []);
        chunks.hold(NOTES, &whole).unwrap();
        assert_eq!(affirm(), Some(name));
        let give = || chunks.give(NOTES, name, Part::Whole).unwrap();
        assert_eq!(give(), Some(whole.clone()));
        assert_eq!(chunks.shares(NOTES, name).unwrap(), [whole]);
        let hex = name.to_string();
        let shelf = dir.path().join("7").join(hex.get(..2).unwrap());
        std::fs::write(shelf.join(&hex), b"rot").unwrap();
        let cycle = tokio::time::timeout(SCRUB_EVERY * 256, chunks.scrub());
        assert!(cycle.await.is_err(), "it goes on");
        let page = chunks.metrics();
        assert!(page.contains("oleaph_chunks_rotted_total 1\n"), "{page}");
        assert_eq!(give(), None, "gone");
    }

    #[tokio::test]
    async fn a_piece_is_taken_only_where_no_node_is_taken_to_lie() {
        let dir = tempfile::tempdir().unwrap();
        let chunks = Chunks::<Laid>::open(dir.path(), Offer::Room).unwrap();
        let _first = chunks.client.set(Arc::default());
        let chunk = Chunk::new(b"whole".to_vec()).unwrap();
        let piece = Share::of(&chunk, ["4+2.0".parse().unwrap()]).pop().unwrap();
        // One that waits for what other nodes say, as the server has it do.
        let taken = tokio::task::spawn_blocking(move || {
            [7, 8, 9].map(|id| chunks.hold(NamespaceId::new(id), &piece).is_ok())
        });
        assert_eq!(taken.await.unwrap(), [true, false, true]);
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
