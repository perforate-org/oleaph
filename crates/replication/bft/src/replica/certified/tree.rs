//! The tree a ledger keeps over its state as it applies heights, to name
//! the state by its root and to prove what it holds.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::mem;
use std::ops::Bound;

use oleaph_crypto::merkle::{Batch, Digest, Leaves, Plot, Sealed, Tree, Twig, Witness, write};
use oleaph_field::{FieldError, Fields, Written, cut as cut_tree, plant, replant};
use oleaph_graph::{
    GraphRead, Listed, Partitions, Prints, Renewal, Roots as GraphRoots, Unrenewed, Vgp,
};
use oleaph_shard::{FieldedShard, ShardStateOn};
use oleaph_storage::{
    DaemonName, Earlier, Fielded, FieldedState, Forgotten, Gathered, Medium, MessageId, Noted,
    Notes, OutcallId, PagedError, Past, Record, TxnId, Version, Versions, Window,
};

use super::cuts::Cuts;
use super::known::{Known, write_in};
use super::offshoot::{Offshoot, Sapling};
use super::olders::{Lost, Olders};
use super::outgoing::{Outgoing, mail_in};
use super::{
    Clock, Outline, Proof, Reading, Roots, Shown, Shows, Summary, bounds, clock_span, cut,
    import_label, key_label, marked, message_content, moment_content, moment_label, page_label,
    sent_label, standing_content, taken_label, txn_label, window_labels,
};
use crate::order::IngressId;
use crate::replica::imports::{ImportId, Imports};
use crate::replica::{Page, Receipts};
use crate::view::{Height, Time};

/// The content of a key's leaf, with what a read shows beside it, if anything.
type ShownKey = (Vec<u8>, Option<Past>);

/// The leaves a block's changes reach, as it applies: brought up to date
/// together once it applied, each once however often it changed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Touched {
    /// What was told of keys before those of `keys`, by other threads, the
    /// earliest first.
    before: Vec<BTreeMap<Vec<u8>, Known>>,
    keys: BTreeMap<Vec<u8>, Known>,
    /// The versions forgotten, of each key the oldest first.
    forgot: Vec<(Vec<u8>, Forgotten)>,
    pages: BTreeSet<Page>,
    txns: BTreeSet<TxnId>,
    moments: BTreeSet<Version>,
    imports: BTreeSet<ImportId>,
    partitions: BTreeSet<Vgp>,
    /// What messages from other shards came to, or that it is forgotten.
    taken: BTreeMap<MessageId, Option<Vec<u8>>>,
    /// The first key of those that went, all together, as the shard split.
    parted: Option<Vec<u8>>,
}

impl Touched {
    /// `key`'s leaf, which holds `versions` now.
    pub(crate) fn key(&mut self, key: &[u8], versions: Option<&Versions>) {
        let now = Known::of(versions);
        match self.keys.get_mut(key) {
            Some(known) => *known = now,
            None => drop(self.keys.insert(key.to_vec(), now)),
        }
    }

    /// The leaves of every key from `at` on, which went as the shard split.
    pub(crate) fn parted(&mut self, at: &[u8]) {
        let before = self.parted.take();
        self.parted = before.into_iter().chain([at.to_vec()]).min();
    }

    /// The leaf of `page` of receipts.
    pub(crate) fn page(&mut self, page: Page) {
        let _new = self.pages.insert(page);
    }

    /// The leaf of the transaction across shards `id`.
    pub(crate) fn txn(&mut self, id: TxnId) {
        let _new = self.txns.insert(id);
    }

    /// The leaf of the moment of `version`.
    pub(crate) fn moment(&mut self, version: Version) {
        let _new = self.moments.insert(version);
    }

    /// The leaf of import `id`.
    pub(crate) fn import(&mut self, id: ImportId) {
        let _new = self.imports.insert(id);
    }

    /// The leaf of what message `id` came to, which holds `content` from
    /// now on, or is gone.
    pub(crate) fn taken(&mut self, id: MessageId, content: Option<Vec<u8>>) {
        let _before = self.taken.insert(id, content);
    }

    /// Every leaf there is over `kv`, `receipts` and `imports`, but those
    /// of the keys and of what messages came to.
    pub(crate) fn all_but_keys(
        &mut self,
        kv: &FieldedState,
        (receipts, imports): (&Receipts, &Imports),
    ) {
        self.pages.extend(receipts.pages());
        self.txns.extend(kv.standings().map(|(id, _)| id));
        self.moments
            .extend(kv.moments().map(|(version, _)| version));
        self.imports.extend(imports.ids());
    }

    /// The leaves of partition `vgp` of the graph.
    pub(crate) fn partition(&mut self, vgp: Vgp) {
        let _new = self.partitions.insert(vgp);
    }
}

impl Notes for Touched {
    fn note(&mut self, noted: Noted<'_>) {
        match noted {
            Noted::Key(key, versions) => self.key(key, versions),
            Noted::Forgot(key, version, value) => {
                let forgotten = Forgotten::of(version, value);
                self.forgot.push((key.to_vec(), forgotten));
            }
            Noted::Txn(txn) => self.txn(txn),
            Noted::Moment(version) => self.moment(version),
            Noted::Partition(vgp) => self.partition(vgp),
            // No ledger keeps its keys on a medium that lays versions over
            // others unread: it has the digests of them all to tell.
            // Keys that change hands keep their versions here, and what a key
            // takes, and an app burned or published, is in no leaf.
            Noted::Wrote(_)
            | Noted::Took(..)
            | Noted::Burned(_)
            | Noted::Published(..)
            | Noted::Handed(_)
            | _ => {}
        }
    }

