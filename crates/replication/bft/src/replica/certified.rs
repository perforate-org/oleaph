//! The state a committee vouches for after every block, and proofs of
//! what it holds.
//!
//! After each block, a replica names its whole state by one [`Digest`],
//! the shard's *attested root*: the hash of a [`Summary`] (the shard, its
//! newest version and retention, the ledger's clock, the digest of
//! its [`Terms`](crate::Terms) and the state it last kept, a
//! [`Milestone`]) and of the root
//! of a [`Tree`] that holds
//!
//! - each key, under `k` and the key, with its [`Versions`] as they
//!   encode, so that a read at any version still readable is proved;
//! - each version the state keeps the moment of, under `c` and the
//!   version, `u64` big-endian, with the moment, `u64`: a read at a
//!   version judges deadlines at the moment of the last of them at or
//!   before it, so a proof of keys shows that one, and that no other
//!   comes between;
//! - each page of receipts the ledger keeps, under `r`, the slot, `u64`
//!   big-endian, and the two bytes the page's ingress ids start with:
//!   the count of receipts, `u32`, then for each, in order of id, the
//!   ingress id, its expiry, `u64`, and the receipt as it encodes;
//! - each transaction across shards the state knows of, under `t` and
//!   the transaction's id, `u128` big-endian, with its [`Standing`] as it
//!   encodes: so that another shard can tell how far it came here;
//! - each open import, under `i` and its id, `u128` big-endian, with its
//!   sender, its opening and the places of the parcels it staged, whose
//!   digests the opening lists.
//!
//! and of the root of the graph's trees ([`GraphRoots`]): a
//! [`Dense`](oleaph_crypto::merkle::Dense) tree over each partition's
//! pages, each leaf a page's number and bytes, whose root names the count
//! of pages too, and a [`Tree`] of those roots, under each partition's
//! number, `u16` big-endian. A partition's root follows from its pages
//! alone, wherever it is held, and a read of the graph is proved by the
//! pages it reads and the hashes beside them ([`Paged`]).
//!
//! The trees' shape follows from what they hold alone, so every honest
//! replica that applied the same blocks names the same root. A [`Proof`]
//! is a summary and a witness of the part of the tree a read needs, with
//! the contents of the leaves in it, and checks against an attested root
//! that the committee signed.

use oleaph_storage::Sure;
use std::collections::{BTreeSet, VecDeque};
use std::io::{self, Write};
use std::ops::Bound;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_crypto::merkle::{Batch, Digest, Invalid, Sealed, Tree, Witness};
use oleaph_graph::{Neighboring, Neighbors, Paged, Partitions, Roots as GraphRoots, Unpaged, Vgp};
use oleaph_shard::{Shard, ShardId, ShardState};
use oleaph_storage::{
    Deadline, End, KvState, Retention, Span, Standing, Stored, TxnId, Unreadable, Version, Versions,
};

use super::imports::{ImportId, Imports, moment};
use super::terms::Terms;
use crate::attest::Certificate;
use crate::checkpoint::Milestone;
use crate::committee::{Conveyance, Vouchers};
use crate::order::IngressId;
use crate::rejection::Rejection;
use crate::replica::{Lookup, Page, Receipt, Receipts};
use crate::view::{Height, Time};

/// What a key's label starts with.
const KEY: u8 = b'k';
/// What the label of a version's moment starts with.
const MOMENT: u8 = b'c';
/// What a receipt's label starts with.
const RECEIPT: u8 = b'r';
/// What the label of a transaction across shards starts with.
const TXN: u8 = b't';
/// What the label of an open import starts with.
const IMPORT: u8 = b'i';
/// The context of an attested root.
const ATTESTED: &str = "oleaph-bft 2026-11 attested state";

/// The label of `key` in the tree.
fn key_label(key: &[u8]) -> Vec<u8> {
    [&[KEY][..], key].concat()
}

/// The label of the moment of `version` in the tree.
fn moment_label(version: Version) -> Vec<u8> {
    [&[MOMENT][..], &version.get().to_be_bytes()].concat()
}

/// The moments a proof of version `at` shows: from the last one made at
/// or before `at` (or the first version, if none was) to `at`, with the
/// labels of both ends.
fn clock_span(kv: &KvState, at: Version) -> (Version, Vec<u8>, Vec<u8>) {
    let from = kv
        .moments()
        .take_while(|&(version, _)| version <= at)
        .last()
        .map_or(Version::ZERO, |(version, _)| version);
    (from, moment_label(from), moment_label(at))
}

/// What the leaf of the moment labelled `label` holds in `kv`.
fn marked(kv: &KvState, label: &[u8]) -> Option<Vec<u8>> {
    let version = Version::new(u64::from_be_bytes(label.get(1..)?.try_into().ok()?));
    Some(moment_content(kv.moment_of(version)?))
}

/// The label of `page` of receipts in the tree.
fn page_label(page: Page) -> Vec<u8> {
    [
        &[RECEIPT][..],
        &page.slot().get().to_be_bytes(),
        &page.prefix(),
    ]
    .concat()
}

/// The label of the transaction across shards `id` in the tree.
fn txn_label(id: TxnId) -> Vec<u8> {
    [&[TXN][..], &id.get().to_be_bytes()].concat()
}

/// The label of import `id` in the tree.
fn import_label(id: ImportId) -> Vec<u8> {
    [&[IMPORT][..], &id.get().to_be_bytes()].concat()
}

/// The content of a transaction's leaf.
fn standing_content(standing: &Standing) -> Vec<u8> {
    let mut content = Vec::new();
    // A primary key that did not encode could not have been prepared or
    // decided.
    let _encoded = standing.encode(&mut content);
    content
}

/// The labels of the keys in `span`.
fn span_labels(span: &Span) -> (Bound<Vec<u8>>, Bound<Vec<u8>>) {
    let end = match span.end() {
        End::Before(end) => Bound::Excluded(key_label(end)),
        // Past every key: the first label after the keys'.
        End::Unbounded | _ => Bound::Excluded(vec![RECEIPT]),
    };
    (Bound::Included(key_label(span.start())), end)
}

/// The content of `page`'s leaf, unless it holds no receipt.
fn page_content(receipts: &Receipts, page: Page) -> Option<Vec<u8>> {
    let mut count: u32 = 0;
    let mut content = vec![0; 4];
    for (id, expiry, receipt) in receipts.page(page) {
        count = count.saturating_add(1);
        content.extend_from_slice(id.as_bytes());
        content.extend_from_slice(&expiry.get().to_le_bytes());
        // A receipt that did not encode could not have been decoded or
        // kept.
        let _encoded = receipt.encode(&mut content);
    }
    let head = content.get_mut(..4)?;
    head.copy_from_slice(&count.to_le_bytes());
    (count > 0).then_some(content)
}

/// The receipt of ingress `id` in `content`, a page's leaf, if it is
/// there.
fn on_page(content: &[u8], id: IngressId) -> Result<Option<Receipt>, DecodeError> {
    let mut reader = Reader::new(content);
    let count: u32 = reader.read()?;
    let mut found = None;
    for _ in 0..count {
        let listed = IngressId::new(reader.read()?);
        let _expiry: u64 = reader.read()?;
        let receipt = Receipt::decode(&mut reader)?;
        if listed == id {
            found = Some(receipt);
        }
    }
    reader.finish()?;
    Ok(found)
}

