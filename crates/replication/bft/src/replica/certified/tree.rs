//! The tree a ledger keeps over its state as it applies heights, to name
//! the state by its root and to prove what it holds.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::convert::Infallible;
use std::ops::Bound;

use oleaph_crypto::merkle::{Batch, Digest, Sealed, Tree, Twig};
use oleaph_graph::{GraphRead, Partitions, Roots as GraphRoots, Vgp};
use oleaph_shard::{FieldedShard, ShardStateOn};
use oleaph_storage::{
    FieldedState, History, KvStateOn, Medium, Message, MessageId, OutcallId, PagedError, Span,
    Sure as _, TxnId, Version, Versions,
};

use super::{
    Outline, Proof, Roots, Shown, Shows, Summary, clock_span, import_label, key_label, marked,
    message_content, moment_content, moment_label, page_label, sent_label, span_labels,
    standing_content, taken_label, txn_label, versions_content,
};
use crate::order::IngressId;
use crate::replica::imports::{ImportId, Imports};
use crate::replica::{Page, Receipts};
use crate::view::{Height, Time};

/// What is known of a key's leaf when a change reaches it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Known {
    /// It is of this digest.
    Digest(Digest),
    /// The key went.
    Gone,
    /// Nothing: it is to be read.
    Unread,
}

impl Known {
    /// The most versions of a key hashed at each change to it. A key
    /// written often keeps thousands: those are read once, however often
    /// it changed.
    const FEW: usize = 4;

    /// The leaf of a key that holds `versions` now.
    pub(super) fn of(versions: Option<&Versions>) -> Self {
        match versions {
            None => Self::Gone,
            Some(versions) if versions.count() <= Self::FEW => {
                Self::Digest(History::from(versions).digest())
            }
            Some(_) => Self::Unread,
        }
    }
}