    fn join(&mut self, mut later: Self) {
        // What `later` was told comes after all this was.
        self.before.push(mem::replace(&mut self.keys, later.keys));
        self.before.append(&mut later.before);
        self.forgot.append(&mut later.forgot);
        self.pages.append(&mut later.pages);
        self.txns.append(&mut later.txns);
        self.moments.append(&mut later.moments);
        self.imports.append(&mut later.imports);
        self.partitions.append(&mut later.partitions);
        self.taken.append(&mut later.taken);
        if let Some(at) = later.parted {
            self.parted(&at);
        }
    }
}

/// What was told last of each key in `before`, of which the earliest is first,
/// and then in `keys`: in the order of the keys.
fn latest(
    before: Vec<BTreeMap<Vec<u8>, Known>>,
    keys: BTreeMap<Vec<u8>, Known>,
) -> Vec<(Vec<u8>, Known)> {
    let all = before.into_iter().chain([keys]).flatten();
    let mut all: Vec<_> = all.collect();
    // Those of one key stay in their order.
    all.sort_by(|(one, _), (other, _)| one.cmp(other));
    all.dedup_by(|later, earlier| {
        let is_same = later.0 == earlier.0;
        if is_same {
            earlier.1 = later.1;
        }
        is_same
    });
    all
}

/// Sets `label`'s leaf to `digest`, or takes it out.
fn put(batch: &mut Batch<'_>, label: &[u8], digest: Option<Digest>) {
    let _old = match digest {
        Some(digest) => batch.insert(label, digest),
        None => batch.remove(label),
    };
}

/// Sets `label`'s leaf to the digest of `content`, or takes it out.
fn set(batch: &mut Batch<'_>, label: &[u8], content: Option<impl AsRef<[u8]>>) {
    put(
        batch,
        label,
        content.map(|content| Digest::of(content.as_ref())),
    );
}

/// How many keys [`of_keys`] reads before it hashes them.
const READ: usize = 1 << 14;

/// How many of those one thread takes at a time.
const HASHED: usize = 1 << 9;

/// The tree of the keys `records` gives, in order: a member that starts makes
/// it of all it holds, in several threads.
fn of_keys<'a, E: Send>(
    mut records: impl Iterator<Item = Result<Record<'a>, E>>,
) -> Result<Tree, E> {
    let mut tree = Tree::new();
    loop {
        let read = records.by_ref().take(READ).collect::<Result<Vec<_>, _>>()?;
        if read.is_empty() {
            return Ok(tree);
        }
        let hash = |some: &[Record<'a>]| {
            let hashed = some.iter();
            let hashed = hashed.map(|(key, versions)| (key_label(key), Some(versions.digest())));
            Ok::<Vec<_>, E>(hashed.collect())
        };
        let hands = oleaph_hands::most();
        let hashed = oleaph_hands::split(read.chunks(HASHED).collect(), hands, hash)?;
        // The threads that write the leaves share out what the tree has
        // branches between.
        let mut batch = tree.batch();
        for (label, digest) in hashed.iter().filter_map(|some| some.first()) {
            put(&mut batch, label, *digest);
        }
        drop(batch);
        let leaves: Vec<_> = hashed.into_iter().flatten().collect();
        write(&mut tree, &leaves, hands);
    }
}

/// How many of the last heights a ledger keeps the tree of, to prove
/// reads against the state a committee certified while it applies more.
pub(super) const RECENT: usize = 32;

/// The tree a ledger keeps over its keys, its graph and its receipts,
/// as they change.
#[derive(Debug, Clone, Default)]
pub(crate) struct StateTree {
    tree: Tree,
    graph: GraphRoots,
    outgoing: Outgoing,
    /// The older versions of the keys of [`Known::Unread`].
    olders: Olders,
    /// The trees of the last heights, oldest first.
    recent: VecDeque<Kept>,
    /// The tree of what went as the shard split last, until the shards that
    /// made [take](StateTree::hand_on) it.
    offshoot: Option<Box<Offshoot>>,
    /// Where the last checkpoint cut the tree over the keys.
    cuts: Cuts,
}

/// The tree of a height before, with all it takes to show what it held.
#[derive(Debug, Clone)]
struct Kept {
    height: Height,
    sealed: Sealed,
    /// The root of the graph's tree then.
    graph: Digest,
    /// What its attested root says besides.
    summary: Summary,
    /// The files its plots are in, if any: they read for as long as it is
    /// kept, though later ones took their place and their names are gone.
    fields: Option<Fields>,
    /// What the state forgot at the next height.
    lost: Lost,
}

impl Kept {
    const fn roots(&self) -> Roots {
        Roots {
            tree: self.sealed.root(),
            graph: self.graph,
        }
    }
}

impl PartialEq for StateTree {
    /// Trees with the same root hold the same.
    fn eq(&self, other: &Self) -> bool {
        self.roots() == other.roots()
    }
}

impl Eq for StateTree {}

impl StateTree {
    /// The tree of everything `state`, `receipts` and `imports` hold, and
    /// of `taken`, what messages from other shards came to.
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub(crate) fn of<M: Medium>(
        state: &ShardStateOn<M>,
        (receipts, imports): (&Receipts, &Imports),
        taken: impl IntoIterator<Item = (MessageId, Vec<u8>)>,
    ) -> Result<Self, M::Error> {
        Ok(Self::over(
            of_keys(state.kv().all_versions())?,
            (state, GraphRoots::default()),
            (receipts, imports),
            taken,
        ))
    }