/// The content of a moment's leaf.
fn moment_content(moment: Deadline) -> Vec<u8> {
    moment.millis().to_le_bytes().to_vec()
}

/// The content of a key's leaf.
fn versions_content(versions: &Versions) -> Vec<u8> {
    let mut content = Vec::new();
    // Versions that do not encode could not have been written.
    let _encoded = versions.encode(&mut content);
    content
}

/// What an attested root says of the shard besides its keys and
/// receipts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    shard: Shard,
    version: Version,
    retention: Retention,
    clock: Time,
    terms: Digest,
    kept: Milestone,
}

impl Summary {
    /// The summary of `state` with the ledger's clock at `clock`, on
    /// `terms`, the last state kept before it `kept`.
    pub(crate) fn of(state: &ShardState, clock: Time, terms: &Terms, kept: Milestone) -> Self {
        Self {
            shard: state.shard().clone(),
            version: state.kv().version(),
            retention: state.kv().retention(),
            clock,
            terms: terms.digest(),
            kept,
        }
    }

    /// The state the shard kept at its last checkpoint before this
    /// ledger's height.
    #[must_use]
    pub const fn kept(&self) -> Milestone {
        self.kept
    }

    /// The shard as it is.
    #[must_use]
    pub const fn shard(&self) -> &Shard {
        &self.shard
    }

    /// Its newest version.
    #[must_use]
    pub const fn version(&self) -> Version {
        self.version
    }

    /// The ledger's clock: the latest time of a decided block.
    #[must_use]
    pub const fn clock(&self) -> Time {
        self.clock
    }

    /// Whether the shard gave away the span of `conveyance`.
    #[must_use]
    pub fn gave(&self, conveyance: &Conveyance) -> bool {
        conveyance.is_given_by(&self.shard)
    }

    /// The moment the shard judges deadlines at, by its clock.
    #[must_use]
    pub const fn moment(&self) -> Deadline {
        moment(self.clock)
    }

    /// Writes the summary: the shard, then the version, the retention and
    /// the clock, `u64` each, then the digest of the terms and the state
    /// last kept.
    ///
    /// # Errors
    ///
    /// When `out` fails or the shard does not encode.
    pub fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        self.shard.encode(out)?;
        out.write_all(&self.version.get().to_le_bytes())?;
        out.write_all(&self.retention.get().get().to_le_bytes())?;
        out.write_all(&self.clock.get().to_le_bytes())?;
        out.write_all(self.terms.as_bytes())?;
        self.kept.encode(out)
    }

    /// Reads a summary [`Summary::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early or the shard or retention is not valid.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let shard = Shard::decode(reader)?;
        let version = Version::new(reader.read()?);
        let retention = std::num::NonZeroU64::new(reader.read()?).ok_or(DecodeError::Invalid)?;
        let clock = Time::new(reader.read()?);
        let terms = Digest::new(reader.read()?);
        let kept = Milestone::decode(reader)?;
        Ok(Self {
            shard,
            version,
            retention: Retention::new(retention),
            clock,
            terms,
            kept,
        })
    }

    /// What a read of `span` at version `at` finds instead of keys, if
    /// the shard does not answer it: the span is not all the shard's, or
    /// the version is not readable.
    fn refuses(&self, span: &Span, at: Version) -> Option<Keys> {
        let last = match span.end() {
            End::Before(before) => Bound::Excluded(before.as_slice()),
            End::Unbounded | _ => Bound::Unbounded,
        };
        if !self.shard.keys().holds(Bound::Included(span.start()), last) {
            return Some(Keys::Misrouted(self.shard.clone()));
        }
        self.retention
            .readable(self.version, at)
            .err()
            .map(Keys::Unreadable)
    }

    /// The attested root of a state with this summary, `roots` naming
    /// its trees.
    fn attested(&self, roots: Roots) -> Digest {
        let mut summary = Vec::new();
        // A shard that did not encode could not have been decoded.
        let _encoded = self.encode(&mut summary);
        let mut hasher = blake3::Hasher::new_derive_key(ATTESTED);
        let _hasher = hasher
            .update(&summary)
            .update(roots.tree.as_bytes())
            .update(roots.graph.as_bytes());
        Digest::new(*hasher.finalize().as_bytes())
    }
}

/// The roots of a state's two trees: the tree of its keys, receipts and
/// the rest, and the tree of its graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Roots {
    tree: Digest,
    graph: Digest,
}

impl Roots {
    /// Writes the root of the tree, then of the graph's.
    fn encode(self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        out.write_all(self.tree.as_bytes())?;
        out.write_all(self.graph.as_bytes())
    }

    /// Reads what [`Roots::encode`] wrote.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let tree = Digest::new(reader.read()?);
        let graph = Digest::new(reader.read()?);
        Ok(Self { tree, graph })
    }
}

/// What an attested root says of the shard besides its keys and
/// receipts, with what makes the root of it.
///
/// That is the summary, and the root of the tree of keys and receipts.
/// Whoever holds the committee's word for the root learns from it which
/// state the shard kept last, and nothing of the keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outline {
    summary: Summary,
    roots: Roots,
}

impl Outline {
    /// The summary, once it checks against `root`, an attested root.
    ///
    /// # Errors
    ///
    /// When the summary and the tree's root do not hash to `root`.
    pub fn state(&self, root: Digest) -> Result<&Summary, Unproved> {
        if self.summary.attested(self.roots) == root {
            Ok(&self.summary)
        } else {
            Err(Unproved::Witness(Invalid::Root))
        }
    }

    /// Writes the summary, then the roots of the trees.
    ///
    /// # Errors
    ///
    /// As [`Summary::encode`].
    pub fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        self.summary.encode(out)?;
        self.roots.encode(out)
    }

    /// Reads an outline [`Outline::encode`] wrote.
    ///
    /// # Errors
    ///
    /// As [`Summary::decode`], or when the bytes end early.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let summary = Summary::decode(reader)?;
        let roots = Roots::decode(reader)?;
        Ok(Self { summary, roots })
    }
}

/// The leaves a block's changes reach, as it applies: brought up to date
/// together once it applied, each once however often it changed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Touched {
    keys: BTreeSet<Vec<u8>>,
    pages: BTreeSet<Page>,
    txns: BTreeSet<TxnId>,
    moments: BTreeSet<Version>,
    imports: BTreeSet<ImportId>,
    partitions: BTreeSet<Vgp>,
}

