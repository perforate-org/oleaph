//! The tree a ledger keeps over its state as it applies heights, to name
//! the state by its root and to prove what it holds.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ops::Bound;

use oleaph_crypto::merkle::{Batch, Content, Digest, Sealed, Tree};
use oleaph_graph::{GraphRead, Partitions, Roots as GraphRoots, Vgp};
use oleaph_shard::ShardState;
use oleaph_storage::{
    History, KvState, Message, MessageId, OutcallId, Span, Sure, TxnId, Version, Versions,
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
                Self::Digest(versions_digest(&versions.into()))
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

/// The digest of the leaf of a key that holds `versions`.
pub(super) fn versions_digest(versions: &History<'_>) -> Digest {
    let mut content = Content::new();
    // Versions that do not encode could not have been written.
    let _encoded = versions.encode(&mut content);
    content.digest()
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
    pub(crate) fn of(
        state: &ShardState,
        (receipts, imports): (&Receipts, &Imports),
        taken: impl IntoIterator<Item = (MessageId, Vec<u8>)>,
    ) -> Self {
        let kv = state.kv();
        let mut tree = Tree::new();
        let mut batch = tree.batch();
        for (key, versions) in kv.all_versions().map(Sure::sure) {
            let _new = batch.insert(&key_label(&key), versions_digest(&versions));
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
        Self {
            tree,
            graph: GraphRoots::of(state.graph()),
            sent,
            recent: VecDeque::new(),
        }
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
    pub(crate) fn prove_keys_back(
        &self,
        height: Height,
        kv: &KvState,
        span: &Span,
        at: Option<Version>,
    ) -> Option<Proof> {
        let (_, sealed, graph, summary) = self.recent.iter().find(|(kept, ..)| *kept == height)?;
        let then = summary.version();
        let at = at.unwrap_or(then);
        if at > then {
            return None;
        }
        let (start, end) = span_labels(span);
        let range = (
            start.as_ref().map(Vec::as_slice),
            end.as_ref().map(Vec::as_slice),
        );
        let content = |label: &[u8]| {
            let versions = kv.versions(label.get(1..)?).sure()?;
            Some(versions_content(&versions.as_of(then)?))
        };
        let shown = self.show_back(sealed, range, content)?;
        let (from, first, last) = clock_span(kv, at);
        let moments = (
            Bound::Included(first.as_slice()),
            Bound::Included(last.as_slice()),
        );
        let clock = self.show_back(sealed, moments, |label| marked(kv, label))?;
        Some(Proof {
            summary: summary.clone(),
            roots: Roots {
                tree: sealed.root(),
                graph: *graph,
            },
            shows: Shows::Leaves {
                shown,
                clock: Some((from, clock)),
            },
        })
    }

    /// [`StateTree::prove_txn`] against the tree of `height`, one of the
    /// last it kept: unless it no longer keeps that tree, or the
    /// transaction came further since.
    pub(crate) fn prove_txn_back(&self, height: Height, kv: &KvState, id: TxnId) -> Option<Proof> {
        let content = kv.standing(id).map(|standing| standing_content(&standing));
        self.prove_one_back(height, &txn_label(id), content)
    }

    /// [`StateTree::prove_sent`] against the tree of `height`, as
    /// [`StateTree::prove_txn_back`]: unless the message is answered since.
    pub(crate) fn prove_sent_back(
        &self,
        height: Height,
        kv: &KvState,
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
        let (_, sealed, graph, summary) = self.recent.iter().find(|(kept, ..)| *kept == height)?;
        let range = (Bound::Included(label), Bound::Included(label));
        // One gone since has no content, which is not what it held.
        let content = content.unwrap_or_default();
        let shown = self.show_back(sealed, range, |_| Some(content.clone()))?;
        Some(Proof {
            summary: summary.clone(),
            roots: Roots {
                tree: sealed.root(),
                graph: *graph,
            },
            shows: Shows::Leaves { shown, clock: None },
        })
    }

    /// [`StateTree::show`] in the tree `sealed`, unless what `contents`
    /// gives a leaf is not what that tree held.
    fn show_back(
        &self,
        sealed: &Sealed,
        range: (Bound<&[u8]>, Bound<&[u8]>),
        contents: impl Fn(&[u8]) -> Option<Vec<u8>>,
    ) -> Option<Shown> {
        let witness = self.tree.witness_at(sealed, range)?;
        let leaves = witness.verify(sealed.root(), range).ok()?;
        let contents = leaves
            .into_iter()
            .filter_map(|(label, digest)| {
                contents(label).map(|content| (Digest::of(&content) == digest).then_some(content))
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Shown { witness, contents })
    }

    /// Brings every leaf `touched` names up to date with `state`,
    /// `receipts` and `imports`, all together: a branch above many of them
    /// is hashed once.
    pub(crate) fn update(
        &mut self,
        touched: Touched,
        state: &ShardState,
        (receipts, imports): (&Receipts, &Imports),
    ) {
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
                Known::Unread => kv.versions(&key).sure().as_ref().map(versions_digest),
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
    pub(super) fn show(
        &self,
        range: (Bound<&[u8]>, Bound<&[u8]>),
        contents: impl Fn(&[u8]) -> Option<Vec<u8>>,
    ) -> Shown {
        let witness = self.tree.witness(range);
        // The witness shows what the tree holds: its contents are the
        // ledger's own.
        let contents = witness
            .verify(self.tree.root(), range)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(label, _)| contents(label))
            .collect();
        Shown { witness, contents }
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
                shown: self.show(range, contents),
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
    pub(crate) fn prove_keys(
        &self,
        summary: Summary,
        kv: &KvState,
        span: &Span,
        at: Version,
    ) -> Proof {
        let (start, end) = span_labels(span);
        let content = |label: &[u8]| Some(versions_content(&kv.versions(label.get(1..)?).sure()?));
        let range = (
            start.as_ref().map(Vec::as_slice),
            end.as_ref().map(Vec::as_slice),
        );
        let (from, first, last) = clock_span(kv, at);
        let moments = (
            Bound::Included(first.as_slice()),
            Bound::Included(last.as_slice()),
        );
        Proof {
            summary,
            roots: self.roots(),
            shows: Shows::Leaves {
                shown: self.show(range, content),
                clock: Some((from, self.show(moments, |label| marked(kv, label)))),
            },
        }
    }

    /// A proof of where the transaction across shards `id` stands.
    pub(crate) fn prove_txn(&self, summary: Summary, kv: &KvState, id: TxnId) -> Proof {
        let content = kv.standing(id).map(|standing| standing_content(&standing));
        self.prove_one(summary, &txn_label(id), content.as_deref())
    }

    /// A proof of the message an app of the shard sent as `id`.
    pub(crate) fn prove_sent(&self, summary: Summary, kv: &KvState, id: OutcallId) -> Proof {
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
fn messages(kv: &KvState) -> impl Iterator<Item = (OutcallId, &Message)> {
    kv.outbox()
        .filter_map(|(id, sent)| Some((id, sent.outcall().message()?)))
}

/// What the leaf of the message sent as `id` holds in `kv`.
fn sent_content(kv: &KvState, id: OutcallId) -> Option<Vec<u8>> {
    let (_, message) = messages(kv).find(|(sent, _)| *sent == id)?;
    Some(message_content(message))
}