    /// The same tree, of a state whose keys may be in files: it reads the
    /// index of each, and of the keys only what changed since. `graph` are
    /// the trees over its graph, as far as they are known, and `cuts` where
    /// the last checkpoint cut it.
    ///
    /// # Errors
    ///
    /// When a file cannot be read.
    pub(crate) fn planted(
        (state, graph, cuts): (&FieldedShard, GraphRoots, Cuts),
        held: (&Receipts, &Imports),
        taken: impl IntoIterator<Item = (MessageId, Vec<u8>)>,
    ) -> Result<Self, PagedError> {
        let kv = state.kv();
        let Some(fields) = kv.fields() else {
            return Ok(Self {
                cuts,
                ..Self::of(state, held, taken)?
            });
        };
        let mut tree = Tree::new();
        let since = kv.ungathered(None);
        plant(&mut tree, (fields, &since), oleaph_hands::most())?;
        Ok(Self {
            cuts,
            ..Self::over(tree, (state, graph), held, taken)
        })
    }

    /// The same tree, of a state that `sapling`, if there is one, is the tree
    /// of the keys and the graph of: it reads neither then.
    ///
    /// # Errors
    ///
    /// When a file cannot be read.
    pub(crate) fn grown(
        state: &FieldedShard,
        sapling: Sapling,
        held: (&Receipts, &Imports),
        taken: impl IntoIterator<Item = (MessageId, Vec<u8>)>,
    ) -> Result<Self, PagedError> {
        match sapling.into_trees() {
            Some((tree, graph, cuts)) => Ok(Self {
                cuts,
                ..Self::over(tree, (state, graph), held, taken)
            }),
            None => Self::planted((state, GraphRoots::default(), Cuts::default()), held, taken),
        }
    }

    /// Has `take` give the tree of what went as the shard split to the shards
    /// that made, if it did since this was last asked for.
    pub(crate) fn hand_on<E>(
        &mut self,
        take: impl FnOnce(&mut Offshoot) -> Result<(), E>,
    ) -> Result<(), E> {
        self.offshoot.take().as_deref_mut().map_or(Ok(()), take)
    }

    /// `tree`, that of the keys of `state`, with everything else that
    /// [`StateTree::of`] says.
    fn over<M: Medium>(
        mut tree: Tree,
        (state, mut graph): (&ShardStateOn<M>, GraphRoots),
        (receipts, imports): (&Receipts, &Imports),
        taken: impl IntoIterator<Item = (MessageId, Vec<u8>)>,
    ) -> Self {
        let kv = state.kv();
        let mut batch = tree.batch();
        for page in receipts.pages() {
            put(&mut batch, &page_label(page), receipts.digest(page));
        }
        for (id, standing) in kv.standings() {
            let _new = batch.insert(&txn_label(id), Digest::of(&standing_content(&standing)));
        }
        for (version, made) in kv.moments() {
            let _new = batch.insert(&moment_label(version), Digest::of(&moment_content(made)));
        }
        for id in imports.ids() {
            set(&mut batch, &import_label(id), imports.content(id));
        }
        for (id, content) in taken {
            set(&mut batch, &taken_label(id), Some(content));
        }
        let mut outgoing = Outgoing::default();
        outgoing.follow(kv, |label, content| set(&mut batch, &label, content));
        drop(batch);
        graph.update(state.graph(), []);
        Self {
            tree,
            graph,
            outgoing,
            olders: Olders::default(),
            recent: VecDeque::new(),
            offshoot: None,
            cuts: Cuts::default(),
        }
    }

    /// Begins from `graph`, whose trees it has, to get to the one of which
    /// `list` has each chunk.
    ///
    /// # Errors
    ///
    /// When it is no such list.
    pub(crate) fn renewal(
        &self,
        graph: &Partitions,
        list: Vec<Listed>,
    ) -> Result<Renewal, Unrenewed> {
        Renewal::new(graph, &self.graph, list)
    }

    /// Each chunk of `graph`, whose trees it has, in order.
    pub(crate) fn printed(&mut self, graph: &Partitions) -> Vec<(Listed, Prints)> {
        self.graph.printed(graph)
    }

    /// The subtrees of the tree over the keys alone, side by side, all of
    /// it together, cut where the checkpoint before was, and further where
    /// `is_over` says of the smallest and the largest label of one that it
    /// came to too much: asked of those alone that [`Cuts`] says to.
    /// They are to learn what these came to.
    pub(crate) fn keys(&self, is_over: impl Fn(&[u8], &[u8]) -> bool) -> (Vec<Twig>, Cuts) {
        let cut = |first: &[u8], last: &[u8]| self.cuts.cut((first, last), || is_over(first, last));
        (self.twigs(cut), self.cuts.clone())
    }

    /// The subtrees of the tree over the keys alone, each cut as long as
    /// `cut` says so.
    fn twigs(&self, cut: impl FnMut(&[u8], &[u8]) -> bool) -> Vec<Twig> {
        let ends = self.tree.ends(&key_label(&[]));
        ends.and_then(|ends| self.tree.twigs(ends, cut))
            .unwrap_or_default()
    }

    /// The root of the tree over the keys alone.
    pub(crate) fn whole(&self) -> Option<Digest> {
        Twig::root(&self.twigs(|_, _| false))
    }

    /// The subtree of all its labels from `first` to `last`, if they make
    /// one.
    pub(crate) fn twig(&self, first: &[u8], last: &[u8]) -> Option<Twig> {
        self.tree.twigs((first, last), |_, _| false)?.pop()
    }

    /// Whether the subtree `twig` is one of its own.
    pub(crate) fn holds(&self, twig: &Twig) -> bool {
        self.twig(twig.first(), twig.last()).as_ref() == Some(twig)
    }

    /// The hashes of the small subtrees it keeps apart among its labels from
    /// `first` to `last`.
    pub(crate) fn tips(&self, first: &[u8], last: &[u8]) -> Vec<Digest> {
        self.tree.tips(first, last)
    }

