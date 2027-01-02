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
//! - each key, under `k` and the key, with its newest version, what that
//!   wrote and the root of a tree of the versions before it ([`KeyLeaf`]),
//!   so that a read of the newest is proved by the leaf, and one at any
//!   other version still readable by it and that version ([`Past`]);
//! - each version the state keeps the moment of, under `c` and the
//!   version, `u64` big-endian, with the moment, `u64`: a read at a
//!   version judges deadlines at the moment of the last of them at or
//!   before it, so a proof of keys shows that one, and that no other
//!   comes between;
//! - each page of receipts the ledger keeps, under `r`, the slot, `u64`
//!   big-endian, and the twelve bits the page's ingress ids start with, in
//!   two bytes: the count of receipts, `u32`, the ingress ids in the order
//!   their receipts came, each less its first byte, and then the receipts
//!   as they encode, in the same order;
//! - each transaction across shards the state knows of, under `t` and
//!   the transaction's id, `u128` big-endian, with its [`Standing`] as it
//!   encodes: so that another shard can tell how far it came here;
//! - each open import, under `i` and its id, `u128` big-endian, with its
//!   sender, its opening and the places of the parcels it staged, whose
//!   digests the opening lists;
//! - each message an app of the shard sent and awaits the reply to, under
//!   `s`, the version it was sent at, `u64` big-endian, and its place
//!   there, `u32` big-endian, with the call it makes as it encodes: so
//!   that the shard of the keys it is for can tell that it was sent;
//! - each mail an app of the shard sent and awaits an answer to, under `d`,
//!   the name of the daemon it is for, a zero, the version it was sent at,
//!   `u64` big-endian, and its place there, `u32` big-endian, with all that
//!   the daemon needs of it, a [`Dispatch`]: so that the daemon can tell
//!   that these are all there are; and
//! - what each message from another shard came to here, under `g` and the
//!   message's id, as the [`Outcalled`] the shard that sent it hands its
//!   app.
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

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::iter;
use std::ops::Bound;

use oleaph_codec::{DecodeError, Order, Reader, put_bytes};
use oleaph_crypto::merkle::{Digest, Invalid, Witness};
use oleaph_graph::{Finding, GraphRead, Paged, Unpaged};
use oleaph_levels::{Level, Release};
use oleaph_shard::{FieldedShard, Shard, ShardId};
use oleaph_storage::{
    Call, Command, DaemonName, Deadline, Dispatch, End, Fielded, FieldedState, KeyLeaf, Lifetime,
    Limit, MessageId, OutcallId, Outcalled, PagedError, Past, Retention, Sent, Span, Standing,
    Stored, TxnId, Unreadable, Unshown, Version, Window,
};

pub use self::before::Eve;
pub(crate) use self::before::{Before, Lookback};
pub(crate) use self::cuts::Cuts;
pub(crate) use self::near::{Between, Near};
pub(crate) use self::offshoot::{Offshoot, Sapling};
use self::outgoing::{mail_labels, read_mail};
pub(crate) use self::tree::{StateTree, Touched};
use super::imports::{ImportId, moment};
use super::terms::Terms;
use crate::checkpoint::Milestone;
use crate::committee::{Vouchers, Weight};
use crate::order::Conveyance;
use crate::order::IngressId;
use crate::rejection::Rejection;
use crate::replica::{Lookup, Page, Receipt};
use crate::vertex::attest::Certificate;
use crate::view::Time;
use crate::wire::read_count;

mod before;
mod cuts;
mod known;
mod near;
mod offshoot;
mod olders;
mod outgoing;
mod tree;

// What labels start with: a key's with `k`, see [`Fielded::label`].

/// What the label of a version's moment starts with.
const MOMENT: u8 = b'c';
/// What a receipt's label starts with.
const RECEIPT: u8 = b'r';
/// What the label of a transaction across shards starts with.
const TXN: u8 = b't';
/// What the label of an open import starts with.
const IMPORT: u8 = b'i';
/// What the label of a message sent starts with.
const SENT: u8 = b's';
/// What the label of what a message came to starts with.
const TAKEN: u8 = b'g';
/// The context of an attested root.
const ATTESTED: &str = "oleaph-bft 2026-11 attested state";

/// The label of `key` in the tree.
fn key_label(key: &[u8]) -> Vec<u8> {
    Fielded::label(key)
}

/// The label of the moment of `version` in the tree.
fn moment_label(version: Version) -> Vec<u8> {
    [&[MOMENT][..], &version.get().to_be_bytes()].concat()
}

/// The moments a proof of version `at` shows: from the last one made at
/// or before `at` (or the first version, if none was) to `at`, with the
/// labels of both ends.
fn clock_span(kv: &FieldedState, at: Version) -> (Version, Vec<u8>, Vec<u8>) {
    let from = kv
        .moments()
        .take_while(|&(version, _)| version <= at)
        .last()
        .map_or(Version::ZERO, |(version, _)| version);
    (from, moment_label(from), moment_label(at))
}