impl Touched {
    /// `key`'s leaf.
    pub(crate) fn key(&mut self, key: &[u8]) {
        if !self.keys.contains(key) {
            let _new = self.keys.insert(key.to_vec());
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

    /// The leaves of partition `vgp` of the graph.
    pub(crate) fn partition(&mut self, vgp: Vgp) {
        let _new = self.partitions.insert(vgp);
    }
}

/// Sets `label`'s leaf to the digest of `content`, or takes it out.
fn set(batch: &mut Batch<'_>, label: &[u8], content: Option<Vec<u8>>) {
    let _old = match content {
        Some(content) => batch.insert(label, Digest::of(&content)),
        None => batch.remove(label),
    };
}

/// How many of the last heights a ledger keeps the tree of, to prove
/// reads against the state a committee certified while it applies more.
const RECENT: usize = 32;

/// The tree a ledger keeps over its keys, its graph and its receipts,
/// as they change.
#[derive(Debug, Clone, Default)]
pub(crate) struct StateTree {
    tree: Tree,
    graph: GraphRoots,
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
    /// The tree of everything `state`, `receipts` and `imports` hold.
    pub(crate) fn of(state: &ShardState, receipts: &Receipts, imports: &Imports) -> Self {
        let kv = state.kv();
        let mut tree = Tree::new();
        let mut batch = tree.batch();
        for (key, versions) in kv.all_versions().map(Sure::sure) {
            let _new = batch.insert(&key_label(&key), Digest::of(&versions_content(&versions)));
        }
        let pages: BTreeSet<Page> = receipts
            .iter()
            .map(|(id, expiry, _)| Page::of(id, expiry))
            .collect();
        for page in pages {
            set(&mut batch, &page_label(page), page_content(receipts, page));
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
        drop(batch);
        Self {
            tree,
            graph: GraphRoots::of(state.graph()),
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
            Some(versions_content(versions.as_of(then)?.as_ref()))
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
        let (_, sealed, graph, summary) = self.recent.iter().find(|(kept, ..)| *kept == height)?;
        let label = txn_label(id);
        let range = (
            Bound::Included(label.as_slice()),
            Bound::Included(label.as_slice()),
        );
        // One forgotten since has no content, which is not what it held.
        let content = kv
            .standing(id)
            .map_or_else(Vec::new, |standing| standing_content(&standing));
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
        } = touched;
        let kv = state.kv();
        self.graph.update(state.graph(), partitions);
        let mut batch = self.tree.batch();
        for key in keys {
            let content = kv
                .versions(&key)
                .sure()
                .map(|versions| versions_content(&versions));
            set(&mut batch, &key_label(&key), content);
        }
        for page in pages {
            set(&mut batch, &page_label(page), page_content(receipts, page));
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
    }

    /// The attested root of the state with `summary`.
    pub(crate) fn attested(&self, summary: &Summary) -> Digest {
        summary.attested(self.roots())
    }

    /// The roots of its trees as they are now.
    fn roots(&self) -> Roots {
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
    fn show(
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

    /// A proof of what a read of `neighbors` finds in `graph`: the root
    /// of the vertex's partition's tree, or its absence, and each page
    /// the read reads.
    pub(crate) fn prove_neighbors(
        &self,
        summary: Summary,
        graph: &Partitions,
        neighbors: &Neighbors,
    ) -> Proof {
        Proof {
            summary,
            roots: self.roots(),
            shows: Shows::Graph(self.graph.prove(graph, neighbors)),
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
        let content = |label: &[u8]| Some(versions_content(&*kv.versions(label.get(1..)?).sure()?));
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
        let label = txn_label(id);
        let content = |_: &[u8]| Some(standing_content(&kv.standing(id)?));
        self.prove(
            summary,
            (
                Bound::Included(label.as_slice()),
                Bound::Included(label.as_slice()),
            ),
            content,
        )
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
        let label = page_label(page);
        let content = |_: &[u8]| page_content(receipts, page);
        self.prove(
            summary,
            (
                Bound::Included(label.as_slice()),
                Bound::Included(label.as_slice()),
            ),
            content,
        )
    }
}

/// Why a proof does not show what was asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unproved {
    /// Its witness does not check against the root.
    #[error("{0}")]
    Witness(Invalid),
    /// A leaf's content is missing or does not match its digest, or does
    /// not decode.
    #[error("a leaf's content does not match the witness")]
    Content,
}

/// A summary and a witness of part of the tree, which an attested root
/// vouches for: see [`Proof::keys`] and [`Proof::status`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proof {
    summary: Summary,
    /// The roots of the trees the witnesses are of.
    roots: Roots,
    shows: Shows,
}

/// The moment of the version a proof of keys reads: the version the
/// leaves of moments start from, and those leaves.
type Clock = (Version, Shown);

/// What a proof shows.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Shows {
    /// Leaves of the tree of keys, receipts and the rest.
    Leaves {
        shown: Shown,
        /// For a proof of keys, the moment of the version read: the
        /// leaves of moments from this version on to the one read.
        clock: Option<Clock>,
    },
    /// Pages of the graph a read reads.
    Graph(Paged),
}

impl Shows {
    /// What it shows of the tree of keys and the rest: none for a read
    /// of the graph.
    const fn leaves(&self) -> Result<(&Shown, Option<&Clock>), Unproved> {
        match self {
            Self::Leaves { shown, clock } => Ok((shown, clock.as_ref())),
            Self::Graph(_) => Err(Unproved::Content),
        }
    }
}

/// A witness of a range of labels, and the contents of the leaves it
/// shows there, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Shown {
    witness: Witness,
    contents: Vec<Vec<u8>>,
}

impl Shown {
    /// The leaves it shows in `range`, with their contents, after checking
    /// all of it against `tree`.
    fn leaves(
        &self,
        tree: Digest,
        range: (Bound<&[u8]>, Bound<&[u8]>),
    ) -> Result<Vec<Leaf<'_>>, Unproved> {
        let shown = self
            .witness
            .verify(tree, range)
            .map_err(Unproved::Witness)?;
        if shown.len() != self.contents.len() {
            return Err(Unproved::Content);
        }
        shown
            .into_iter()
            .zip(&self.contents)
            .map(|((label, digest), content)| {
                if Digest::of(content) == digest {
                    Ok((label.to_vec(), content.as_slice()))
                } else {
                    Err(Unproved::Content)
                }
            })
            .collect()
    }

    /// Writes the witness, then the count of contents, `u32`, and each
    /// length prefixed.
    fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        self.witness.encode(out)?;
        let count = u32::try_from(self.contents.len()).map_err(io::Error::other)?;
        out.write_all(&count.to_le_bytes())?;
        self.contents
            .iter()
            .try_for_each(|content| put_bytes(out, content))
    }

    /// Reads what [`Shown::encode`] wrote.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let witness = Witness::decode(reader)?;
        let count = reader.read::<u32>()?;
        let mut contents = Vec::new();
        for _ in 0..count {
            contents.push(reader.bytes()?.to_vec());
        }
        Ok(Self { witness, contents })
    }
}

/// A leaf a proof shows: its label and its content.
type Leaf<'proof> = (Vec<u8>, &'proof [u8]);

/// What a proof of a span shows.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Keys {
    /// The entries at the version read, in key order.
    Read(Vec<(Vec<u8>, Vec<u8>)>),
    /// The version cannot be read.
    Unreadable(Unreadable),
    /// The span is not all the shard's: this is the shard.
    Misrouted(Shard),
}

impl Proof {
    /// The summary it carries, which the attested root it is checked
    /// against vouches for.
    #[must_use]
    pub const fn summary(&self) -> &Summary {
        &self.summary
    }

    /// The summary, once it checks against `root`.
    ///
    /// # Errors
    ///
    /// When the summary and the tree's root do not hash to `root`.
    pub fn state(&self, root: Digest) -> Result<&Summary, Unproved> {
        if self.summary.attested(self.roots) == root {
            Ok(&self.summary)
        } else {
            Err(Unproved::Witness(Invalid::Root))
        }
    }