    /// Whether it is sure to have no label after `before` and before `first`,
    /// which it has.
    pub(crate) fn adjoins(&self, before: &[u8], first: &[u8]) -> bool {
        self.tree.after(before) == Some(first)
    }

    /// Makes it the tree of `state`, `receipts` and `imports`, which another
    /// replica reached: `touched` names every leaf that may differ. It
    /// proves nothing of the heights before. `graph` are the trees over its
    /// graph.
    ///
    /// # Errors
    ///
    /// When a key of those not told what they hold cannot be read.
    pub(crate) fn leap(
        &mut self,
        touched: Touched,
        (state, graph): (&FieldedShard, GraphRoots),
        held: (&Receipts, &Imports),
    ) -> Result<(), PagedError> {
        self.olders.clear();
        self.recent.clear();
        self.graph = graph;
        self.update(touched, state, held)?;
        let now = self.tree.seal();
        self.tree.release(&now);
        Ok(())
    }

    /// Names the files `gathered` in place of the keys they took, once they
    /// are installed: `now` is what the keys whose tree it is say
    /// [since](Fielded::since). It holds the same.
    ///
    /// # Errors
    ///
    /// When a key cannot be read, or they do not hold what the keys did.
    pub(crate) fn replant(
        &mut self,
        gathered: &Gathered,
        now: Option<(&Fields, Vec<Written>)>,
    ) -> Result<(), PagedError> {
        let merged = gathered.merged();
        let (fields, since) = now.ok_or(FieldError::Stale)?;
        Ok(replant(
            &mut self.tree,
            merged,
            (fields, &since),
            oleaph_hands::most(),
        )?)
    }

    /// Keeps the tree as it is now, the tree of `height`, which is that of
    /// the keys of `kv` and whose attested root says `summary` besides: for
    /// the last [`RECENT`] heights.
    pub(crate) fn seal(&mut self, height: Height, summary: Summary, kv: &FieldedState) {
        self.recent.push_back(Kept {
            height,
            sealed: self.tree.seal(),
            graph: self.graph.root(),
            summary,
            fields: kv.fields().cloned(),
            lost: Lost::default(),
        });
        if self.recent.len() > RECENT {
            let _oldest = self.recent.pop_front();
        }
        if let Some(oldest) = self.recent.front() {
            self.tree.release(&oldest.sealed);
        }
    }

    /// [`StateTree::prove_keys`] against the tree of `height`, one of
    /// the last it kept, with what `kv`, now, says it held then: unless
    /// it no longer keeps that tree, or `kv` forgot what it held there.
    /// It proves `window` at version `at`, or at the version of that height
    /// without one.
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub(crate) fn prove_keys_back(
        &self,
        height: Height,
        kv: &FieldedState,
        window: &Window,
        at: Option<Version>,
    ) -> Result<Option<Proof>, PagedError> {
        let Some(kept) = self.kept(height) else {
            return Ok(None);
        };
        let then = kept.summary.version();
        let at = at.unwrap_or(then);
        if at > then {
            return Ok(None);
        }
        let cut = cut(kv, &kept.summary, window, at)?;
        let labels = window_labels(window, cut.as_deref());
        let range = bounds(&labels);
        let mut pasts = Vec::new();
        let content = |label: &[u8]| {
            let gone = |key: &[u8]| self.lost_since(height, key);
            let shown = self.show_key((kv, label), gone, (then, at))?;
            Ok(shown.map(|(content, past)| {
                pasts.extend(past);
                content
            }))
        };
        let Some(shown) = self.show_back(kept, range, content)? else {
            return Ok(None);
        };
        let clock = self.clock_back(kept, kv, at)?;
        Ok(clock.map(|clock| Proof {
            summary: kept.summary.clone(),
            roots: kept.roots(),
            shows: Shows::Leaves {
                shown,
                reading: Some(Reading { clock, cut, pasts }),
            },
        }))
    }

    /// [`StateTree::prove_newest`] against the tree of `height`, one of the
    /// last it kept, with what `kv`, now, says it held then: unless it no
    /// longer keeps that tree, or `kv` forgot what it held there.
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub(crate) fn prove_newest_back(
        &self,
        height: Height,
        kv: &FieldedState,
        keys: &BTreeSet<Vec<u8>>,
    ) -> Result<Option<Proof>, PagedError> {
        let Some(kept) = self.kept(height) else {
            return Ok(None);
        };
        let then = kept.summary.version();
        let content = |label: &[u8]| {
            let gone = |key: &[u8]| self.lost_since(height, key);
            let shown = self.show_key((kv, label), gone, (then, then))?;
            Ok(shown.map(|(content, _)| content))
        };
        let mut each = BTreeMap::new();
        for label in keys.iter().map(|key| key_label(key)) {
            let range = (Bound::Included(&*label), Bound::Included(&*label));
            let Some(shown) = self.show_back(kept, range, content)? else {
                return Ok(None);
            };
            let _none = each.insert(label, shown);
        }
        let clock = self.clock_back(kept, kv, then)?;
        Ok(clock.map(|clock| Proof {
            summary: kept.summary.clone(),
            roots: kept.roots(),
            shows: Shows::Newest(each, clock),
        }))
    }

    /// [`StateTree::clock`] in the tree `kept`.
    fn clock_back(
        &self,
        kept: &Kept,
        kv: &FieldedState,
        at: Version,
    ) -> Result<Option<Clock>, PagedError> {
        let (from, first, last) = clock_span(kv, at);
        let moments = (
            Bound::Included(first.as_slice()),
            Bound::Included(last.as_slice()),
        );
        let clock = self.show_back(kept, moments, |label| Ok(marked(kv, label)))?;
        Ok(clock.map(|clock| (from, clock)))
    }