/// What the leaf of the moment labelled `label` holds in `kv`.
fn marked(kv: &FieldedState, label: &[u8]) -> Option<Vec<u8>> {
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

/// The label of the message sent as `id` in the tree.
fn sent_label(id: OutcallId) -> Vec<u8> {
    let (at, index) = id.parts();
    [&[SENT][..], &at.get().to_be_bytes(), &index.to_be_bytes()].concat()
}

/// The label of what message `id` came to in the tree.
fn taken_label(id: MessageId) -> Vec<u8> {
    [&[TAKEN][..], id.bytes()].concat()
}

/// The content of the leaf of a message sent: the call it makes.
fn message_content(sent: &Sent) -> Option<Vec<u8>> {
    Call::delivered(sent).map(call_content)
}

/// `call`, which a message makes, as it encodes.
pub(crate) fn call_content(call: Call) -> Vec<u8> {
    // A message that did not encode could not have been sent.
    let encoded = Command::Call(call).encode().ok();
    encoded.map_or_else(Vec::new, |encoded| encoded.payload().to_vec())
}

/// The call [`call_content`] wrote, where commands are done by `level`.
///
/// # Errors
///
/// When `content` is no call.
pub(crate) fn read_sent(level: Level, content: &[u8]) -> Result<Call, DecodeError> {
    if let Command::Call(call) = Command::decode(level, content)? {
        Ok(call)
    } else {
        Err(DecodeError::Invalid)
    }
}

/// Reads all of a leaf's content with `decode`.
fn whole<T>(
    decode: impl FnOnce(&mut Reader<'_>) -> Result<T, DecodeError>,
) -> impl FnOnce(&[u8]) -> Result<T, DecodeError> {
    |content| {
        let mut reader = Reader::new(content);
        let held = decode(&mut reader)?;
        reader.finish().map(|()| held)
    }
}

/// The content of a transaction's leaf.
fn standing_content(standing: &Standing) -> Vec<u8> {
    let mut content = Vec::new();
    // A primary key that did not encode could not have been prepared or
    // decided.
    let _encoded = standing.encode(&mut content);
    content
}

/// The labels from one to another.
type Labels = (Bound<Vec<u8>>, Bound<Vec<u8>>);

/// `labels`, lent.
fn bounds((start, end): &Labels) -> (Bound<&[u8]>, Bound<&[u8]>) {
    let (start, end) = (start.as_ref(), end.as_ref());
    (start.map(Vec::as_slice), end.map(Vec::as_slice))
}

/// The labels of the keys in `span`.
fn span_labels(span: &Span) -> Labels {
    let end = match span.end() {
        End::Before(end) => Bound::Excluded(key_label(end)),
        // Past every key: the first label after the keys'.
        End::Unbounded | _ => Bound::Excluded(vec![RECEIPT]),
    };
    (Bound::Included(key_label(span.start())), end)
}

/// The labels of the keys of `window` up to `cut`, the one it is full with,
/// or of all of its span without one.
fn window_labels(window: &Window, cut: Option<&[u8]>) -> Labels {
    cut.map_or_else(
        || span_labels(window.span()),
        |key| span_labels(&window.up_to(key)),
    )
}

/// The content of a moment's leaf.
fn moment_content(moment: Deadline) -> Vec<u8> {
    moment.nanos().to_le_bytes().to_vec()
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
    before: Before,
}

impl Summary {
    /// The summary of `state` with the ledger's clock at `clock`, on
    /// `terms`, of whose states before it `before` tells.
    pub(crate) fn of(state: &FieldedShard, clock: Time, terms: &Terms, before: Before) -> Self {
        Self {
            shard: state.shard().clone(),
            version: state.kv().version(),
            retention: state.kv().retention(),
            clock,
            terms: terms.digest(),
            before,
        }
    }

    /// The state the shard kept at its last checkpoint before this
    /// ledger's height.
    #[must_use]
    pub const fn kept(&self) -> Milestone {
        self.before.kept()
    }

    /// The last link of the chain of the states the shard was in as each second
    /// of its clock began.
    pub(crate) const fn seconds(&self) -> Digest {
        self.before.seconds()
    }

    /// The shard as it is.
    #[must_use]
    pub const fn shard(&self) -> &Shard {
        &self.shard
    }

    /// Whether it is a state of `shard`.
    pub(crate) fn is_of(&self, shard: ShardId) -> bool {
        self.shard.id() == shard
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
    /// the clock, `u64` each, then the digest of the terms, the state
    /// last kept, and the last link of the chain of seconds.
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
        self.before.encode(out)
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
        let before = Before::decode(reader)?;
        Ok(Self {
            shard,
            version,
            retention: Retention::new(retention),
            clock,
            terms,
            before,
        })
    }

    /// What a read of `keys` finds when not all of them are the shard's.
    fn lacks(&self, keys: &BTreeSet<Vec<u8>>) -> Option<Keys> {
        let range = self.shard.keys();
        let all = keys.iter().all(|key| range.contains(key));
        (!all).then(|| Keys::Misrouted(self.shard.clone()))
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

    /// What the leaf labelled `label`, a key's, whose content is `content`,
    /// says the shard kept of the key at version `at`, if it held it then:
    /// the next of `pasts` shows what the leaf looks back for.
    fn kept_in<'p>(
        &self,
        (label, content): (&[u8], &'p [u8]),
        at: Version,
        pasts: &mut impl Iterator<Item = &'p Past>,
    ) -> Result<Option<Kept>, Unproved> {
        let key = label.get(1..).ok_or(Unproved::Content)?.to_vec();
        let leaf = KeyLeaf::read(content, self.version).map_err(|_| Unproved::Content)?;
        let past = leaf.looks_back(at).then(|| pasts.next()).flatten();
        let Some(bytes) = leaf.at(at, past)? else {
            return Ok(None);
        };
        let stored = Stored::read(bytes).ok_or(Unproved::Content)?;
        Ok(Some((key, stored.value().to_vec(), stored.lifetime())))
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

impl From<Unshown> for Unproved {
    fn from(unshown: Unshown) -> Self {
        match unshown {
            Unshown::Witness(invalid) => Self::Witness(invalid),
            Unshown::Content | _ => Self::Content,
        }
    }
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

/// What a proof of keys shows besides them.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Reading {
    clock: Clock,
    /// The last key of a [`Window`] that the keys shown end with, when the
    /// window is full there: the reader checks that it is.
    cut: Option<Vec<u8>>,
    /// For each key shown whose leaf [looks back](KeyLeaf::looks_back), what
    /// the version read holds, in the order of the keys.
    pasts: Vec<Past>,
}

/// Writes the version the moments of `clock` start from, `u64`, and their
/// witness and contents.
fn put_clock(out: &mut (impl Write + ?Sized), (from, moments): &Clock) -> io::Result<()> {
    out.write_all(&from.get().to_le_bytes())?;
    moments.encode(out)
}

/// Reads what [`put_clock`] wrote.
fn read_clock(reader: &mut Reader<'_>) -> Result<Clock, DecodeError> {
    Ok((Version::new(reader.read()?), Shown::decode(reader)?))
}

impl Reading {
    /// Writes the version the moments start from, `u64`, and their witness
    /// and contents, then the count of versions read before the newest of
    /// their key, `u32`, and each, then `0`, or `1` and the cut, length
    /// prefixed.
    fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        put_clock(out, &self.clock)?;
        let count = u32::try_from(self.pasts.len()).map_err(io::Error::other)?;
        out.write_all(&count.to_le_bytes())?;
        self.pasts.iter().try_for_each(|past| past.encode(out))?;
        match &self.cut {
            None => out.write_all(&[0]),
            Some(key) => {
                out.write_all(&[1])?;
                put_bytes(out, key)
            }
        }
    }

    /// Reads what [`Reading::encode`] wrote.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let clock = read_clock(reader)?;
        let pasts = 0..read_count(reader)?;
        let pasts = pasts.map(|_| Past::decode(reader));
        let pasts = pasts.collect::<Result<_, _>>()?;
        let cut = match reader.read::<u8>()? {
            0 => None,
            1 => Some(reader.bytes()?.to_vec()),
            other => return Err(DecodeError::Tag(other)),
        };
        Ok(Self { clock, cut, pasts })
    }
}

/// The key `window` is full with at version `at` of `kv`, as whoever reads
/// a proof against `summary` counts its entries, if it is.
fn cut(
    kv: &FieldedState,
    summary: &Summary,
    window: &Window,
    at: Version,
) -> Result<Option<Vec<u8>>, PagedError> {
    if window.limit() == Limit::NONE {
        return Ok(None);
    }
    let now = if at == summary.version {
        summary.moment()
    } else {
        Deadline::ZERO
    };
    let Ok(view) = kv.view_by(at, now) else {
        return Ok(None);
    };
    let entries = view.window(window).collect::<Result<Vec<_>, _>>()?;
    let full = window.full(&entries).is_some();
    let last = entries.into_iter().next_back().filter(|_| full);
    Ok(last.map(|(key, _)| key.into_owned()))
}

/// What a proof shows.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Shows {
    /// Leaves of the tree of keys, receipts and the rest.
    Leaves {
        shown: Shown,
        /// For a proof of keys, the moment of the version read and where the
        /// keys end.
        reading: Option<Reading>,
    },
    /// Leaves of that tree by label, each with a witness of its own.
    Each(BTreeMap<Vec<u8>, Shown>),
    /// The leaves of keys, by label, each with a witness of its own, and the
    /// moment of the version read, the newest.
    Newest(BTreeMap<Vec<u8>, Shown>, Clock),
    /// Pages of the graph a read reads.
    Graph(Paged),
    /// The leaves of the first mails to a daemon past one, and the last of
    /// them if there are more.
    Mails(Shown, Option<OutcallId>),
}

impl Shows {
    /// What it shows of the tree of keys and the rest: none for a read
    /// of the graph.
    const fn leaves(&self) -> Result<(&Shown, Option<&Reading>), Unproved> {
        match self {
            Self::Leaves { shown, reading } => Ok((shown, reading.as_ref())),
            Self::Each(_) | Self::Newest(..) | Self::Graph(_) | Self::Mails(..) => {
                Err(Unproved::Content)
            }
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

/// A key as a shard keeps it: with its value, and how long that lives.
pub(crate) type Kept = (Vec<u8>, Vec<u8>, Lifetime);

/// What a proof of a span shows.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Keys {
    /// The entries at the version read, in the order asked for.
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

    /// What it shows of a read of keys.
    fn reading(&self) -> Result<&Reading, Unproved> {
        self.shows.leaves()?.1.ok_or(Unproved::Content)
    }

    /// The moment of the version it shows a read of keys at.
    fn clock(&self) -> Result<&Clock, Unproved> {
        if let Shows::Newest(_, clock) = &self.shows {
            return Ok(clock);
        }
        Ok(&self.reading()?.clock)
    }

    /// The moment a read at `at` judges deadlines at, after checking it
    /// against `root`: that of the last version at or before `at` whose
    /// moment the state keeps, the one version the range shows, or the
    /// clock's start when there is none.
    /// At the newest version, the summary's clock if it is later: the
    /// newest version holds until the next command.
    fn moment(&self, root: Digest, at: Version) -> Result<Deadline, Unproved> {
        let summary = self.state(root)?;
        let (from, shown) = self.clock()?;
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
                let nanos = (*content).try_into().map_err(|_| Unproved::Content)?;
                Deadline::from_nanos(u64::from_le_bytes(nanos))
            }
            // Nothing between: the range must reach back to the start.
            [] if *from == Version::ZERO => Deadline::ZERO,
            [] | [_, _, ..] => return Err(Unproved::Content),
        };
        Ok(if at == summary.version {
            marked.max(moment(summary.clock))
        } else {
            marked
        })
    }

    /// What the shard held at version `at` of what `window` asks for, as
    /// the state whose attested root is `root` shows.
    ///
    /// # Errors
    ///
    /// [`Unproved`] when the proof is not of that state, or does not show
    /// every key of the window: up to the one it is full with, or all of
    /// its span.
    pub fn keys(&self, root: Digest, at: Version, window: &Window) -> Result<Keys, Unproved> {
        if let Some(refused) = self.state(root)?.refuses(window.span(), at) {
            return Ok(refused);
        }
        let now = self.moment(root, at)?;
        let kept = self.kept(root, (at, now), window)?.into_iter();
        let live = kept.filter(|(_, _, lifetime)| lifetime.lives_at(now));
        let entries = live.map(|(key, value, _)| (key, value));
        Ok(Keys::Read(entries.collect()))
    }

    /// The same, with how long each value lives, and with those among them
    /// whose time is over but which the shard still keeps: `None` when the
    /// version cannot be read, or the span is not all the shard's.
    ///
    /// # Errors
    ///
    /// As [`Proof::keys`].
    fn stored(
        &self,
        root: Digest,
        at: Version,
        window: &Window,
    ) -> Result<Option<Vec<Kept>>, Unproved> {
        if self.state(root)?.refuses(window.span(), at).is_some() {
            return Ok(None);
        }
        let now = self.moment(root, at)?;
        self.kept(root, (at, now), window).map(Some)
    }

    /// What the shard kept at version `at`, whose moment is `now`, of what
    /// `window` asks for, in its order. It counts only what lives by then,
    /// and what does not is left where it lies among that.
    fn kept(
        &self,
        root: Digest,
        (at, now): (Version, Deadline),
        window: &Window,
    ) -> Result<Vec<Kept>, Unproved> {
        let summary = self.state(root)?;
        let cut = self.reading()?.cut.as_deref();
        let leaves = self.leaves(root, bounds(&window_labels(window, cut)))?;
        let mut pasts = self.reading()?.pasts.iter();
        let mut kept: Vec<Kept> = Vec::new();
        for (label, content) in leaves {
            kept.extend(summary.kept_in((&label, content), at, &mut pasts)?);
        }
        if pasts.next().is_some() {
            return Err(Unproved::Content);
        }
        if pasts.next().is_some() {
            return Err(Unproved::Content);
        }
        if window.order() == Order::Descending {
            kept.reverse();
        }
        let places = kept.iter().enumerate();
        let (places, live): (Vec<_>, Vec<_>) = places
            .filter(|(_, (_, _, lifetime))| lifetime.lives_at(now))
            .map(|(place, (key, value, _))| (place, (key.as_slice(), value.as_slice())))
            .unzip();
        match (window.full(&live), cut) {
            (Some(all), _) => {
                let last = all.checked_sub(1).and_then(|last| places.get(last));
                kept.truncate(last.map_or(0, |last| last.saturating_add(1)));
            }
            // It was cut, and there may be more.
            (None, Some(_)) => return Err(Unproved::Content),
            (None, None) => {}
        }
        Ok(kept)
    }

    /// The value each of `keys` has at the newest version of the state whose
    /// attested root is `root`, with that key, in order: those that have
    /// none are left out.
    ///
    /// # Errors
    ///
    /// [`Unproved`] when the proof is not of that state, or does not show
    /// each of `keys` or its absence.
    pub fn newest(&self, root: Digest, keys: &BTreeSet<Vec<u8>>) -> Result<Keys, Unproved> {
        Ok(match self.alive(root, keys)? {
            Ok(live) => Keys::Read(
                live.into_iter()
                    .map(|(key, value, _)| (key, value))
                    .collect(),
            ),
            Err(astray) => astray,
        })
    }

    /// What `key` holds at the newest version, as the state whose attested
    /// root is `root` stores it ([`Stored`]), if anything; or, as
    /// [`Proof::newest`] says it, that the shard does not hold the key.
    ///
    /// # Errors
    ///
    /// As [`Proof::newest`].
    pub fn stored_newest(
        &self,
        root: Digest,
        key: &[u8],
    ) -> Result<Result<Option<Vec<u8>>, Keys>, Unproved> {
        let live = self.alive(root, &BTreeSet::from([key.to_vec()]))?;
        let stored = |(_, value, lifetime): Kept| Stored::new(&value, lifetime).encode();
        Ok(live.map(|mut live| live.pop().map(stored)))
    }

    /// What of `keys` is there at the newest version, in order, with how long
    /// each lives; or that the shard does not hold them all.
    fn alive(
        &self,
        root: Digest,
        keys: &BTreeSet<Vec<u8>>,
    ) -> Result<Result<Vec<Kept>, Keys>, Unproved> {
        let summary = self.state(root)?;
        if let Some(astray) = summary.lacks(keys) {
            return Ok(Err(astray));
        }
        let Shows::Newest(each, _) = &self.shows else {
            return Err(Unproved::Content);
        };
        let now = self.moment(root, summary.version)?;
        let mut read = Vec::new();
        for wanted in keys.iter().map(|key| key_label(key)) {
            let shown = each.get(&wanted).ok_or(Unproved::Content)?;
            let range = (Bound::Included(&*wanted), Bound::Included(&*wanted));
            for (label, content) in shown.leaves(self.roots.tree, range)? {
                let kept =
                    summary.kept_in((&label, content), summary.version, &mut iter::empty())?;
                read.extend(kept.filter(|(_, _, lifetime)| lifetime.lives_at(now)));
            }
        }
        Ok(Ok(read))
    }

    /// What `read` found, as the state whose attested
    /// root is `root` shows: the read, run again on the pages the proof
    /// shows of the vertex's partition.
    ///
    /// # Errors
    ///
    /// [`Unproved`] when the proof is not of that state, or does not show
    /// the root of the partition's tree or its absence, or every page the
    /// read reads.
    pub fn graph(&self, root: Digest, read: &GraphRead) -> Result<Finding, Unproved> {
        let _summary = self.state(root)?;
        let Shows::Graph(paged) = &self.shows else {
            return Err(Unproved::Content);
        };
        paged
            .read(self.roots.graph, read)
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
            Some((_, content)) => Receipt::on_page(content, id).map_err(|_| Unproved::Content)?,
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
        self.one(root, &txn_label(id), whole(Standing::decode))
    }

    /// The call the message makes that an app of the shard sent as `id`
    /// and awaited the reply to, as the state whose attested root is `root` shows, if it did.
    ///
    /// # Errors
    ///
    /// [`Unproved`] when the proof is not of that state.
    pub fn sent(
        &self,
        (root, level): (Digest, Level),
        id: OutcallId,
    ) -> Result<Option<Call>, Unproved> {
        self.each(root, &sent_label(id), |content| read_sent(level, content))
    }

    /// What message `id` came to on the shard, as the state whose attested
    /// root is `root` shows: `None` when the proof says nothing of it, as
    /// when it was not delivered there, or that is forgotten.
    ///
    /// # Errors
    ///
    /// [`Unproved`] when the proof is not of that state.
    pub fn taken(&self, root: Digest, id: MessageId) -> Result<Option<Outcalled>, Unproved> {
        self.each(root, &taken_label(id), whole(Outcalled::decode))
    }

    /// The first mails that the apps of the shard sent `daemon` past `after`,
    /// or of all, and awaited answers to, as the state whose attested root
    /// is `root` shows, in the order they were sent: none only when there
    /// were none. There may be more past the last.
    ///
    /// # Errors
    ///
    /// [`Unproved`] when the proof is not of that state, or does not show
    /// every one up to the last.
    pub fn mails(
        &self,
        root: Digest,
        daemon: &DaemonName,
        after: Option<OutcallId>,
    ) -> Result<Vec<(OutcallId, Dispatch)>, Unproved> {
        let _summary = self.state(root)?;
        let Shows::Mails(shown, through) = &self.shows else {
            return Err(Unproved::Content);
        };
        let labels = mail_labels(daemon, after, *through);
        let leaves = shown.leaves(self.roots.tree, bounds(&labels))?;
        let mails = leaves
            .iter()
            .map(|(label, content)| read_mail(label, content).map_err(|_| Unproved::Content))
            .collect::<Result<Vec<_>, _>>()?;
        if through.is_some() && mails.is_empty() {
            return Err(Unproved::Content);
        }
        Ok(mails)
    }

    /// What the leaf of `label` holds, as `decode` reads it, if the proof
    /// shows it among others.
    fn each<T>(
        &self,
        root: Digest,
        label: &[u8],
        decode: impl FnOnce(&[u8]) -> Result<T, DecodeError>,
    ) -> Result<Option<T>, Unproved> {
        let _summary = self.state(root)?;
        let Shows::Each(shown) = &self.shows else {
            return Err(Unproved::Content);
        };
        let Some(shown) = shown.get(label) else {
            return Ok(None);
        };
        let range = (Bound::Included(label), Bound::Included(label));
        let leaves = shown.leaves(self.roots.tree, range)?;
        let (_, content) = leaves.first().ok_or(Unproved::Content)?;
        decode(content).map(Some).map_err(|_| Unproved::Content)
    }

    /// What the leaf of `label` holds, as `decode` reads it, if there is
    /// one.
    fn one<T>(
        &self,
        root: Digest,
        label: &[u8],
        decode: impl FnOnce(&[u8]) -> Result<T, DecodeError>,
    ) -> Result<Option<T>, Unproved> {
        let leaves = self.leaves(root, (Bound::Included(label), Bound::Included(label)))?;
        let Some((_, content)) = leaves.first() else {
            return Ok(None);
        };
        decode(content).map(Some).map_err(|_| Unproved::Content)
    }

    /// Writes the proof: the summary, the roots of the trees, then `0`
    /// for leaves of the tree of keys and the rest: the witness, the count
    /// of contents, `u32`, and each length prefixed, then `0`, or `1` for
    /// a proof of keys with the version the moments start from, `u64`,
    /// their witness and contents as before, and `0`, or `1` and the key
    /// it ends with, length prefixed; or `1` for pages of the graph, as
    /// their own encoding writes them; or `2` for leaves shown each on its
    /// own: their count, `u32`, and the label of each, length prefixed, in
    /// order, with its witness and content as before; or `3` for the newest
    /// values of keys: their leaves written so, then the version the moments
    /// start from with their witness and contents; or `4` for mails: their
    /// witness and contents, then `0`, or `1` and the version, `u64`, and
    /// place, `u32`, of the last if there are more.
    ///
    /// # Errors
    ///
    /// When `out` fails or a part is too long for its prefix.
    pub fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        self.summary.encode(out)?;
        self.roots.encode(out)?;
        match &self.shows {
            Shows::Leaves { shown, reading } => {
                out.write_all(&[0])?;
                shown.encode(out)?;
                match reading {
                    None => out.write_all(&[0]),
                    Some(reading) => {
                        out.write_all(&[1])?;
                        reading.encode(out)
                    }
                }
            }
            Shows::Graph(paged) => {
                out.write_all(&[1])?;
                paged.encode(out)
            }
            Shows::Each(each) => {
                out.write_all(&[2])?;
                put_each(out, each)
            }
            Shows::Newest(each, clock) => {
                out.write_all(&[3])?;
                put_each(out, each)?;
                put_clock(out, clock)
            }
            Shows::Mails(shown, through) => {
                out.write_all(&[4])?;
                shown.encode(out)?;
                put_place(out, *through)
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
                let reading = match reader.read::<u8>()? {
                    0 => None,
                    1 => Some(Reading::decode(reader)?),
                    other => return Err(DecodeError::Tag(other)),
                };
                Shows::Leaves { shown, reading }
            }
            1 => Shows::Graph(Paged::decode(reader)?),
            2 => Shows::Each(read_each(reader)?),
            3 => Shows::Newest(read_each(reader)?, read_clock(reader)?),
            4 => Shows::Mails(Shown::decode(reader)?, read_place(reader)?),
            other => return Err(DecodeError::Tag(other)),
        };
        Ok(Self {
            summary,
            roots,
            shows,
        })
    }
}

/// Writes `0`, or `1` and the version, `u64`, and place, `u32`, of `id`.
fn put_place(out: &mut (impl Write + ?Sized), id: Option<OutcallId>) -> io::Result<()> {
    let Some((at, index)) = id.map(OutcallId::parts) else {
        return out.write_all(&[0]);
    };
    out.write_all(&[1])?;
    out.write_all(&at.get().to_le_bytes())?;
    out.write_all(&index.to_le_bytes())
}

/// Reads what [`put_place`] wrote.
fn read_place(reader: &mut Reader<'_>) -> Result<Option<OutcallId>, DecodeError> {
    match reader.read::<u8>()? {
        0 => Ok(None),
        1 => {
            let at = Version::new(reader.read()?);
            Ok(Some(OutcallId::new(at, reader.read()?)))
        }
        other => Err(DecodeError::Tag(other)),
    }
}

/// Writes the count of `each`, `u32`, and each label, length prefixed, with
/// what is shown of it.
fn put_each(out: &mut (impl Write + ?Sized), each: &BTreeMap<Vec<u8>, Shown>) -> io::Result<()> {
    let count = u32::try_from(each.len()).map_err(io::Error::other)?;
    out.write_all(&count.to_le_bytes())?;
    each.iter().try_for_each(|(label, shown)| {
        put_bytes(out, label)?;
        shown.encode(out)
    })
}

/// Reads a count, `u32`, and as many labels with what is shown of each, every
/// label greater than the one before.
fn read_each(reader: &mut Reader<'_>) -> Result<BTreeMap<Vec<u8>, Shown>, DecodeError> {
    let mut each = BTreeMap::new();
    for _ in 0..read_count(reader)? {
        let label = reader.bytes()?.to_vec();
        let last = each.last_key_value();
        if last.is_some_and(|(last, _)| *last >= label) {
            return Err(DecodeError::Invalid);
        }
        let _none = each.insert(label, Shown::decode(reader)?);
    }
    Ok(each)
}

#[cfg(test)]
impl Proof {
    /// The pages it shows of the graph.
    fn paged(&self) -> &Paged {
        match &self.shows {
            Shows::Graph(paged) => paged,
            Shows::Leaves { .. } | Shows::Each(_) | Shows::Newest(..) | Shows::Mails(..) => {
                panic!("no pages")
            }
        }
    }

    /// What it shows of the tree of keys and the rest, to change.
    fn leaves_mut(&mut self) -> (&mut Shown, &mut Option<Reading>) {
        match &mut self.shows {
            Shows::Leaves { shown, reading } => (shown, reading),
            Shows::Graph(_) | Shows::Each(_) | Shows::Newest(..) | Shows::Mails(..) => {
                panic!("no leaves")
            }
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
    /// What the shard holds of a window at its newest version.
    Keys(Window),
    /// What the shard held of a window at a version.
    KeysAt(Window, Version),
    /// What each of these keys holds at the shard's newest version.
    Newest(BTreeSet<Vec<u8>>),
    /// What became of an ingress, which expires at the time given.
    Receipt(IngressId, Time),
    /// Where a transaction across shards stands.
    Txn(TxnId),
    /// The messages the apps of the shard sent as these outcalls: those
    /// that await their replies.
    Sent(BTreeSet<OutcallId>),
    /// What these messages, from other shards, came to: those it was brought.
    Taken(BTreeSet<MessageId>),
    /// The first mails that the apps of the shard sent this daemon past an
    /// outcall, or of all, and await answers to.
    Mails(DaemonName, Option<OutcallId>),
    /// What a read of a vertex finds in the graph, at the newest version.
    Graph(GraphRead),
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

    /// The proof, once its certificate checks against `vouchers` as the
    /// word of as many members as `weight` asks for.
    ///
    /// # Errors
    ///
    /// As [`Certificate::verify`].
    pub fn open(&self, vouchers: &Vouchers, weight: Weight) -> Result<Vouched<'_>, Rejection> {
        self.certificate.verify(vouchers, weight)?;
        Ok(Vouched {
            proof: &self.proof,
            root: self.certificate.applied().root(),
            time: self.certificate.time(),
        })
    }

    /// The proof, to check against `root`, the attested root of a state that the
    /// reader knows otherwise: nothing checks the certificate.
    pub(crate) fn within(&self, root: Digest) -> Vouched<'_> {
        Vouched {
            proof: &self.proof,
            root,
            time: self.certificate.time(),
        }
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

    /// Whether it says an app sent a message as `id`, before anything
    /// checked its certificate.
    pub(crate) fn claims_sent(&self, id: OutcallId) -> bool {
        let root = self.certificate.applied().root();
        matches!(
            self.proof.sent((root, Release::OURS.newest()), id),
            Ok(Some(_))
        )
    }

    /// Whether it says what message `id` came to, before anything checked
    /// its certificate.
    #[must_use]
    pub fn claims_taken(&self, id: MessageId) -> bool {
        let root = self.certificate.applied().root();
        matches!(self.proof.taken(root, id), Ok(Some(_)))
    }

    /// Whether it says that the shard has mails for `daemon` past `after`,
    /// before anything checked its certificate.
    #[must_use]
    pub fn claims_mails(&self, daemon: &DaemonName, after: Option<OutcallId>) -> bool {
        let root = self.certificate.applied().root();
        let mails = self.proof.mails(root, daemon, after);
        mails.is_ok_and(|mails| !mails.is_empty())
    }

    /// Whether it says the shard holds any of what `window` asks for at its
    /// newest version, before anything checked its certificate.
    #[must_use]
    pub fn claims_any(&self, window: &Window) -> bool {
        let root = self.certificate.applied().root();
        let at = self.proof.state(root).map(|summary| summary.version);
        let held = at.and_then(|at| self.proof.keys(root, at, window));
        matches!(held, Ok(Keys::Read(held)) if !held.is_empty())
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

    /// What the shard held at `at` of what `window` asks for, as
    /// [`Proof::keys`].
    ///
    /// # Errors
    ///
    /// As [`Proof::keys`].
    pub fn keys(&self, at: Version, window: &Window) -> Result<Keys, Unproved> {
        self.proof.keys(self.root, at, window)
    }

    /// What each of `keys` holds at the newest version, as
    /// [`Proof::newest`].
    ///
    /// # Errors
    ///
    /// As [`Proof::newest`].
    pub fn newest(&self, keys: &BTreeSet<Vec<u8>>) -> Result<Keys, Unproved> {
        self.proof.newest(self.root, keys)
    }

    /// What `key` holds at the newest version, as it is stored, as
    /// [`Proof::stored_newest`].
    ///
    /// # Errors
    ///
    /// As [`Proof::newest`].
    pub fn stored_newest(&self, key: &[u8]) -> Result<Result<Option<Vec<u8>>, Keys>, Unproved> {
        self.proof.stored_newest(self.root, key)
    }

    /// What the shard held at `at` of what `window` asks for, with what it
    /// still kept, as [`Proof::stored`].
    ///
    /// # Errors
    ///
    /// As [`Proof::keys`].
    pub(crate) fn stored(
        &self,
        at: Version,
        window: &Window,
    ) -> Result<Option<Vec<Kept>>, Unproved> {
        self.proof.stored(self.root, at, window)
    }

    /// What became of ingress `id`, as [`Proof::status`].
    ///
    /// # Errors
    ///
    /// As [`Proof::status`].
    pub fn status(&self, id: IngressId, expiry: Time) -> Result<Lookup, Unproved> {
        self.proof.status(self.root, id, expiry)
    }

    /// What `read` found, as [`Proof::graph`].
    ///
    /// # Errors
    ///
    /// As [`Proof::graph`].
    pub fn graph(&self, read: &GraphRead) -> Result<Finding, Unproved> {
        self.proof.graph(self.root, read)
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

    /// The call the message sent as `id` makes, as [`Proof::sent`].
    ///
    /// # Errors
    ///
    /// As [`Proof::sent`].
    pub fn sent(&self, id: OutcallId, level: Level) -> Result<Option<Call>, Unproved> {
        self.proof.sent((self.root, level), id)
    }

    /// The first mails to `daemon` past `after`, as [`Proof::mails`].
    ///
    /// # Errors
    ///
    /// As [`Proof::mails`].
    pub fn mails(
        &self,
        daemon: &DaemonName,
        after: Option<OutcallId>,
    ) -> Result<Vec<(OutcallId, Dispatch)>, Unproved> {
        self.proof.mails(self.root, daemon, after)
    }

    /// What message `id` came to on the shard, as [`Proof::taken`].
    ///
    /// # Errors
    ///
    /// As [`Proof::taken`].
    pub fn taken(&self, id: MessageId) -> Result<Option<Outcalled>, Unproved> {
        self.proof.taken(self.root, id)
    }
}

#[cfg(test)]
mod tests;