    /// The leaves the witness shows in `range`, with their contents,
    /// after checking all of it against `root`.
    fn leaves(
        &self,
        root: Digest,
        range: (Bound<&[u8]>, Bound<&[u8]>),
    ) -> Result<Vec<Leaf<'_>>, Unproved> {
        let _summary = self.state(root)?;
        self.shows.leaves()?.0.leaves(self.roots.tree, range)
    }

    /// The moment a read at `at` judges deadlines at, after checking it
    /// against `root`: that of the last version at or before `at` whose
    /// moment the state keeps, the one version the range shows, or the
    /// clock's start when there is none.
    /// At the newest version, the summary's clock if it is later: the
    /// newest version holds until the next command.
    fn moment(&self, root: Digest, at: Version) -> Result<Deadline, Unproved> {
        let summary = self.state(root)?;
        let (from, shown) = self.shows.leaves()?.1.ok_or(Unproved::Content)?;
        let (first, last) = (moment_label(*from), moment_label(at));
        let range = (
            Bound::Included(first.as_slice()),
            Bound::Included(last.as_slice()),
        );
        let leaves = shown.leaves(self.roots.tree, range)?;
        // The range starts at the version whose moment holds at `at`, so
        // it shows that one alone.
        let marked = match leaves.as_slice() {
            [(_, content)] => {
                let millis = (*content).try_into().map_err(|_| Unproved::Content)?;
                Deadline::new(u64::from_le_bytes(millis))
            }
            // Nothing between: the range must reach back to the start.
            [] if *from == Version::ZERO => Deadline::new(0),
            [] | [_, _, ..] => return Err(Unproved::Content),
        };
        Ok(if at == summary.version {
            marked.max(moment(summary.clock))
        } else {
            marked
        })
    }

    /// What the shard held in `span` at version `at`, as the state whose
    /// attested root is `root` shows.
    ///
    /// # Errors
    ///
    /// [`Unproved`] when the proof is not of that state, or does not show
    /// all of `span`.
    pub fn keys(&self, root: Digest, at: Version, span: &Span) -> Result<Keys, Unproved> {
        let (start, end) = span_labels(span);
        let range = (
            start.as_ref().map(Vec::as_slice),
            end.as_ref().map(Vec::as_slice),
        );
        let leaves = self.leaves(root, range)?;
        let summary = &self.summary;
        if let Some(refused) = summary.refuses(span, at) {
            return Ok(refused);
        }
        let now = self.moment(root, at)?;
        let mut entries = Vec::new();
        for (label, content) in leaves {
            let key = label.get(1..).ok_or(Unproved::Content)?.to_vec();
            let mut reader = Reader::new(content);
            let versions =
                Versions::decode(&mut reader, summary.version).map_err(|_| Unproved::Content)?;
            reader.finish().map_err(|_| Unproved::Content)?;
            let stored = versions
                .at(at)
                .map(|bytes| Stored::read(bytes).ok_or(Unproved::Content))
                .transpose()?;
            if let Some(value) = stored.and_then(|stored| stored.at(now)) {
                entries.push((key, value.to_vec()));
            }
        }
        Ok(Keys::Read(entries))
    }

    /// What a read of `neighbors` found, as the state whose attested
    /// root is `root` shows: the read, run again on the pages the proof
    /// shows of the vertex's partition.
    ///
    /// # Errors
    ///
    /// [`Unproved`] when the proof is not of that state, or does not show
    /// the root of the partition's tree or its absence, or every page the
    /// read reads.
    pub fn neighbors(&self, root: Digest, neighbors: &Neighbors) -> Result<Neighboring, Unproved> {
        let _summary = self.state(root)?;
        let Shows::Graph(paged) = &self.shows else {
            return Err(Unproved::Content);
        };
        paged
            .neighbors(self.roots.graph, neighbors)
            .map_err(|unpaged| match unpaged {
                Unpaged::Witness(invalid) => Unproved::Witness(invalid),
                Unpaged::Pages | _ => Unproved::Content,
            })
    }

    /// What became of ingress `id`, which expires at `expiry`, as the
    /// state whose attested root is `root` shows.
    ///
    /// # Errors
    ///
    /// [`Unproved`] when the proof is not of that state, or does not show
    /// the ingress's receipt or its absence.
    pub fn status(&self, root: Digest, id: IngressId, expiry: Time) -> Result<Lookup, Unproved> {
        let label = page_label(Page::of(id, expiry));
        let leaves = self.leaves(root, (Bound::Included(&label), Bound::Included(&label)))?;
        let found = match leaves.first() {
            Some((_, content)) => on_page(content, id).map_err(|_| Unproved::Content)?,
            None => None,
        };
        Ok(found.map_or_else(
            || Lookup::absent(expiry, self.summary.clock),
            Lookup::Settled,
        ))
    }

    /// Where the transaction across shards `id` stood, as the state whose
    /// attested root is `root` shows: `None` when the shard knew nothing
    /// of it, never prepared it or forgot its decision.
    ///
    /// # Errors
    ///
    /// [`Unproved`] when the proof is not of that state, or does not show
    /// the transaction's leaf or its absence.
    pub fn txn(&self, root: Digest, id: TxnId) -> Result<Option<Standing>, Unproved> {
        let label = txn_label(id);
        let leaves = self.leaves(root, (Bound::Included(&label), Bound::Included(&label)))?;
        let Some((_, content)) = leaves.first() else {
            return Ok(None);
        };
        let mut reader = Reader::new(content);
        let standing = Standing::decode(&mut reader).map_err(|_| Unproved::Content)?;
        reader.finish().map_err(|_| Unproved::Content)?;
        Ok(Some(standing))
    }

    /// Writes the proof: the summary, the roots of the trees, then `0`
    /// for leaves of the tree of keys and the rest: the witness, the count
    /// of contents, `u32`, and each length prefixed, then `0`, or `1` for
    /// a proof of keys with the version the moments start from, `u64`,
    /// and their witness and contents as before; or `1` for pages of the
    /// graph, as their own encoding writes them.
    ///
    /// # Errors
    ///
    /// When `out` fails or a part is too long for its prefix.
    pub fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        self.summary.encode(out)?;
        self.roots.encode(out)?;
        match &self.shows {
            Shows::Leaves { shown, clock } => {
                out.write_all(&[0])?;
                shown.encode(out)?;
                match clock {
                    None => out.write_all(&[0]),
                    Some((from, moments)) => {
                        out.write_all(&[1])?;
                        out.write_all(&from.get().to_le_bytes())?;
                        moments.encode(out)
                    }
                }
            }
            Shows::Graph(paged) => {
                out.write_all(&[1])?;
                paged.encode(out)
            }
        }
    }

    /// Reads a proof [`Proof::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early or a part does not decode.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let summary = Summary::decode(reader)?;
        let roots = Roots::decode(reader)?;
        let shows = match reader.read::<u8>()? {
            0 => {
                let shown = Shown::decode(reader)?;
                let clock = match reader.read::<u8>()? {
                    0 => None,
                    1 => Some((Version::new(reader.read()?), Shown::decode(reader)?)),
                    other => return Err(DecodeError::Tag(other)),
                };
                Shows::Leaves { shown, clock }
            }
            1 => Shows::Graph(Paged::decode(reader)?),
            other => return Err(DecodeError::Tag(other)),
        };
        Ok(Self {
            summary,
            roots,
            shows,
        })
    }
}

#[cfg(test)]
impl Proof {
    /// The pages it shows of the graph.
    fn paged(&self) -> &Paged {
        match &self.shows {
            Shows::Graph(paged) => paged,
            Shows::Leaves { .. } => panic!("no pages"),
        }
    }