    /// The versions of `key` forgotten since `height`, oldest first.
    fn lost_since(&self, height: Height, key: &[u8]) -> Vec<Forgotten> {
        let since = self.recent.iter().filter(|since| since.height >= height);
        since
            .flat_map(|since| since.lost.of(key))
            .copied()
            .collect()
    }

    /// The tree of `height`, one of the last it kept.
    fn kept(&self, height: Height) -> Option<&Kept> {
        self.recent.iter().find(|kept| kept.height == height)
    }

    /// [`StateTree::prove_txn`] against the tree of `height`, one of the
    /// last it kept: unless it no longer keeps that tree, or the
    /// transaction came further since.
    ///
    /// # Errors
    ///
    /// When a key beside it cannot be read.
    pub(crate) fn prove_txn_back(
        &self,
        height: Height,
        kv: &FieldedState,
        id: TxnId,
    ) -> Result<Option<Proof>, PagedError> {
        let content = kv.standing(id).map(|standing| standing_content(&standing));
        self.prove_one_back(height, &txn_label(id), content)
    }

    /// [`StateTree::prove_sent`] against the tree of `height`, one of the
    /// last it kept: of those not answered since.
    ///
    /// # Errors
    ///
    /// When a key beside it cannot be read.
    pub(crate) fn prove_sent_back(
        &self,
        height: Height,
        kv: &FieldedState,
        ids: &BTreeSet<OutcallId>,
    ) -> Result<Option<Proof>, PagedError> {
        self.prove_each_back(height, sent_leaves(kv, ids))
    }

    /// [`StateTree::prove_mails`] against the tree of `height`, one of the
    /// last it kept: unless it no longer keeps that tree, or one of them was
    /// answered since.
    ///
    /// # Errors
    ///
    /// When a key beside them cannot be read.
    pub(crate) fn prove_mails_back(
        &self,
        height: Height,
        kv: &FieldedState,
        wanted: (&DaemonName, Option<OutcallId>),
    ) -> Result<Option<Proof>, PagedError> {
        let Some(kept) = self.kept(height) else {
            return Ok(None);
        };
        let (labels, through) = self.outgoing.first(kv, wanted, kept.summary.version());
        let shown = self.show_back(kept, bounds(&labels), |label| Ok(mail_in(kv, label)))?;
        Ok(shown.map(|shown| Proof {
            summary: kept.summary.clone(),
            roots: kept.roots(),
            shows: Shows::Mails(shown, through),
        }))
    }

    /// [`StateTree::prove_taken`] against the tree of `height`, one of the
    /// last it kept: of those taken by then.
    ///
    /// # Errors
    ///
    /// When a key beside it cannot be read.
    pub(crate) fn prove_taken_back(
        &self,
        height: Height,
        came: impl IntoIterator<Item = (MessageId, Vec<u8>)>,
    ) -> Result<Option<Proof>, PagedError> {
        self.prove_each_back(height, taken_leaves(came))
    }

    /// A proof of each of `leaves`, by label, that the tree of `height`
    /// held as well, unless it no longer keeps that tree.
    ///
    /// # Errors
    ///
    /// When a key beside one cannot be read.
    fn prove_each_back(
        &self,
        height: Height,
        leaves: impl IntoIterator<Item = (Vec<u8>, Vec<u8>)>,
    ) -> Result<Option<Proof>, PagedError> {
        let Some(kept) = self.kept(height) else {
            return Ok(None);
        };
        let mut each = BTreeMap::new();
        for (label, content) in leaves {
            let range = (Bound::Included(&*label), Bound::Included(&*label));
            let shown = self.show_back(kept, range, |_| Ok(Some(content.clone())))?;
            if let Some(shown) = shown.filter(|shown| !shown.contents.is_empty()) {
                let _none = each.insert(label, shown);
            }
        }
        Ok(Some(Proof {
            summary: kept.summary.clone(),
            roots: kept.roots(),
            shows: Shows::Each(each),
        }))
    }

    /// A proof of the leaf of `label` alone against the tree of `height`,
    /// one of the last it kept: unless it no longer keeps that tree, or
    /// the leaf held something other than `content`, what it holds now.
    ///
    /// # Errors
    ///
    /// When a key beside it cannot be read.
    fn prove_one_back(
        &self,
        height: Height,
        label: &[u8],
        content: Option<Vec<u8>>,
    ) -> Result<Option<Proof>, PagedError> {
        let Some(kept) = self.kept(height) else {
            return Ok(None);
        };
        let range = (Bound::Included(label), Bound::Included(label));
        // One gone since has no content, which is not what it held.
        let content = content.unwrap_or_default();
        let shown = self.show_back(kept, range, |_| Ok(Some(content.clone())))?;
        Ok(shown.map(|shown| Proof {
            summary: kept.summary.clone(),
            roots: kept.roots(),
            shows: Shows::Leaves {
                shown,
                reading: None,
            },
        }))
    }

    /// The content of the leaf that the key `label` labels had when `then` was
    /// the newest version, with what shows a read at `at` besides, if it takes
    /// any, where `gone` gives the versions of a key forgotten since. `None`
    /// when `kv` forgot a value that this shows.
    fn show_key(
        &self,
        (kv, label): (&FieldedState, &[u8]),
        gone: impl Fn(&[u8]) -> Vec<Forgotten>,
        (then, at): (Version, Version),
    ) -> Result<Option<ShownKey>, PagedError> {
        let Some(key) = label.get(1..) else {
            return Ok(None);
        };
        let now = kv.versions(key)?;
        let Some(held) = Earlier::of(now.as_ref(), self.olders.get(key), gone(key), then) else {
            return Ok(None);
        };
        let leaf = held.leaf();
        if !leaf.looks_back(at) {
            return Ok(Some((leaf.content(), None)));
        }
        Ok(held.past(at).map(|past| (leaf.content(), Some(past))))
    }