/// The leaves a block's changes reach, as it applies: brought up to date
/// together once it applied, each once however often it changed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Touched {
    keys: BTreeMap<Vec<u8>, Known>,
    pages: BTreeSet<Page>,
    txns: BTreeSet<TxnId>,
    moments: BTreeSet<Version>,
    imports: BTreeSet<ImportId>,
    partitions: BTreeSet<Vgp>,
    /// What messages from other shards came to, or that it is forgotten.
    taken: BTreeMap<MessageId, Option<Vec<u8>>>,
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

    /// `key`'s leaf, which holds `versions` now, however many.
    pub(crate) fn whole(&mut self, key: Vec<u8>, versions: Option<&History<'_>>) {
        let digest = versions.map(History::digest);
        let _before = self
            .keys
            .insert(key, digest.map_or(Known::Gone, Known::Digest));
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

/// How many of the last heights a ledger keeps the tree of, to prove
/// reads against the state a committee certified while it applies more.
pub(super) const RECENT: usize = 32;

/// The tree a ledger keeps over its keys, its graph and its receipts,
/// as they change.
#[derive(Debug, Clone, Default)]
pub(crate) struct StateTree {
    tree: Tree,
    graph: GraphRoots,
    /// The messages sent that have a leaf.
    sent: BTreeSet<OutcallId>,
    /// The trees of the last heights, oldest first, each with the root
    /// of the graph's then and what its attested root says besides.
    recent: VecDeque<(Height, Sealed, Digest, Summary)>,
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
        let kv = state.kv();
        let mut tree = Tree::new();
        let mut batch = tree.batch();
        for record in kv.all_versions() {
            let (key, versions) = record?;
            let _new = batch.insert(&key_label(&key), versions.digest());
        }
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
        let mut sent = BTreeSet::new();
        for (id, message) in messages(kv) {
            set(&mut batch, &sent_label(id), Some(message_content(message)));
            let _new = sent.insert(id);
        }
        drop(batch);
        Ok(Self {
            tree,
            graph: GraphRoots::of(state.graph()),
            sent,
            recent: VecDeque::new(),
        })
    }

    /// The subtrees of the tree over the keys alone, side by side, all of
    /// it together, each cut as long as `cut` says so of its smallest and
    /// its largest label.
    pub(crate) fn keys(&self, cut: impl FnMut(&[u8], &[u8]) -> bool) -> Vec<Twig> {
        let ends = self.tree.ends(&key_label(&[]));
        ends.and_then(|ends| self.tree.twigs(ends, cut))
            .unwrap_or_default()
    }

    /// The subtree of all its labels from `first` to `last`, if they make
    /// one.
    pub(crate) fn twig(&self, first: &[u8], last: &[u8]) -> Option<Twig> {
        self.tree.twigs((first, last), |_, _| false)?.pop()
    }

    /// Makes it the tree of `state`, `receipts` and `imports`, which another
    /// replica reached: `touched` names every leaf that may differ. It
    /// proves nothing of the heights before.
    ///
    /// # Errors
    ///
    /// When a key of those not told what they hold cannot be read.
    pub(crate) fn leap(
        &mut self,
        touched: Touched,
        state: &FieldedShard,
        held: (&Receipts, &Imports),
    ) -> Result<(), PagedError> {
        self.update(touched, state, held)?;
        self.graph = GraphRoots::of(state.graph());
        self.recent.clear();
        let now = self.tree.seal();
        self.tree.release(&now);
        Ok(())
    }

    /// Keeps the tree as it is now, the tree of `height`, whose attested
    /// root says `summary` besides: for the last [`RECENT`] heights.
    pub(crate) fn seal(&mut self, height: Height, summary: Summary) {
        let graph = self.graph.root();
        self.recent
            .push_back((height, self.tree.seal(), graph, summary));
        if self.recent.len() > RECENT {
            let _oldest = self.recent.pop_front();
        }
        if let Some((_, oldest, ..)) = self.recent.front() {
            self.tree.release(oldest);
        }
    }

    /// [`StateTree::prove_keys`] against the tree of `height`, one of
    /// the last it kept, with what `kv`, now, says it held then: unless
    /// it no longer keeps that tree, or `kv` forgot what it held there.
    /// It proves `span` at version `at`, or at the version of that height
    /// without one.
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub(crate) fn prove_keys_back(
        &self,
        height: Height,
        kv: &FieldedState,
        span: &Span,
        at: Option<Version>,
    ) -> Result<Option<Proof>, PagedError> {
        let Some((sealed, graph, summary)) = self.kept(height) else {
            return Ok(None);
        };
        let then = summary.version();
        let at = at.unwrap_or(then);
        if at > then {
            return Ok(None);
        }
        let (start, end) = span_labels(span);
        let range = (
            start.as_ref().map(Vec::as_slice),
            end.as_ref().map(Vec::as_slice),
        );
        let content = |label: &[u8]| {
            let now = versions_of(kv, label)?;
            let held = now.as_ref().and_then(|versions| versions.as_of(then));
            Ok(held.map(|versions| versions_content(&versions)))
        };
        let (from, first, last) = clock_span(kv, at);
        let moments = (
            Bound::Included(first.as_slice()),
            Bound::Included(last.as_slice()),
        );
        let Some(shown) = self.show_back::<PagedError>(sealed, range, content)? else {
            return Ok(None);
        };
        let clock = self
            .show_back::<Infallible>(sealed, moments, |label| Ok(marked(kv, label)))
            .sure();
        Ok(clock.map(|clock| Proof {
            summary: summary.clone(),
            roots: Roots {
                tree: sealed.root(),
                graph,
            },
            shows: Shows::Leaves {
                shown,
                clock: Some((from, clock)),
            },
        }))
    }

    /// The tree of `height`, one of the last it kept, with the root of its
    /// graph and what its attested root says besides.
    fn kept(&self, height: Height) -> Option<(&Sealed, Digest, &Summary)> {
        self.recent
            .iter()
            .find(|(kept, ..)| *kept == height)
            .map(|(_, sealed, graph, summary)| (sealed, *graph, summary))
    }

    /// [`StateTree::prove_txn`] against the tree of `height`, one of the
    /// last it kept: unless it no longer keeps that tree, or the
    /// transaction came further since.
    pub(crate) fn prove_txn_back(
        &self,
        height: Height,
        kv: &FieldedState,
        id: TxnId,
    ) -> Option<Proof> {
        let content = kv.standing(id).map(|standing| standing_content(&standing));
        self.prove_one_back(height, &txn_label(id), content)
    }

    /// [`StateTree::prove_sent`] against the tree of `height`, as
    /// [`StateTree::prove_txn_back`]: unless the message is answered since.
    pub(crate) fn prove_sent_back(
        &self,
        height: Height,
        kv: &FieldedState,
        id: OutcallId,
    ) -> Option<Proof> {
        self.prove_one_back(height, &sent_label(id), sent_content(kv, id))
    }

    /// [`StateTree::prove_taken`] against the tree of `height`, as
    /// [`StateTree::prove_txn_back`]: unless the message was taken since.
    pub(crate) fn prove_taken_back(
        &self,
        height: Height,
        (id, content): (MessageId, Option<Vec<u8>>),
    ) -> Option<Proof> {
        self.prove_one_back(height, &taken_label(id), content)
    }

    /// A proof of the leaf of `label` alone against the tree of `height`,
    /// one of the last it kept: unless it no longer keeps that tree, or
    /// the leaf held something other than `content`, what it holds now.
    fn prove_one_back(
        &self,
        height: Height,
        label: &[u8],
        content: Option<Vec<u8>>,
    ) -> Option<Proof> {
        let (sealed, graph, summary) = self.kept(height)?;
        let range = (Bound::Included(label), Bound::Included(label));
        // One gone since has no content, which is not what it held.
        let content = content.unwrap_or_default();
        let shown = self
            .show_back::<Infallible>(sealed, range, |_| Ok(Some(content.clone())))
            .sure()?;
        Some(Proof {
            summary: summary.clone(),
            roots: Roots {
                tree: sealed.root(),
                graph,
            },
            shows: Shows::Leaves { shown, clock: None },
        })
    }

    /// [`StateTree::show`] in the tree `sealed`, unless what `contents`
    /// gives a leaf is not what that tree held.
    fn show_back<E>(
        &self,
        sealed: &Sealed,
        range: (Bound<&[u8]>, Bound<&[u8]>),
        contents: impl Fn(&[u8]) -> Result<Option<Vec<u8>>, E>,
    ) -> Result<Option<Shown>, E> {
        let Some(witness) = self.tree.witness_at(sealed, range) else {
            return Ok(None);
        };
        let Ok(leaves) = witness.verify(sealed.root(), range) else {
            return Ok(None);
        };
        let mut held = Vec::new();
        for (label, digest) in leaves {
            let Some(content) = contents(label)? else {
                continue;
            };
            if Digest::of(&content) != digest {
                return Ok(None);
            }
            held.push(content);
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
            keys,
            pages,
            txns,
            moments,
            imports: opened,
            partitions,
            taken,
        } = touched;
        let kv = state.kv();
        self.graph.update(state.graph(), partitions);
        let mut batch = self.tree.batch();
        for (key, known) in keys {
            let digest = match known {
                Known::Digest(digest) => Some(digest),
                Known::Gone => None,
                Known::Unread => kv.versions(&key)?.as_ref().map(History::digest),
            };
            put(&mut batch, &key_label(&key), digest);
        }
        for page in pages {
            put(&mut batch, &page_label(page), receipts.digest(page));
        }
        for id in txns {
            let content = kv.standing(id).map(|standing| standing_content(&standing));
            set(&mut batch, &txn_label(id), content);
        }
        for version in moments {
            set(
                &mut batch,
                &moment_label(version),
                kv.moment_of(version).map(moment_content),
            );
        }
        for id in opened {
            set(&mut batch, &import_label(id), imports.content(id));
        }
        for (id, content) in taken {
            set(&mut batch, &taken_label(id), content);
        }
        // What an app asked for never changes: it is there until answered.
        let mut answered = std::mem::take(&mut self.sent);
        for (id, message) in messages(kv) {
            if !answered.remove(&id) {
                set(&mut batch, &sent_label(id), Some(message_content(message)));
            }
            let _new = self.sent.insert(id);
        }
        for id in answered {
            let _old = batch.remove(&sent_label(id));
        }
        Ok(())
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
    /// content.
    pub(super) fn show<E>(
        &self,
        range: (Bound<&[u8]>, Bound<&[u8]>),
        contents: impl Fn(&[u8]) -> Result<Option<Vec<u8>>, E>,
    ) -> Result<Shown, E> {
        let witness = self.tree.witness(range);
        // The witness shows what the tree holds: its contents are the
        // ledger's own.
        let contents = witness
            .verify(self.tree.root(), range)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(label, _)| contents(label).transpose())
            .collect::<Result<_, E>>()?;
        Ok(Shown { witness, contents })
    }

    /// A proof of `range` of labels, with `summary`, as `contents` gives
    /// each label's content.
    fn prove(
        &self,
        summary: Summary,
        range: (Bound<&[u8]>, Bound<&[u8]>),
        contents: impl Fn(&[u8]) -> Option<Vec<u8>>,
    ) -> Proof {
        Proof {
            summary,
            roots: self.roots(),
            shows: Shows::Leaves {
                shown: self
                    .show::<Infallible>(range, |label| Ok(contents(label)))
                    .sure(),
                clock: None,
            },
        }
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

    /// A proof of what `kv` holds in `span`, or of `key` alone, at
    /// version `at`: with the moment `at` was made at.
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub(crate) fn prove_keys(
        &self,
        summary: Summary,
        kv: &FieldedState,
        span: &Span,
        at: Version,
    ) -> Result<Proof, PagedError> {
        let (start, end) = span_labels(span);
        let content = |label: &[u8]| {
            let versions = versions_of(kv, label)?;
            Ok(versions.map(|versions| versions_content(&versions)))
        };
        let range = (
            start.as_ref().map(Vec::as_slice),
            end.as_ref().map(Vec::as_slice),
        );
        let (from, first, last) = clock_span(kv, at);
        let moments = (
            Bound::Included(first.as_slice()),
            Bound::Included(last.as_slice()),
        );
        let moments = self.show::<Infallible>(moments, |label| Ok(marked(kv, label)));
        Ok(Proof {
            summary,
            roots: self.roots(),
            shows: Shows::Leaves {
                shown: self.show::<PagedError>(range, content)?,
                clock: Some((from, moments.sure())),
            },
        })
    }

    /// A proof of where the transaction across shards `id` stands.
    pub(crate) fn prove_txn(&self, summary: Summary, kv: &FieldedState, id: TxnId) -> Proof {
        let content = kv.standing(id).map(|standing| standing_content(&standing));
        self.prove_one(summary, &txn_label(id), content.as_deref())
    }

    /// A proof of the message an app of the shard sent as `id`.
    pub(crate) fn prove_sent(&self, summary: Summary, kv: &FieldedState, id: OutcallId) -> Proof {
        self.prove_one(summary, &sent_label(id), sent_content(kv, id).as_deref())
    }

    /// A proof of what message `id` came to, `content` as its leaf holds
    /// it.
    pub(crate) fn prove_taken(
        &self,
        summary: Summary,
        (id, content): (MessageId, Option<&[u8]>),
    ) -> Proof {
        self.prove_one(summary, &taken_label(id), content)
    }

    /// A proof of the leaf of `label` alone, which holds `content`.
    fn prove_one(&self, summary: Summary, label: &[u8], content: Option<&[u8]>) -> Proof {
        let range = (Bound::Included(label), Bound::Included(label));
        self.prove(summary, range, |_| content.map(<[u8]>::to_vec))
    }

    /// A proof of what became of ingress `id`, which expires at
    /// `expiry`: the page it is on, or would be.
    pub(crate) fn prove_receipt(
        &self,
        summary: Summary,
        receipts: &Receipts,
        (id, expiry): (IngressId, Time),
    ) -> Proof {
        let page = Page::of(id, expiry);
        self.prove_one(
            summary,
            &page_label(page),
            receipts.content(page).as_deref(),
        )
    }
}

/// The messages the apps of `kv` sent and await the replies to.
fn messages<M: Medium>(kv: &KvStateOn<M>) -> impl Iterator<Item = (OutcallId, &Message)> {
    kv.outbox()
        .filter_map(|(id, sent)| Some((id, sent.outcall().message()?)))
}

/// The versions `kv` holds of the key whose leaf `label` labels.
fn versions_of<'k>(kv: &'k FieldedState, label: &[u8]) -> Result<Option<History<'k>>, PagedError> {
    label.get(1..).map_or(Ok(None), |key| kv.versions(key))
}

/// What the leaf of the message sent as `id` holds in `kv`.
fn sent_content(kv: &FieldedState, id: OutcallId) -> Option<Vec<u8>> {
    let (_, message) = messages(kv).find(|(sent, _)| *sent == id)?;
    Some(message_content(message))
}