    /// What it shows of the tree of keys and the rest, to change.
    fn leaves_mut(&mut self) -> (&mut Shown, &mut Option<Clock>) {
        match &mut self.shows {
            Shows::Leaves { shown, clock } => (shown, clock),
            Shows::Graph(_) => panic!("no leaves"),
        }
    }

    /// It, showing `paged` instead.
    fn showing(&self, paged: Paged) -> Self {
        Self {
            shows: Shows::Graph(paged),
            ..self.clone()
        }
    }
}

/// What a member proves to a reader.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Claim {
    /// The shard and its newest version: where a transaction starts.
    State,
    /// What the shard holds in a span at its newest version.
    Keys(Span),
    /// What the shard held in a span at a version.
    KeysAt(Span, Version),
    /// What became of an ingress, which expires at the time given.
    Receipt(IngressId, Time),
    /// Where a transaction across shards stands.
    Txn(TxnId),
    /// What a read of a vertex's neighbors finds, at the newest version.
    Neighbors(Neighbors),
}

/// A proof, and the certificate of the attested root it checks against:
/// all a reader needs, besides whom to trust, to believe one member.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Certified {
    proof: Proof,
    certificate: Certificate,
}

impl Certified {
    /// `proof`, with `certificate` of the state it checks against.
    #[must_use]
    pub const fn new(proof: Proof, certificate: Certificate) -> Self {
        Self { proof, certificate }
    }

    /// The proof, once its certificate checks against `vouchers`.
    ///
    /// # Errors
    ///
    /// As [`Certificate::verify`].
    pub fn open(&self, vouchers: &Vouchers) -> Result<Vouched<'_>, Rejection> {
        self.certificate
            .verify(vouchers.committee(), vouchers.domain())?;
        Ok(Vouched {
            proof: &self.proof,
            root: self.certificate.applied().root(),
            time: self.certificate.time(),
        })
    }

    /// The shard it says it is from, before anything checked it: whose
    /// committee to check it against.
    #[must_use]
    pub const fn claimed(&self) -> ShardId {
        self.proof.summary.shard.id()
    }

    /// Where it says the transaction across shards `id` stands, before
    /// anything checked its certificate: `None` too when it shows nothing
    /// of it.
    #[must_use]
    pub fn claimed_txn(&self, id: TxnId) -> Option<Standing> {
        let root = self.certificate.applied().root();
        self.proof.txn(root, id).ok()?
    }

    /// Writes the proof, then the certificate.
    ///
    /// # Errors
    ///
    /// When `out` fails or a part is too long for its prefix.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.proof.encode(out)?;
        self.certificate.encode(out)
    }

    /// Reads what [`Certified::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early or a part does not decode.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let proof = Proof::decode(reader)?;
        let certificate = Certificate::decode(reader)?;
        Ok(Self { proof, certificate })
    }
}

/// A proof whose certificate checked: what it shows, the committee says.
#[derive(Debug, Clone, Copy)]
pub struct Vouched<'certified> {
    proof: &'certified Proof,
    root: Digest,
    time: Time,
}