    /// [`StateTree::show`] in the tree `kept`, unless what `contents` gives
    /// a leaf is not what that tree held.
    fn show_back(
        &self,
        kept: &Kept,
        range: (Bound<&[u8]>, Bound<&[u8]>),
        mut contents: impl FnMut(&[u8]) -> Result<Option<Vec<u8>>, PagedError>,
    ) -> Result<Option<Shown>, PagedError> {
        let mut opening = Opening::of(kept.fields.as_ref());
        let witness = self
            .tree
            .witness_open(&kept.sealed, range, |plot| opening.leaves(plot));
        let Some(witness) = opening.shown(witness)? else {
            return Ok(None);
        };
        let Ok(leaves) = witness.verify(kept.sealed.root(), range) else {
            return Ok(None);
        };
        let mut held = Vec::new();
        for (label, digest) in leaves {
            match contents(label)? {
                Some(content) if Digest::of(&content) == digest => held.push(content),
                Some(_) | None => return Ok(None),
            }
        }
        Ok(Some(Shown {
            witness,
            contents: held,
        }))
    }

    /// Brings every leaf `touched` names up to date with `state`,
    /// `receipts` and `imports`, all together: a branch above many of them
    /// is hashed once.
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub(crate) fn update(
        &mut self,
        touched: Touched,
        state: &FieldedShard,
        (receipts, imports): (&Receipts, &Imports),
    ) -> Result<(), PagedError> {
        let Touched {
            before,
            keys,
            forgot,
            pages,
            txns,
            moments,
            imports: opened,
            partitions,
            taken,
            parted,
        } = touched;
        let kv = state.kv();
        let whole = parted.as_ref().map(|_| self.graph.clone());
        self.graph.update(state.graph(), partitions.iter().copied());
        if let Some(last) = self.recent.back_mut() {
            last.lost.extend(forgot);
        }
        let mut keys = latest(before, keys);
        if let Some((at, graph)) = parted.zip(whole) {
            // What went as the shard split is no longer there to change.
            let went = keys.split_off(keys.partition_point(|(key, _)| *key < at));
            let tree = self.part(&at, kv)?;
            self.offshoot = Some(Box::new(Offshoot::new(
                ((tree, graph), self.cuts.apart()),
                went,
                partitions,
            )));
        }
        let mut written = Vec::new();
        for (key, known) in keys {
            let digest = self.digest(kv, &key, known)?;
            written.push((key_label(&key), digest));
        }
        let mut set = |label: Vec<u8>, content: Option<Vec<u8>>| {
            written.push((label, content.map(|content| Digest::of(&content))));
        };
        for id in txns {
            let content = kv.standing(id).map(|standing| standing_content(&standing));
            set(txn_label(id), content);
        }
        for version in moments {
            let made = kv.moment_of(version).map(moment_content);
            set(moment_label(version), made);
        }
        for id in opened {
            set(import_label(id), imports.content(id));
        }
        for (id, content) in taken {
            set(taken_label(id), content);
        }
        self.outgoing.follow(kv, set);
        let pages = pages.into_iter();
        written.extend(pages.map(|page| (page_label(page), receipts.digest(page))));
        written.sort_unstable();
        self.write(&written, kv.fields())
    }

    /// Brings the leaves `written` names, in order, up to date: `fields` are
    /// those of the keys it is the tree of.
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub(crate) fn write(
        &mut self,
        written: &[Written],
        fields: Option<&Fields>,
    ) -> Result<(), PagedError> {
        write_in(&mut self.tree, written, fields)
    }

    /// Takes the leaves of the keys from `at` on out, which went as the shard
    /// split, and gives the tree of them: `kv` is what is left. It reads a page
    /// at most.
    ///
    /// # Errors
    ///
    /// When that cannot be read.
    fn part(&mut self, at: &[u8], kv: &FieldedState) -> Result<Tree, PagedError> {
        self.olders.part(at);
        let (first, all) = (key_label(at), Fielded::labels());
        Ok(match kv.fields() {
            Some(fields) => cut_tree(&mut self.tree, &first, fields)?,
            None => self.tree.split_off(&first, all.end()),
        })
    }

    /// The digest of the leaf of `key`, which holds what `kv` says and
    /// `known` was told.
    fn digest(
        &mut self,
        kv: &FieldedState,
        key: &[u8],
        known: Known,
    ) -> Result<Option<Digest>, PagedError> {
        let versions = match known {
            Known::Unread => kv.versions(key)?,
            Known::Digest(_) | Known::Gone => None,
        };
        if let Some(versions) = versions {
            return Ok(Some(self.olders.follow(key, &versions)));
        }
        self.olders.drop(key);
        Ok(match known {
            Known::Digest(digest) => Some(digest),
            Known::Gone | Known::Unread => None,
        })
    }

    /// The attested root of the state with `summary`.
    pub(crate) fn attested(&self, summary: &Summary) -> Digest {
        summary.attested(self.roots())
    }

    /// The roots of its trees as they are now.
    pub(super) fn roots(&self) -> Roots {
        Roots {
            tree: self.tree.root(),
            graph: self.graph.root(),
        }
    }

    /// `summary` with what makes the attested root of it.
    pub(crate) fn outline(&self, summary: Summary) -> Outline {
        Outline {
            summary,
            roots: self.roots(),
        }
    }

    /// The leaves of `range` of labels, as `contents` gives each label's
    /// content, of the state whose keys are those of `kv`.
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub(super) fn show(
        &self,
        kv: &FieldedState,
        range: (Bound<&[u8]>, Bound<&[u8]>),
        mut contents: impl FnMut(&[u8]) -> Result<Option<Vec<u8>>, PagedError>,
    ) -> Result<Shown, PagedError> {
        let mut opening = Opening::of(kv.fields());
        let witness = self
            .tree
            .witness_opening(range, |plot| opening.leaves(plot));
        let witness = opening.shown(witness)?.ok_or(FieldError::Stale)?;
        // The witness shows what the tree holds: its contents are the
        // ledger's own.
        let contents = witness
            .verify(self.tree.root(), range)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(label, _)| contents(label).transpose())
            .collect::<Result<_, _>>()?;
        Ok(Shown { witness, contents })
    }

    /// A proof of what `read` finds in `graph`: the root of the vertex's
    /// partition's tree, or its absence, and each page the read reads.
    pub(crate) fn prove_graph(
        &self,
        summary: Summary,
        graph: &Partitions,
        read: &GraphRead,
    ) -> Proof {
        Proof {
            summary,
            roots: self.roots(),
            shows: Shows::Graph(self.graph.prove(graph, read)),
        }
    }

    /// A proof of what `kv` holds at version `at` of what `window` asks
    /// for: with the moment `at` was made at, and no key past the one the
    /// window is full with.
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub(crate) fn prove_keys(
        &self,
        summary: Summary,
        kv: &FieldedState,
        window: &Window,
        at: Version,
    ) -> Result<Proof, PagedError> {
        let cut = cut(kv, &summary, window, at)?;
        let labels = window_labels(window, cut.as_deref());
        let mut pasts = Vec::new();
        let then = summary.version();
        let content = |label: &[u8]| {
            let shown = self.show_key((kv, label), |_| Vec::new(), (then, at))?;
            Ok(shown.map(|(content, past)| {
                pasts.extend(past);
                content
            }))
        };
        let range = bounds(&labels);
        let shown = self.show(kv, range, content)?;
        Ok(Proof {
            summary,
            roots: self.roots(),
            shows: Shows::Leaves {
                shown,
                reading: Some(Reading {
                    clock: self.clock(kv, at)?,
                    cut,
                    pasts,
                }),
            },
        })
    }

    /// A proof of what each of `keys` holds in `kv`, all of its newest
    /// version, with the moment that was made at.
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub(crate) fn prove_newest(
        &self,
        summary: Summary,
        kv: &FieldedState,
        keys: &BTreeSet<Vec<u8>>,
    ) -> Result<Proof, PagedError> {
        let now = summary.version();
        let content = |label: &[u8]| {
            let shown = self.show_key((kv, label), |_| Vec::new(), (now, now))?;
            Ok(shown.map(|(content, _)| content))
        };
        let mut each = BTreeMap::new();
        for label in keys.iter().map(|key| key_label(key)) {
            let range = (Bound::Included(&*label), Bound::Included(&*label));
            let shown = self.show(kv, range, content)?;
            let _none = each.insert(label, shown);
        }
        let clock = self.clock(kv, now)?;
        Ok(Proof {
            summary,
            roots: self.roots(),
            shows: Shows::Newest(each, clock),
        })
    }

    /// The moment version `at` of `kv` was made at, as the tree shows it.
    fn clock(&self, kv: &FieldedState, at: Version) -> Result<Clock, PagedError> {
        let (from, first, last) = clock_span(kv, at);
        let moments = (
            Bound::Included(first.as_slice()),
            Bound::Included(last.as_slice()),
        );
        Ok((from, self.show(kv, moments, |label| Ok(marked(kv, label)))?))
    }

    /// A proof of where the transaction across shards `id` stands.
    ///
    /// # Errors
    ///
    /// When a key beside it cannot be read, as for each proof of one leaf.
    pub(crate) fn prove_txn(
        &self,
        summary: Summary,
        kv: &FieldedState,
        id: TxnId,
    ) -> Result<Proof, PagedError> {
        let content = kv.standing(id).map(|standing| standing_content(&standing));
        self.prove_one((summary, kv), &txn_label(id), content.as_deref())
    }

    /// A proof of the messages the apps of the shard sent as `ids`: those
    /// that await their replies.
    pub(crate) fn prove_sent(
        &self,
        summary: Summary,
        kv: &FieldedState,
        ids: &BTreeSet<OutcallId>,
    ) -> Result<Proof, PagedError> {
        self.prove_each((summary, kv), sent_leaves(kv, ids))
    }

    /// A proof of the first mails that the apps of the shard sent a daemon
    /// past one, or of all, which await what came of them.
    pub(crate) fn prove_mails(
        &self,
        summary: Summary,
        kv: &FieldedState,
        wanted: (&DaemonName, Option<OutcallId>),
    ) -> Result<Proof, PagedError> {
        let (labels, through) = self.outgoing.first(kv, wanted, summary.version());
        let shown = self.show(kv, bounds(&labels), |label| Ok(mail_in(kv, label)))?;
        Ok(Proof {
            summary,
            roots: self.roots(),
            shows: Shows::Mails(shown, through),
        })
    }

    /// A proof of what messages `came` to, each as its leaf holds it.
    pub(crate) fn prove_taken(
        &self,
        summary: Summary,
        kv: &FieldedState,
        came: impl IntoIterator<Item = (MessageId, Vec<u8>)>,
    ) -> Result<Proof, PagedError> {
        self.prove_each((summary, kv), taken_leaves(came))
    }

    /// A proof of each of `leaves`, by label, of the state whose keys are
    /// those of `kv`, with `summary`.
    fn prove_each(
        &self,
        (summary, kv): (Summary, &FieldedState),
        leaves: impl IntoIterator<Item = (Vec<u8>, Vec<u8>)>,
    ) -> Result<Proof, PagedError> {
        let mut each = BTreeMap::new();
        for (label, content) in leaves {
            let range = (Bound::Included(&*label), Bound::Included(&*label));
            let shown = self.show(kv, range, |_| Ok(Some(content.clone())))?;
            let _none = each.insert(label, shown);
        }
        Ok(Proof {
            summary,
            roots: self.roots(),
            shows: Shows::Each(each),
        })
    }

    /// A proof of the leaf of `label` alone, which holds `content`, of the
    /// state whose keys are those of `kv`, with `summary`.
    fn prove_one(
        &self,
        (summary, kv): (Summary, &FieldedState),
        label: &[u8],
        content: Option<&[u8]>,
    ) -> Result<Proof, PagedError> {
        let range = (Bound::Included(label), Bound::Included(label));
        let shown = self.show(kv, range, |_| Ok(content.map(<[u8]>::to_vec)))?;
        Ok(Proof {
            summary,
            roots: self.roots(),
            shows: Shows::Leaves {
                shown,
                reading: None,
            },
        })
    }

    /// A proof of what became of ingress `id`, which expires at
    /// `expiry`: the page it is on, or would be.
    pub(crate) fn prove_receipt(
        &self,
        summary: Summary,
        (kv, receipts): (&FieldedState, &Receipts),
        (id, expiry): (IngressId, Time),
    ) -> Result<Proof, PagedError> {
        let page = Page::of(id, expiry);
        let content = receipts.content(page);
        self.prove_one((summary, kv), &page_label(page), content.as_deref())
    }
}