impl Vouched<'_> {
    /// When the state it shows was the shard's, by the clock of the
    /// stalest member that attested it.
    #[must_use]
    pub const fn time(&self) -> Time {
        self.time
    }

    /// The shard and its newest version, as [`Proof::state`].
    ///
    /// # Errors
    ///
    /// As [`Proof::state`].
    pub fn state(&self) -> Result<&Summary, Unproved> {
        self.proof.state(self.root)
    }

    /// What the shard held in `span` at `at`, as [`Proof::keys`].
    ///
    /// # Errors
    ///
    /// As [`Proof::keys`].
    pub fn keys(&self, at: Version, span: &Span) -> Result<Keys, Unproved> {
        self.proof.keys(self.root, at, span)
    }

    /// What became of ingress `id`, as [`Proof::status`].
    ///
    /// # Errors
    ///
    /// As [`Proof::status`].
    pub fn status(&self, id: IngressId, expiry: Time) -> Result<Lookup, Unproved> {
        self.proof.status(self.root, id, expiry)
    }

    /// What a read of `neighbors` found, as [`Proof::neighbors`].
    ///
    /// # Errors
    ///
    /// As [`Proof::neighbors`].
    pub fn neighbors(&self, neighbors: &Neighbors) -> Result<Neighboring, Unproved> {
        self.proof.neighbors(self.root, neighbors)
    }

    /// Where the transaction across shards `id` stands, as
    /// [`Proof::txn`].
    ///
    /// # Errors
    ///
    /// As [`Proof::txn`].
    pub fn txn(&self, id: TxnId) -> Result<Option<Standing>, Unproved> {
        self.proof.txn(self.root, id)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_storage::Sure as _;
    use std::num::NonZeroU64;

    use oleaph_codec::Reader;
    use oleaph_shard::{Epoch, ShardId, ShardState, Split};
    use oleaph_storage::{
        Collect, Command, Deadline, Decide, Decided, Decision, Draft, End, KvState, Lifetime,
        NamespaceId, Prepare, Primary, Retention, Span, Stage, Stamp, Standing, TxnId, Unreadable,
        Version, WriteBatch,
    };

    use std::ops::Bound;

    use super::{
        Claim, Keys, Proof, RECENT, StateTree, Unproved, moment_label, on_page, page_content,
    };
    use crate::checkpoint::Height;
    use crate::fixture::Tick;
    use crate::fixture::{ingress, order, shard, vouchers};
    use crate::order::IngressId;
    use crate::replica::imports::Imports;
    use crate::replica::{Ledger, Lookup, Receipt, Receipts};
    use crate::view::Time;

    /// `batch` as a block's command, from the tests' client, with nonce
    /// `nonce`.
    fn command(batch: WriteBatch, nonce: u8) -> Vec<u8> {
        let encoded = Command::Kv(batch).encode().unwrap();
        order(&ingress(100, nonce, encoded.payload().to_vec()))
    }

    fn block(view: u64, commands: Vec<Vec<u8>>) -> Tick {
        Tick::at(Time::new(view), commands)
    }

    /// The key `key` alone.
    fn one(key: &[u8]) -> Span {
        Span::new(key, End::Before([key, &[0]].concat())).unwrap()
    }

    fn round_trip(proof: &Proof) -> Proof {
        let mut out = Vec::new();
        proof.encode(&mut out).unwrap();
        let mut reader = Reader::new(&out);
        let read = Proof::decode(&mut reader).unwrap();
        reader.finish().unwrap();
        read
    }

    /// A ledger that applied puts of `a`, `b`, `c` at versions 1 to 3,
    /// then removed `b` at version 4.
    fn ledger() -> Ledger {
        let mut ledger = Ledger::new(ShardState::default());
        let puts = ["a", "b", "c"]
            .into_iter()
            .zip(1..)
            .map(|(key, nonce)| command(WriteBatch::new().put(key, key), nonce))
            .collect();
        let _put = ledger.apply(&block(1, puts), &vouchers());
        let _removed = ledger.apply(
            &block(2, vec![command(WriteBatch::new().delete("b"), 9)]),
            &vouchers(),
        );
        ledger
    }

    fn entries(pairs: &[&str]) -> Keys {
        Keys::Read(
            pairs
                .iter()
                .map(|key| (key.as_bytes().to_vec(), key.as_bytes().to_vec()))
                .collect(),
        )
    }

    #[test]
    fn trees_of_other_states_differ() {
        let ledger = ledger();
        let receipts = Receipts::new();
        let tree = StateTree::of(ledger.state(), &receipts, &Imports::default());
        assert_eq!(
            tree,
            StateTree::of(ledger.state(), &receipts, &Imports::default()),
            "the same state"
        );
        assert_ne!(
            tree,
            StateTree::of(&ShardState::default(), &receipts, &Imports::default()),
            "an empty state"
        );
    }

    /// A block at `seconds` seconds after the epoch, of `batches`, each
    /// a command that expires a second later.
    fn at_second(view: u64, seconds: u64, batches: Vec<WriteBatch>) -> Tick {
        let nanos = |whole: u64| whole.saturating_mul(1_000_000_000);
        let commands = batches
            .into_iter()
            .zip(0_u8..)
            .map(|(batch, nonce)| {
                let encoded = Command::Kv(batch).encode().unwrap();
                let nonce = nonce.saturating_add(u8::try_from(view).unwrap().saturating_mul(16));
                let expiry = nanos(seconds.saturating_add(1));
                order(&ingress(expiry, nonce, encoded.payload().to_vec()))
            })
            .collect();
        Tick::at(Time::new(nanos(seconds)), commands)
    }

    #[test]
    fn a_proof_shows_the_moment_its_version_reads_at() {
        let mut ledger = Ledger::new(ShardState::default());
        let lifetime = Lifetime::Until(Deadline::new(2_500));
        let expiring = WriteBatch::new().put("a", "a").put_for("e", "e", lifetime);
        // Versions 1 and 2 at one second, so the state keeps the moment
        // of 1 alone; version 3 at two seconds; and a block at three that
        // makes no version.
        let first = vec![expiring, WriteBatch::new().put("c", "c")];
        let _first = ledger.apply(&at_second(1, 1, first), &vouchers());
        let later = vec![WriteBatch::new().put("b", "b")];
        let _later = ledger.apply(&at_second(2, 2, later), &vouchers());
        let _empty = ledger.apply(&at_second(3, 3, Vec::new()), &vouchers());
        let root = ledger.attested();
        let (second, newest) = (Version::new(2), Version::new(3));
        assert_eq!(
            ledger
                .prove_keys(&Span::FULL)
                .keys(root, newest, &Span::FULL),
            Ok(entries(&["a", "b", "c"])),
            "the newest version reads at the clock, past the deadline"
        );
        let older = ledger.prove_keys_at(&Span::FULL, second);
        assert_eq!(
            older.keys(root, second, &Span::FULL),
            Ok(entries(&["a", "c", "e"])),
            "an older one at the moment of the version before it"
        );
        assert_eq!(
            round_trip(&older).keys(root, second, &Span::FULL),
            Ok(entries(&["a", "c", "e"])),
            "the moment travels with the proof"
        );
        // A proof whose range starts at version 2, which has no moment of
        // its own, shows none, as if no version before it had one.
        let kv = ledger.kv();
        let tree = StateTree::of(ledger.state(), &Receipts::new(), &Imports::default());
        let mut forged = tree.prove_keys(older.summary().clone(), kv, &Span::FULL, second);
        let label = moment_label(second);
        let range = (
            Bound::Included(label.as_slice()),
            Bound::Included(label.as_slice()),
        );
        *forged.leaves_mut().1 = Some((second, tree.show(range, |_| None)));
        let rebuilt = tree.attested(older.summary());
        assert_eq!(
            forged.keys(rebuilt, second, &Span::FULL),
            Err(Unproved::Content),
            "a range that skips the version's moment"
        );
    }

    #[test]
    fn a_tree_keeps_the_last_heights_it_sealed() {
        let ledger = ledger();
        let summary = ledger.prove_keys(&Span::FULL).summary().clone();
        let kv = ledger.kv();
        let mut tree = StateTree::of(ledger.state(), &Receipts::new(), &Imports::default());
        let newest = u64::try_from(RECENT).unwrap() + 1;
        for height in 1..=newest {
            tree.seal(Height::new(height), summary.clone());
        }
        let proved = |height| tree.prove_keys_back(Height::new(height), kv, &Span::FULL, None);
        assert!(proved(newest).is_some(), "the newest height");
        assert!(proved(2).is_some(), "the oldest of the last {RECENT}");
        assert!(proved(1).is_none(), "one older than those");
        let then = summary.version();
        let at =
            |version| tree.prove_keys_back(Height::new(newest), kv, &Span::FULL, Some(version));
        assert!(
            at(Version::new(1)).is_some(),
            "a version before the height's"
        );
        assert!(at(then).is_some(), "the height's own version");
        assert!(
            at(Version::new(then.get() + 1)).is_none(),
            "a version past the height's"
        );
    }

    #[test]
    fn a_proof_shows_what_the_ledger_holds_at_each_version() {
        let ledger = ledger();
        let root = ledger.attested();
        let all = ledger.prove_keys(&Span::FULL);
        let all = round_trip(&all);
        assert_eq!(
            all.summary().version(),
            Version::new(4),
            "the newest version"
        );
        assert_eq!(all.summary().shard(), &shard(), "the shard");
        assert_eq!(
            all.keys(root, Version::new(4), &Span::FULL),
            Ok(entries(&["a", "c"])),
            "now"
        );
        assert_eq!(
            all.keys(root, Version::new(2), &Span::FULL),
            Ok(entries(&["a", "b"])),
            "before c"
        );
        let b = ledger.prove_keys(&one(b"b"));
        assert_eq!(
            b.keys(root, Version::new(3), &one(b"b")),
            Ok(entries(&["b"])),
            "b then"
        );
        assert_eq!(
            b.keys(root, Version::new(4), &one(b"b")),
            Ok(entries(&[])),
            "b gone"
        );
        assert_eq!(
            b.keys(root, Version::new(5), &one(b"b")),
            Ok(Keys::Unreadable(Unreadable::Ahead {
                at: Version::new(5),
                newest: Version::new(4)
            })),
            "not yet"
        );
        let none = ledger.prove_keys(&one(b"bb"));
        assert_eq!(
            none.keys(root, Version::new(4), &one(b"bb")),
            Ok(entries(&[])),
            "never held"
        );
        assert!(
            b.keys(root, Version::new(4), &one(b"a")).is_err(),
            "a proof of b, which shows a only as its neighbour, proves nothing of a"
        );
        assert!(
            b.keys(root, Version::new(4), &one(b"x")).is_err(),
            "nor of x"
        );
    }

    #[test]
    fn a_proof_of_another_state_or_of_forged_contents_fails() {
        let ledger = ledger();
        let proof = ledger.prove_keys(&Span::FULL);
        let other = Ledger::new(ShardState::default()).attested();
        assert_eq!(
            proof.keys(other, Version::new(4), &Span::FULL),
            Err(Unproved::Witness(oleaph_crypto::merkle::Invalid::Root)),
            "another root"
        );
        let mut forged = proof.clone();
        forged.leaves_mut().0.contents[0] = b"forged".to_vec();
        assert_eq!(
            forged.keys(ledger.attested(), Version::new(4), &Span::FULL),
            Err(Unproved::Content),
            "forged content"
        );
        let mut short = proof.clone();
        let _dropped = short.leaves_mut().0.contents.pop();
        assert_eq!(
            short.keys(ledger.attested(), Version::new(4), &Span::FULL),
            Err(Unproved::Content),
            "a content missing"
        );
        let mut later = proof;
        later.summary.version = Version::new(5);
        assert_eq!(
            later.keys(ledger.attested(), Version::new(4), &Span::FULL),
            Err(Unproved::Witness(oleaph_crypto::merkle::Invalid::Root)),
            "a forged summary"
        );
        assert_eq!(
            Unproved::Content.to_string(),
            "a leaf's content does not match the witness",
            "display"
        );
    }

    #[test]
    fn a_page_s_leaf_lists_each_receipt_on_it() {
        let id = |last: u8| {
            let mut bytes = [4; 32];
            bytes[31] = last;
            IngressId::new(bytes)
        };
        let mut receipts = Receipts::new();
        let page = receipts.keep(id(1), Time::new(5), Receipt::Unapplied);
        let _same = receipts.keep(id(2), Time::new(6), Receipt::Forbidden);
        let content = page_content(&receipts, page).unwrap();
        assert_eq!(
            on_page(&content, id(1)),
            Ok(Some(Receipt::Unapplied)),
            "one"
        );
        assert_eq!(
            on_page(&content, id(2)),
            Ok(Some(Receipt::Forbidden)),
            "the other"
        );
        assert_eq!(on_page(&content, id(3)), Ok(None), "not on it");
        assert!(
            on_page(&content[..content.len() - 1], id(1)).is_err(),
            "cut short"
        );
        assert!(
            on_page(&[content.as_slice(), &[0]].concat(), id(1)).is_err(),
            "too long"
        );
        assert_eq!(page_content(&Receipts::new(), page), None, "an empty page");
    }

    #[test]
    fn pages_of_two_slots_are_two_leaves() {
        let kv = ShardState::default();
        let id = |first: u8| IngressId::new([first; 32]);
        let later = Time::new(u64::try_from(crate::SLOT.as_nanos()).unwrap());
        let mut both = Receipts::new();
        let _first = both.keep(id(4), Time::new(5), Receipt::Unapplied);
        let _second = both.keep(id(4), later, Receipt::Forbidden);
        let mut one = Receipts::new();
        let _only = one.keep(id(4), later, Receipt::Forbidden);
        let root = |receipts: &Receipts| {
            StateTree::of(&kv, receipts, &Imports::default())
                .tree
                .root()
        };
        assert_ne!(root(&both), root(&one), "the earlier slot's page counts");
    }

    /// `change` as a block's command, from the tests' client.
    fn graphed(change: oleaph_graph::Change, nonce: u8) -> Vec<u8> {
        let encoded = Command::Graph(change).encode().unwrap();
        order(&ingress(100, nonce, encoded.payload().to_vec()))
    }

    /// A ledger whose partition 1 holds a vertex with edges of label 2
    /// to `edges` others, one in three of them in partition 4, and that
    /// vertex.
    fn graph_ledger(edges: u8) -> (Ledger, oleaph_graph::GlobalVertexId) {
        let mut ledger = Ledger::new(ShardState::default());
        let mut added = Vec::new();
        for nonce in 0..=edges {
            let vgp = if nonce % 3 == 2 { 4 } else { 1 };
            let change = oleaph_graph::Change::AddNode {
                vgp: oleaph_graph::Vgp::new(vgp),
                labels: Vec::new(),
            };
            let settled = ledger.apply(&block(1, vec![graphed(change, nonce)]), &vouchers());
            let [
                crate::replica::Settled::Applied(oleaph_shard::Applied::Data(
                    oleaph_storage::Outcome::Graphed {
                        answer: oleaph_graph::Answer::Applied(oleaph_graph::Applied::Added(vertex)),
                        ..
                    },
                )),
            ] = settled.as_slice()
            else {
                panic!("not added: {settled:?}");
            };
            added.push(*vertex);
        }
        let (&hub, rest) = added.split_first().unwrap();
        for (&to, nonce) in rest.iter().zip(100..) {
            let edge = oleaph_graph::Change::AddEdge(oleaph_graph::Ends::new(
                hub,
                lara_graph::EdgeLabel::new(2),
                to,
            ));
            let _linked = ledger.apply(&block(2, vec![graphed(edge, nonce)]), &vouchers());
        }
        (ledger, hub)
    }

    fn out_of(vertex: oleaph_graph::GlobalVertexId) -> oleaph_graph::Neighbors {
        oleaph_graph::Neighbors::new(
            vertex,
            lara_graph::EdgeLabel::new(2),
            lara_graph::Direction::Outgoing,
        )
    }

    #[test]
    fn a_proof_of_a_neighbor_read_shows_its_pages_and_no_more() {
        let (ledger, hub) = graph_ledger(30);
        let root = ledger.attested();
        let read = out_of(hub);
        let proof = round_trip(&ledger.prove(&Claim::Neighbors(read)));
        let found = proof.neighbors(root, &read).unwrap();
        assert_eq!(
            found.as_ref().map(Vec::len),
            Ok(30),
            "every edge: {found:?}"
        );
        assert_eq!(
            found.as_ref().map(|found| found
                .iter()
                .filter(|vertex| vertex.vgp() == oleaph_graph::Vgp::new(4))
                .count()),
            Ok(10),
            "through the ghosts of partition 4"
        );
        let paged = proof.paged();
        assert!(paged.shown() > 0, "the pages read");
        // A page taken away, or changed, no longer reads.
        for at in 0..paged.shown() {
            let fewer = proof.showing(paged.without(at));
            assert!(fewer.neighbors(root, &read).is_err(), "without {at}");
            let changed = proof.showing(paged.changed(at));
            assert!(changed.neighbors(root, &read).is_err(), "changed {at}");
        }
        // Another state's root.
        let mut other = Ledger::new(ShardState::default());
        let _put = other.apply(
            &block(1, vec![command(WriteBatch::new().put("a", "1"), 1)]),
            &vouchers(),
        );
        assert!(
            proof.neighbors(other.attested(), &read).is_err(),
            "another root"
        );
    }

    #[test]
    fn a_partition_a_shard_does_not_hold_is_proved_absent() {
        let (ledger, hub) = graph_ledger(3);
        let root = ledger.attested();
        let elsewhere = oleaph_graph::GlobalVertexId::new(
            oleaph_graph::Vgp::new(9),
            lara_graph::NodeId::new(0),
        );
        let absent = round_trip(&ledger.prove(&Claim::Neighbors(out_of(elsewhere))));
        assert_eq!(
            absent.neighbors(root, &out_of(elsewhere)),
            Ok(Err(oleaph_graph::Refusal::Unheld(oleaph_graph::Vgp::new(
                9
            )))),
            "not held"
        );
        assert_eq!(absent.paged().shown(), 0, "no page to show");
        // Nor does that proof say a held partition is absent.
        assert!(
            absent.neighbors(root, &out_of(hub)).is_err(),
            "the hub's partition is held"
        );
        // A proof of absence that shows pages too proves nothing.
        let held = ledger.prove(&Claim::Neighbors(out_of(hub)));
        let padded = absent.showing(absent.paged().with_pages_of(held.paged()));
        assert!(padded.paged().shown() > 0, "pages to pad it with");
        assert_eq!(
            padded.neighbors(root, &out_of(elsewhere)),
            Err(Unproved::Content),
            "pages of a partition it says is absent"
        );
    }

    #[test]
    fn a_proof_tells_a_receipt_from_its_absence() {
        let ledger = ledger();
        let root = ledger.attested();
        let applied = ingress(
            100,
            9,
            Command::Kv(WriteBatch::new().delete("b"))
                .encode()
                .unwrap()
                .payload()
                .to_vec(),
        );
        let proof = round_trip(&ledger.prove_receipt(applied.id(), applied.expiry()));
        let Ok(Lookup::Settled(Receipt::Data(_))) =
            proof.status(root, applied.id(), applied.expiry())
        else {
            panic!("settled");
        };
        let unknown = ingress(100, 77, Vec::new());
        let absent = ledger.prove_receipt(unknown.id(), unknown.expiry());
        assert_eq!(
            absent.status(root, unknown.id(), Time::new(100)),
            Ok(Lookup::Pending),
            "may yet"
        );
        assert_eq!(
            absent.status(root, unknown.id(), Time::new(1)),
            Ok(Lookup::Expired),
            "too late"
        );
        assert!(
            absent.status(root, applied.id(), applied.expiry()).is_err(),
            "a proof of one ingress says nothing of another"
        );
        assert_eq!(absent.summary().clock(), Time::new(2), "the ledger's clock");
    }

    /// `command` as a block's command, from the tests' client, with nonce
    /// `nonce`.
    fn ordered(command: Command, nonce: u8) -> Vec<u8> {
        order(&ingress(
            100,
            nonce,
            command.encode().unwrap().payload().to_vec(),
        ))
    }

    /// Transaction `id`, alone on the shard, which writes `d` past version
    /// 4, prepared.
    fn alone(id: TxnId) -> Prepare {
        let mut draft = Draft::new(Version::new(4));
        draft.put("d", "d");
        let primary = Primary::new(NamespaceId::DEFAULT, "a");
        let part = draft.into_part(NamespaceId::DEFAULT);
        Prepare::alone(id, primary, Deadline::new(1_000), part).unwrap()
    }

    #[test]
    fn a_transaction_is_proved_at_an_earlier_height_until_it_comes_further() {
        let mut ledger = ledger();
        let (id, unknown) = (TxnId::new(7), TxnId::new(8));
        let prepare = Command::Prepare(alone(id));
        let _prepared = ledger.apply(&block(3, vec![ordered(prepare, 20)]), &vouchers());
        let (locked, root) = (ledger.height(), ledger.attested());
        let _applied = ledger.apply(&block(4, Vec::new()), &vouchers());
        assert_ne!(ledger.height(), locked, "it moved on");
        let [known, absent] =
            [id, unknown].map(|txn| ledger.prove_back(locked, &Claim::Txn(txn)).unwrap());
        assert_eq!(
            known.txn(root, id),
            Ok(ledger.state().kv().standing(id)),
            "prepared, then as now"
        );
        assert_eq!(absent.txn(root, unknown), Ok(None), "unknown then");
        let primary = Primary::new(NamespaceId::DEFAULT, "a");
        let decide = Decide::new(id, primary, Deadline::new(1_000), Decision::Abort);
        let decide = ordered(Command::Decide(decide), 21);
        let _aborted = ledger.apply(&block(5, vec![decide]), &vouchers());
        let came_further = ledger.prove_back(locked, &Claim::Txn(id));
        assert_eq!(came_further, None, "decided since");
    }

    #[test]
    fn a_proof_shows_how_far_a_transaction_came() {
        let mut ledger = ledger();
        let id = TxnId::new(7);
        let primary = Primary::new(NamespaceId::DEFAULT, "a");
        let deadline = Deadline::new(1_000);
        let prepare = alone(id);
        let outline = prepare.outline().digest();
        let digest = prepare.part().digest().unwrap();
        let _prepared = ledger.apply(
            &block(3, vec![ordered(Command::Prepare(prepare), 20)]),
            &vouchers(),
        );
        let proof = round_trip(&ledger.prove_txn(id));
        let prepared = Standing::new(
            primary.clone(),
            deadline,
            Stage::Prepared {
                outline,
                part: digest,
                at: Deadline::new(0),
            },
        );
        assert_eq!(
            ledger.afresh(),
            ledger.attested(),
            "the tree follows the prepare"
        );
        assert_eq!(
            proof.txn(ledger.attested(), id),
            Ok(Some(prepared)),
            "prepared"
        );
        assert!(
            proof
                .keys(ledger.attested(), Version::new(4), &Span::FULL)
                .is_err(),
            "a proof of a transaction shows no keys"
        );
        assert!(
            proof.txn(ledger.attested(), TxnId::new(8)).is_err(),
            "nor another transaction"
        );
        assert_eq!(
            ledger
                .prove_keys(&Span::FULL)
                .keys(ledger.attested(), Version::new(4), &Span::FULL),
            Ok(entries(&["a", "c"])),
            "the transaction is not a key"
        );
        let decide = Decide::new(
            id,
            primary.clone(),
            deadline,
            Decision::Commit(Deadline::new(0)),
        );
        let _decided = ledger.apply(
            &block(4, vec![ordered(Command::Decide(decide), 21)]),
            &vouchers(),
        );
        let committed = Standing::new(
            primary,
            deadline,
            Stage::Decided {
                outline: Some(outline),
                decided: Decided::Committed(Stamp::new(Version::new(5), Deadline::new(1))),
            },
        );
        let root = ledger.attested();
        assert_eq!(
            ledger.prove_txn(id).txn(root, id),
            Ok(Some(committed)),
            "committed"
        );
        assert_eq!(ledger.afresh(), root, "the tree follows the decision");
        let fence = Command::Collect(Collect::Fence(Deadline::new(2_000)));
        let forget = Command::Collect(Collect::Forget(Deadline::new(2_000)));
        // Long past the deadline: a shard forgets no decision sooner.
        let late = 400_000_000_000_000;
        let steps = [(fence, 22), (forget, 23)].map(|(step, nonce)| {
            order(&ingress(
                late,
                nonce,
                step.encode().unwrap().payload().to_vec(),
            ))
        });
        let _collected = ledger.apply(&block(late, steps.to_vec()), &vouchers());
        let collected = ledger.attested();
        assert_eq!(
            ledger.prove_txn(id).txn(collected, id),
            Ok(None),
            "forgotten"
        );
        assert_eq!(ledger.afresh(), collected, "the tree follows forgetting");
        assert_eq!(
            ledger
                .prove_txn(TxnId::new(9))
                .txn(collected, TxnId::new(9)),
            Ok(None),
            "never known"
        );
    }

    #[test]
    fn a_proof_names_the_shard_a_span_strays_from() {
        let mut state = ShardState::new(shard(), KvState::new(Retention::new(NonZeroU64::MIN)));
        let (halves, _right) = state
            .split(
                &Split::new("m", ShardId::new(2), Epoch::ZERO),
                oleaph_storage::Memory::default(),
            )
            .sure()
            .unwrap();
        let ledger = Ledger::new(state);
        let proof = ledger.prove_keys(&one(b"x"));
        assert_eq!(
            proof.keys(ledger.attested(), Version::ZERO, &one(b"x")),
            Ok(Keys::Misrouted(halves.left().clone())),
            "outside the left half"
        );
    }
}