/// Reads the leaves of the tree that are kept in files, for a witness.
struct Opening<'f> {
    /// None for a state whose keys are all in memory: its tree has every
    /// leaf itself.
    fields: Option<&'f Fields>,
    failed: Option<FieldError>,
}

impl<'f> Opening<'f> {
    /// Reads those in `fields`.
    const fn of(fields: Option<&'f Fields>) -> Self {
        Self {
            fields,
            failed: None,
        }
    }

    /// The leaves of `plot`, unless they cannot be read.
    fn leaves(&mut self, plot: &Plot) -> Option<Leaves> {
        oleaph_field::leaves(plot, self.fields?)
            .map_err(|error| self.failed = Some(error))
            .ok()
    }

    /// `witness`, made of what it read.
    ///
    /// # Errors
    ///
    /// When some of that could not be read.
    fn shown(self, witness: Option<Witness>) -> Result<Option<Witness>, PagedError> {
        self.failed.map_or(Ok(witness), |error| Err(error.into()))
    }
}

/// The leaves of the messages of `ids` that apps of `kv` sent and await
/// the replies to: the label and the content of each.
fn sent_leaves(kv: &FieldedState, ids: &BTreeSet<OutcallId>) -> Vec<(Vec<u8>, Vec<u8>)> {
    let sent = ids.iter().filter_map(|id| {
        let content = message_content(kv.awaited(*id)?)?;
        Some((sent_label(*id), content))
    });
    sent.collect()
}

/// The leaves of what messages `came` to: the label of each, and its
/// content.
fn taken_leaves(
    came: impl IntoIterator<Item = (MessageId, Vec<u8>)>,
) -> impl Iterator<Item = (Vec<u8>, Vec<u8>)> {
    let came = came.into_iter();
    came.map(|(id, content)| (taken_label(id), content))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use oleaph_crypto::merkle::Tree;
    use oleaph_storage::{Command, KvState, Noted, Notes as _, Version, WriteBatch};

    use super::{HASHED, Known, READ, Touched, key_label, latest, of_keys};

    #[test]
    fn many_keys_make_the_tree_that_they_make_one_by_one() {
        for count in [0, 1, HASHED + 1, READ, READ + 3 * HASHED + 7] {
            let mut keys = KvState::default();
            let writes = (0..count).fold(WriteBatch::new(), |writes, at| {
                // Of several lengths, so that they part at all depths.
                writes.put(format!("{}/{at}", at % 7), at.to_string())
            });
            let _applied = keys.apply(Version::new(1), Command::Kv(writes)).unwrap();
            let mut tree = Tree::new();
            let mut batch = tree.batch();
            for record in keys.all_versions() {
                let (key, versions) = record.unwrap();
                let was = batch.insert(&key_label(&key), versions.digest());
                assert_eq!(was, None);
            }
            drop(batch);
            let several = of_keys(keys.all_versions()).unwrap();
            assert_eq!(several.root(), tree.root(), "{count}");
        }
    }

    #[test]
    fn what_a_thread_was_told_later_counts() {
        let told = |keys: &[(&str, Known)], moment| {
            let mut told = Touched::default();
            let keys = keys
                .iter()
                .map(|(key, known)| (key.as_bytes().to_vec(), *known));
            told.keys.extend(keys);
            told.note(Noted::Moment(Version::new(moment)));
            told
        };
        let mut all = told(&[("a", Known::Gone), ("b", Known::Gone)], 1);
        let mut second = told(&[("b", Known::Unread)], 2);
        second.join(told(&[("c", Known::Unread)], 3));
        all.join(second);
        assert_eq!(all.moments, BTreeSet::from([1, 2, 3].map(Version::new)));
        let expected = [
            ("a", Known::Gone),
            ("b", Known::Unread),
            ("c", Known::Unread),
        ];
        assert_eq!(
            latest(all.before.clone(), all.keys.clone()),
            expected.map(|(key, known)| (key.as_bytes().to_vec(), known))
        );
        for (at, first) in [("m", "m"), ("p", "m"), ("g", "g")] {
            let mut later = Touched::default();
            later.parted(at.as_bytes());
            all.join(later);
            all.join(Touched::default());
            assert_eq!(all.parted.as_deref(), Some(first.as_bytes()), "{at}");
        }
    }
}
