//! The shard state the decided blocks make.

use oleaph_storage::Sure;
use std::collections::BTreeSet;
use std::io::{self, Write};
use std::mem;
use std::sync::Arc;

use oleaph_codec::{DecodeError, Reader};
use oleaph_crypto::{Principal, Trust};

use oleaph_shard::{Applied, Shard, ShardId, ShardState, Split, Unsplit};
use oleaph_storage::{
    Command, Decision, KvState, Memory, NamespaceId, Noted, PartDigest, TxnId, Version,
};

use oleaph_crypto::merkle::Digest;
use oleaph_storage::{End, Span};

use super::certified::{Claim, Outline, Proof, StateTree, Summary, Touched};
use super::grounds::{self, Grounds, Ungrounded};
use super::imports::{ImportId, ImportStep, Imports, Taken, Unimported, moment};
use super::listing::{self, Directing, Directory, Listed, Unlisted};
use super::receipts::{Admission, Lookup, Receipt, Receipts};
use super::recut::Recut;
use super::rules::{Commands, Disallowed, Rules, Unread};
use super::states::{Piece, Snapshot, decode, leading};
use super::terms::{AmendmentCertificate, Terms};
use crate::chain::block::{Block, Order};
use crate::chain::block::{Forgery, Ingress, IngressId, SignedBatch, SignedIngress};
use crate::chain::vote::BlockId;
use crate::checkpoint::{CheckpointCertificate, Framed, Height, Interval, Milestone};
use crate::committee::Vouchers;
use crate::core::{Annals, Recovered};
use crate::rejection::Rejection;
use crate::view::Epoch;
use crate::view::{Time, View};

/// What became of one command of a decided block.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Settled {
    /// It applied to the shard, or the shard refused it, as
    /// [`ShardState::apply`] decided.
    Applied(Applied),
    /// It is not a command: a faulty leader proposed bytes that decode to
    /// nothing. Every replica skips it alike, and it takes no version.
    Garbled,
    /// The shard has used every version there is, which it cannot do in
    /// any lifetime of the universe: nothing applies any more.
    Exhausted,
    /// A committee change, which takes no version: the committee of the
    /// epoch decides from the block after on.
    Change(Epoch),
    /// One member's endorsement of a committee change, which the core
    /// gathers: it takes no version.
    Endorsed,
    /// A member's introduction of its LMS key, which the core gathers:
    /// it takes no version.
    Introduced,
    /// Proof that a member equivocated, which the core counts against
    /// it: it takes no version.
    Exposed,
    /// A committee change or an amendment the committee did not make, for
    /// the reason given: it changes nothing.
    Refused(Rejection),
    /// An amendment to the shard's terms, which made the terms of this
    /// serial. It takes no version.
    Amended(u64),
    /// Proofs of what the registry the terms follow lists, which made
    /// the terms follow this version of it, with the shards the splits it
    /// records of the shard's span made, earliest first. It takes no
    /// version.
    Listed(u64, Vec<Parted>),
    /// Proofs of a registry the ledger did not take, for the reason
    /// given: they change nothing.
    Unlisted(Unlisted),
    /// A command whose expiry passed, or lies more than
    /// [`WINDOW`](crate::WINDOW) ahead of the ledger's clock: it changes
    /// nothing.
    Untimely,
    /// A command that applied before, as this receipt says: it changes
    /// nothing again.
    Repeated(Receipt),
    /// A command whose signature does not speak for its sender, for the
    /// reason given: it changes nothing, and leaves no receipt, so that
    /// a forgery cannot stand in for the sender's own ingress.
    Forged(Forgery),
    /// A command from a sender that may not write to the shard: it
    /// changes nothing.
    Forbidden(Principal),
    /// A decision on a transaction across shards without the grounds it
    /// needs, for the reason given: it changes nothing, and leaves no
    /// receipt, so that it may come again with its grounds.
    Ungrounded(Ungrounded),
    /// A command that the shard's [`Rules`] do not allow, for the reason
    /// given: it changes nothing.
    Disallowed(Disallowed),
    /// A step of this import, which opened, staged into or abandoned it:
    /// it takes no version. A seal that wrote is [`Settled::Applied`].
    Imported(ImportId),
    /// An import's sender asked the committee to split the shard at this
    /// key, which its members endorse when they next split it: it takes
    /// no version.
    Asked(Vec<u8>),
    /// A draft of this import, whose part has this digest: it takes no
    /// version.
    Drafted(ImportId, PartDigest),
    /// A step of an import the ledger refused, for the reason given: it
    /// changes nothing.
    Unimported(Unimported),
    /// What became of each ingress of a [`SignedBatch`], in order, as of
    /// a command each.
    Batch(Vec<Self>),
}

impl Settled {
    /// The shards the splits it records made, if any, earliest first.
    pub(crate) fn parted(&self) -> &[Parted] {
        if let Self::Listed(_, parted) = self {
            parted
        } else {
            &[]
        }
    }
}

/// Who may write to a shard: the principals whose signed ingress apply.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Writers {
    /// Whoever signs.
    #[default]
    Anyone,
    /// These principals alone.
    Only(BTreeSet<Principal>),
}

impl Writers {
    /// Whether `sender` may write.
    #[must_use]
    pub fn admit(&self, sender: Principal) -> Admit {
        match self {
            Self::Anyone => Admit::Writer,
            Self::Only(writers) if writers.contains(&sender) => Admit::Writer,
            Self::Only(_) => Admit::Forbidden,
        }
    }
}

/// Whether [`Writers`] let a sender write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Admit {
    /// It may.
    Writer,
    /// It may not.
    Forbidden,
}

/// A shard's state as of the last decided block: each block's commands
/// applied in order, one version each.
///
/// Every honest replica decides the same blocks in the same order, so
/// every one holds the same state at the same version. A command is an
/// [`Ingress`] of a [`oleaph_storage::Command`] as it encodes, and applies
/// once, however often blocks hold it; splitting a shard that BFT
/// replicates comes later.
///
/// Every [`Interval`] of blocks, it names the state it holds by a
/// [`Checkpoint`](crate::Checkpoint), for the committee to certify.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ledger {
    state: ShardState,
    /// What became of the ingress that applied lately.
    receipts: Receipts,
    /// The imports open into the shard, and what they staged.
    imports: Imports,
    /// The tree over the keys and receipts, which names the state after
    /// every block.
    tree: StateTree,
    /// How many blocks it applied.
    height: Height,
    /// The last of them, and its view.
    last: (BlockId, View),
    interval: Interval,
    writers: Writers,
    trust: Trust,
    terms: Terms,
    commands: Commands,
    directing: Directing,
    origin: Origin,
    /// The chunks of keys at its last checkpoint, and the keys written
    /// since.
    recut: Recut,
    /// The leaves of the tree the block it applies changed: empty but
    /// while it applies one.
    touched: Touched,
    /// The state it kept at its last checkpoint before its height, which
    /// its attested root says.
    kept: Milestone,
    /// The state it kept at its height, which its attested root says
    /// from the next height on: the state holds what the root says, so
    /// the root cannot say the state.
    keeping: Option<Milestone>,
}

/// Where a ledger's state comes from, which says where its checkpoints
/// fall and whether it holds the state at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Origin {
    /// A charter's shard: a checkpoint every interval.
    Chartered,
    /// A shard a split made, from the keys the split handed on: a
    /// checkpoint at its first block too, so that a member that missed
    /// the split soon has a certified state to take.
    Parted,
    /// A shard a split made while the replica took the state of the shard
    /// it split from, past the split: it holds nothing until it takes the
    /// state at a checkpoint the shard's committee certified.
    Awaited,
}

impl Origin {
    /// Where the state comes from once the replica took it at a
    /// checkpoint.
    const fn taken(self) -> Self {
        match self {
            Self::Chartered => Self::Chartered,
            Self::Parted | Self::Awaited => Self::Parted,
        }
    }
}

impl Ledger {
    /// The state `state`, before any block is decided, with a checkpoint
    /// every [`Interval::DEFAULT`] blocks.
    #[must_use]
    pub fn new(state: ShardState) -> Self {
        Self {
            tree: StateTree::of(state.kv(), &Receipts::new(), &Imports::default()),
            state,
            receipts: Receipts::new(),
            imports: Imports::default(),
            height: Height::ZERO,
            last: (BlockId::GENESIS, View::GENESIS),
            interval: Interval::DEFAULT,
            writers: Writers::Anyone,
            trust: Trust::keys_only(),
            terms: Terms::first(),
            commands: Commands::KeyValue,
            directing: Directing::Unread,
            origin: Origin::Chartered,
            recut: Recut::default(),
            touched: Touched::default(),
            kept: Milestone::NONE,
            keeping: None,
        }
    }

    /// A ledger of the new shard `parted` names, before any block is
    /// decided, holding the keys a split handed on, on the terms it
    /// starts with. The rest is as for [`Ledger::new`].
    #[must_use]
    pub fn born(parted: Parted) -> Self {
        Self {
            origin: Origin::Parted,
            ..Self::new(parted.state).on(parted.terms)
        }
    }

    /// A ledger of `shard`, which a split made while the replica took the
    /// state of the shard it split from past the split: it holds nothing,
    /// and the replica decides and serves nothing, until it takes the
    /// state at a checkpoint the shard's committee certified. The rest is
    /// as for [`Ledger::new`].
    #[must_use]
    pub fn awaiting(shard: ShardId) -> Self {
        let unknown = Shard::whole(NamespaceId::DEFAULT, shard);
        Self {
            origin: Origin::Awaited,
            ..Self::new(ShardState::new(unknown, KvState::default()))
        }
    }

    /// Whether it awaits the state of its shard, as [`Ledger::awaiting`]
    /// says.
    pub(crate) const fn awaits(&self) -> bool {
        matches!(self.origin, Origin::Awaited)
    }

    /// The same ledger, in which only `writers` write. Every replica of
    /// the shard must take the same, before it replays.
    #[must_use]
    pub fn writers(self, writers: Writers) -> Self {
        Self { writers, ..self }
    }

    /// The same ledger, which checks callers' chains with `trust`, such
    /// as the Internet Computer's root key for Internet Identity's users.
    /// Every replica of the shard must take the same, before it replays.
    #[must_use]
    pub fn trust(self, trust: Trust) -> Self {
        Self { trust, ..self }
    }

    /// The same ledger, which starts on `terms`, as the charter sets
    /// them, before any block is decided. Every replica of the shard must
    /// take the same, before it replays; amendments change them after.
    #[must_use]
    pub fn on(self, terms: Terms) -> Self {
        Self { terms, ..self }
    }

    /// The same ledger, which reads the commands its senders sign by
    /// `rules` in place of the key-value model's own. Every replica of
    /// the shard must take the same, before it replays.
    #[must_use]
    pub fn ruled(self, rules: Arc<dyn Rules>) -> Self {
        Self {
            commands: Commands::Ruled(rules),
            ..self
        }
    }

    /// The same ledger, which reads the registry its terms follow by
    /// `directory`. Every replica of the shard must take the same, before
    /// it replays.
    #[must_use]
    pub fn listed(self, directory: Arc<dyn Directory>) -> Self {
        Self {
            directing: Directing::By(directory),
            ..self
        }
    }

    /// The terms it decides its parts of transactions across shards on.
    #[must_use]
    pub const fn terms(&self) -> &Terms {
        &self.terms
    }

    /// The same ledger, with a checkpoint every `interval` blocks.
    #[must_use]
    pub fn every(self, interval: Interval) -> Self {
        Self { interval, ..self }
    }

    /// This ledger, of the state before any block was decided, moved on
    /// to the state that `recovered` kept at its checkpoint, if any, and
    /// with the blocks that `recovered` decided past it applied again, as
    /// the committee of their epoch decided them: the charter's,
    /// `charter`, or the one the last change `recovered` holds made.
    ///
    /// # Errors
    ///
    /// When the kept state does not decode.
    pub fn replay(self, recovered: &Recovered, charter: Vouchers) -> io::Result<Self> {
        self.replay_parting(recovered, charter, drop)
    }

    /// As [`Ledger::replay`], handing `part` each shard a split the
    /// replayed blocks make, earliest first: a node that stopped before it
    /// started a replica of one starts it now.
    ///
    /// # Errors
    ///
    /// As [`Ledger::replay`].
    pub fn replay_parting(
        self,
        recovered: &Recovered,
        charter: Vouchers,
        mut part: impl FnMut(Parted),
    ) -> io::Result<Self> {
        let mut ledger = match recovered.start() {
            Some((encoded, height, last)) => self.rested(encoded, height, last)?,
            None => self,
        };
        let vouchers = recovered.vouchers(charter);
        for block in recovered.decided() {
            let settled = ledger.apply(block, &vouchers);
            settled
                .iter()
                .flat_map(Settled::parted)
                .cloned()
                .for_each(&mut part);
        }
        Ok(ledger)
    }

    /// This ledger, of the state before any height, moved on to the
    /// state it kept at `height`, framed as `encoded`.
    ///
    /// # Errors
    ///
    /// When the kept state does not decode.
    pub(crate) fn resume(self, height: Height, encoded: &[u8]) -> io::Result<Self> {
        let last = self.last;
        self.rested(encoded, height, last)
    }

    /// As [`Ledger::resume`], the last block applied `last`.
    fn rested(self, encoded: &[u8], height: Height, last: (BlockId, View)) -> io::Result<Self> {
        let ((state, receipts, imports, terms, _annals), kept) =
            decode(encoded).map_err(undecodable)?;
        let held = Snapshot::framed(height, last, encoded).map_err(undecodable)?;
        Ok(Self {
            tree: StateTree::of(state.kv(), &receipts, &imports),
            state,
            receipts,
            imports,
            terms,
            height,
            last,
            origin: self.origin.taken(),
            kept,
            keeping: Some(held.milestone()),
            ..self
        })
    }

    /// Applies the commands of `block`, the block decided after the last
    /// one applied by the committee and in the domain of `vouchers`, and
    /// returns what became of each.
    pub fn apply(&mut self, block: &Block, vouchers: &Vouchers) -> Vec<Settled> {
        self.last = (block.id(), block.view());
        let commands = block.commands().iter().map(Vec::as_slice);
        self.advance(block.time(), commands, vouchers)
    }

    /// Applies `commands`, those of the height decided after the last one
    /// applied, at the ledger's time there, `time`, by the committee and
    /// in the domain of `vouchers`, and returns what became of each:
    /// what a height is to the ledger, whichever consensus decided it.
    pub fn advance<'a>(
        &mut self,
        time: Time,
        commands: impl IntoIterator<Item = &'a [u8]>,
        vouchers: &Vouchers,
    ) -> Vec<Settled> {
        self.height = self.height.next().unwrap_or(self.height);
        self.kept = self.keeping.take().unwrap_or(self.kept);
        let mut forgotten = Vec::new();
        self.receipts.advance(time, |id| forgotten.push(id));
        for id in forgotten {
            self.touched.receipt(id);
        }
        let mut dropped = Vec::new();
        let held = (self.state.shard(), self.state.kv());
        let aborts = self
            .imports
            .advance(self.receipts.now(), held, |id| dropped.push(id));
        // What the primary held ready past its deadline, it aborts.
        for abort in aborts {
            let _aborted: Option<Applied> = self.write(Command::Decide(abort));
        }
        for id in dropped {
            self.touched.import(id);
        }
        let settled = commands
            .into_iter()
            .map(|command| self.settle(command, time, vouchers))
            .collect();
        self.tree.update(
            mem::take(&mut self.touched),
            self.state.kv(),
            (&self.receipts, &self.imports),
        );
        settled
    }

    /// The state, with `annals`, what the decided blocks record there, when a
    /// checkpoint falls at the height it reached.
    ///
    /// # Errors
    ///
    /// As [`Ledger::snapshot`].
    pub(crate) fn checkpoint(&mut self, annals: &Annals) -> io::Result<Option<Snapshot>> {
        if !self.falls() {
            return Ok(None);
        }
        self.snapshot(annals).map(Some)
    }

    /// The state at the height it reached, with `annals`, the
    /// endorsements the heights of the epoch hold, and where the
    /// committee's consensus starts again there, as it writes it: a member that
    /// takes the state from the others starts there, so the state's
    /// manifest covers it.
    ///
    /// # Errors
    ///
    /// As [`Ledger::snapshot`].
    pub(crate) fn checkpoint_from(
        &mut self,
        annals: &Annals,
        start: &[u8],
    ) -> io::Result<Snapshot> {
        self.cut(annals, start)
    }

    /// Whether a checkpoint falls at the height it reached.
    pub(crate) fn falls(&self) -> bool {
        let first = Height::ZERO.next() == Some(self.height);
        match self.origin {
            Origin::Parted => first || self.interval.at(self.height),
            Origin::Chartered | Origin::Awaited => self.interval.at(self.height),
        }
    }

    /// The state, with `annals`, at the height it reached, for the replica
    /// to keep: the chunks of keys the blocks since its last one did not
    /// write are those it kept then.
    ///
    /// # Errors
    ///
    /// When the state does not encode, as [`ShardState::chunks`].
    pub(crate) fn snapshot(&mut self, annals: &Annals) -> io::Result<Snapshot> {
        self.cut(annals, &[])
    }

    /// As [`Ledger::snapshot`], with where the consensus starts again.
    fn cut(&mut self, annals: &Annals, start: &[u8]) -> io::Result<Snapshot> {
        let own = (&self.receipts, &self.imports, &self.terms, annals);
        let leading = leading(own, start, self.kept)?;
        let mut pieces: Vec<Piece> = leading.into_iter().map(Piece::fresh).collect();
        let state = &self.state;
        // The chunks from the first begin with the head, which goes apart:
        // it changes with every block.
        let (head, _none) = state
            .chunks_after(None)
            .next()
            .transpose()?
            .ok_or_else(|| io::Error::other("a state without a head"))?;
        pieces.push(Piece::fresh(head));
        pieces.extend(self.recut.cut(|after| {
            state
                .chunks_after(after)
                .find_map(|chunk| {
                    chunk
                        .map(|(bytes, last)| last.map(|last| (bytes, last)))
                        .transpose()
                })
                .transpose()
        })?);
        let snapshot = Snapshot::of(self.height, self.last, pieces);
        self.keeping = Some(snapshot.milestone());
        Ok(snapshot)
    }

    /// The last block it applied.
    pub(crate) const fn last(&self) -> BlockId {
        self.last.0
    }

    /// Starts again from `encoded`, the state that `certificate`
    /// certifies, as if it had applied the blocks up to it, and returns
    /// that state to keep, with what the decided blocks record there.
    ///
    /// # Errors
    ///
    /// When the state is no further than its own, or does not decode, or
    /// encode again; the ledger is then as it was.
    pub(crate) fn restart(
        &mut self,
        certificate: &CheckpointCertificate,
        encoded: &[u8],
    ) -> io::Result<(Snapshot, Annals)> {
        let last = (certificate.block(), certificate.view());
        self.enter(certificate.height(), last, encoded)
    }

    /// Moves on to `encoded`, the state the shard kept at `state`, as
    /// if it had applied the heights up to it, and returns that state
    /// to keep.
    ///
    /// # Errors
    ///
    /// When the state is no further than its own, does not decode, or
    /// is not the one `state` names; the ledger is then as it was.
    pub(crate) fn leap(&mut self, state: Milestone, encoded: &[u8]) -> io::Result<Snapshot> {
        let named = Snapshot::framed(state.height(), self.last, encoded).map_err(undecodable)?;
        if named.milestone() != state {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "the state is not the one named",
            ));
        }
        let (snapshot, _annals) = self.enter(state.height(), self.last, encoded)?;
        Ok(snapshot)
    }

    /// Goes on from `encoded`, a state kept at `height`, the last block
    /// applied `last`.
    fn enter(
        &mut self,
        height: Height,
        last: (BlockId, View),
        encoded: &[u8],
    ) -> io::Result<(Snapshot, Annals)> {
        if height <= self.height {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the state is no further than the ledger's",
            ));
        }
        let ((state, receipts, imports, terms, annals), kept) =
            decode(encoded).map_err(undecodable)?;
        let snapshot = Snapshot::framed(height, last, encoded).map_err(undecodable)?;
        self.kept = kept;
        self.keeping = Some(snapshot.milestone());
        self.tree = StateTree::of(state.kv(), &receipts, &imports);
        self.state = state;
        self.receipts = receipts;
        self.imports = imports;
        self.terms = terms;
        self.height = height;
        self.last = last;
        self.origin = self.origin.taken();
        self.recut = Recut::default();
        Ok((snapshot, annals))
    }

    /// The attested root of the state it holds: what its committee's
    /// members sign after each block.
    #[must_use]
    pub fn attested(&self) -> Digest {
        self.tree.attested(&self.summary())
    }

    /// What [`Ledger::attested`] says of the shard besides its keys
    /// and receipts, with what makes the root of it: it names the state
    /// kept last before the ledger's height.
    #[must_use]
    pub fn outline(&self) -> Outline {
        self.tree.outline(self.summary())
    }

    /// The attested root of a tree made afresh from what it holds, which
    /// the tree it keeps as it applies must match.
    #[cfg(test)]
    pub(crate) fn afresh(&self) -> Digest {
        StateTree::of(self.state.kv(), &self.receipts, &self.imports).attested(&self.summary())
    }

    /// As [`Ledger::afresh`], as if no import were open.
    #[cfg(test)]
    pub(crate) fn afresh_without_imports(&self) -> Digest {
        StateTree::of(self.state.kv(), &self.receipts, &Imports::default())
            .attested(&self.summary())
    }

    /// What it holds, encoded as a checkpoint keeps it, with no annals.
    #[cfg(test)]
    pub(crate) fn encoded(&self) -> Vec<u8> {
        self.encoded_from(&[])
    }

    /// As [`Ledger::encoded`], with where the consensus starts again.
    #[cfg(test)]
    pub(crate) fn encoded_from(&self, start: &[u8]) -> Vec<u8> {
        let annals = Annals::default();
        let parts = (
            &self.state,
            &self.receipts,
            &self.imports,
            &self.terms,
            &annals,
        );
        super::states::encode(parts, start, self.kept).unwrap_or_default()
    }

    /// What the attested root says of the shard besides its keys and
    /// receipts.
    fn summary(&self) -> Summary {
        Summary::of(&self.state, self.receipts.now(), &self.terms, self.kept)
    }

    /// A proof of what the shard holds in `span`, against
    /// [`Ledger::attested`].
    #[must_use]
    pub fn prove_keys(&self, span: &Span) -> Proof {
        self.prove_keys_at(span, self.state.kv().version())
    }

    /// A proof of what the shard held in `span` at version `at`, against
    /// [`Ledger::attested`].
    #[must_use]
    pub fn prove_keys_at(&self, span: &Span, at: Version) -> Proof {
        self.tree
            .prove_keys(self.summary(), self.state.kv(), span, at)
    }

    /// A proof of what became of ingress `id`, against
    /// [`Ledger::attested`].
    #[must_use]
    pub fn prove_receipt(&self, id: IngressId) -> Proof {
        self.tree.prove_receipt(self.summary(), &self.receipts, id)
    }

    /// A proof of where the transaction across shards `id` stands,
    /// against [`Ledger::attested`].
    #[must_use]
    pub fn prove_txn(&self, id: TxnId) -> Proof {
        self.tree.prove_txn(self.summary(), self.state.kv(), id)
    }

    /// A proof of `claim`, against [`Ledger::attested`]. The shard and
    /// its version come with any proof: one of the shard's first key is
    /// as small as any.
    #[must_use]
    pub fn prove(&self, claim: &Claim) -> Proof {
        match claim {
            Claim::Keys(span) => self.prove_keys(span),
            Claim::KeysAt(span, at) => self.prove_keys_at(span, *at),
            Claim::Receipt(id) => self.prove_receipt(*id),
            Claim::Txn(id) => self.prove_txn(*id),
            Claim::State => {
                let start = self.shard().span().start();
                let first = Span::new(start, End::Before([start, &[0]].concat()));
                first.map_or_else(
                    || self.prove_keys(&Span::FULL),
                    |span| self.prove_keys(&span),
                )
            }
        }
    }

    /// How many blocks it applied.
    #[must_use]
    pub const fn height(&self) -> Height {
        self.height
    }

    /// The time of the last block it applied, or zero before the first.
    #[must_use]
    pub const fn now(&self) -> Time {
        self.receipts.now()
    }

    /// What became of `ingress`, as of the last decided block.
    #[must_use]
    pub fn lookup(&self, ingress: &Ingress) -> Lookup {
        self.status(ingress.id(), ingress.expiry())
    }

    /// What became of the ingress `id`, which expires at `expiry`, as of
    /// the last decided block.
    #[must_use]
    pub fn status(&self, id: IngressId, expiry: Time) -> Lookup {
        self.receipts.lookup(id, expiry)
    }

    /// The registry's version the ledger would take from `listed`, as of
    /// the terms now: later than they follow, or why not.
    ///
    /// # Errors
    ///
    /// Why a block that held `listed` now would not take it.
    pub fn listing(&self, listed: &Listed) -> Result<u64, Unlisted> {
        let directory = self.directing.directory().ok_or(Unlisted::Unfollowed)?;
        listing::check(&self.terms, self.state.shard().id(), listed, directory)
            .map(|listing| listing.version())
    }

    /// The splits of the shard's span that `listed` proves the registry
    /// the terms follow records, earliest first, at whatever version.
    ///
    /// # Errors
    ///
    /// Why the proofs prove nothing of the registry.
    pub fn splits(&self, listed: &Listed) -> Result<Vec<Split>, Unlisted> {
        let directory = self.directing.directory().ok_or(Unlisted::Unfollowed)?;
        listing::splits(&self.terms, self.state.shard().id(), listed, directory)
    }

    /// Takes what `listed` proves the registry the terms follow lists for
    /// the shard, splitting the shard as it records, and returns the
    /// registry's version and the shards the splits made.
    fn list(&mut self, listed: &Listed) -> Result<(u64, Vec<Parted>), Unlisted> {
        let directory = self.directing.directory().ok_or(Unlisted::Unfollowed)?;
        let listing = listing::check(&self.terms, self.state.shard().id(), listed, directory)?;
        let Self {
            state,
            touched,
            terms,
            imports,
            recut,
            ..
        } = self;
        let mut parted = Vec::new();
        // A split waits only for a prepared transaction or an open import,
        // which wait the first as much as the rest: none is made, or all
        // are. Each new shard starts on the terms that list its committee
        // and leaves.
        let version = listing.follow(terms, |split, born| {
            if !imports.is_empty() {
                return Err(Unlisted::Importing);
            }
            part(state, (touched, recut), split)
                .map(|made| parted.extend(made.map(|right| Parted::new(right, born))))
        })?;
        Ok((version, parted))
    }

    /// What becomes of `command`, in a block made at `time` by the
    /// committee of `vouchers`. A change it takes as made: only the core
    /// knows whether the committee made it.
    fn settle(&mut self, order: &[u8], time: Time, vouchers: &Vouchers) -> Settled {
        // Grounds that do not decode ground nothing.
        let grounded = |grounds: &[u8]| Grounds::decode(grounds).unwrap_or_default();
        let (signed, grounds) = match Order::decode(order) {
            Ok(Order::Command(signed)) => (signed, Grounds::default()),
            Ok(Order::Grounded(signed, grounds)) => (signed, grounded(&grounds)),
            Ok(Order::Import(signed, grounds)) => {
                return self.admit(signed, time).map_or_else(
                    |settled| *settled,
                    |ingress| self.import(&ingress, &grounded(&grounds)),
                );
            }
            Ok(Order::Batch(batch)) => return self.settle_batch(batch, time),
            Ok(Order::Change(change)) => return Settled::Change(change.epoch()),
            Ok(Order::Endorse(..) | Order::Divide(..)) => return Settled::Endorsed,
            Ok(Order::Introduce(_)) => return Settled::Introduced,
            Ok(Order::Equivocate(_)) => return Settled::Exposed,
            Ok(Order::Amend(bytes)) => {
                let mut reader = Reader::new(&bytes);
                let Ok(certificate) = AmendmentCertificate::decode(&mut reader)
                    .and_then(|certificate| reader.finish().map(|()| certificate))
                else {
                    return Settled::Garbled;
                };
                return self
                    .terms
                    .amend(&certificate, vouchers)
                    .map_or_else(Settled::Refused, Settled::Amended);
            }
            Ok(Order::List(bytes)) => {
                let Ok(listed) = Listed::decode(&bytes) else {
                    return Settled::Garbled;
                };
                return self
                    .list(&listed)
                    .map_or_else(Settled::Unlisted, |(version, parted)| {
                        Settled::Listed(version, parted)
                    });
            }
            Err(_) => return Settled::Garbled,
        };
        self.admit(signed, time)
            .and_then(|ingress| self.written(ingress))
            .map_or_else(
                |settled| *settled,
                |ingress| self.command(ingress, &grounds),
            )
    }

    /// What becomes of each ingress of `batch`, in a block made at `time`,
    /// as of a command each: its signature is checked once for them all,
    /// and a forgery forges them all.
    fn settle_batch(&mut self, batch: SignedBatch, time: Time) -> Settled {
        let ingresses = match batch.verified(self.state.shard(), time, &self.trust) {
            Ok(ingresses) => ingresses,
            Err(forgery) => return Settled::Forged(forgery),
        };
        Settled::Batch(
            ingresses
                .into_iter()
                .map(|ingress| {
                    self.fresh(ingress)
                        .and_then(|ingress| self.written(ingress))
                        .map_or_else(
                            |settled| *settled,
                            |ingress| self.command(ingress, &Grounds::default()),
                        )
                })
                .collect(),
        )
    }

    /// The ingress `signed` carries, if it speaks for its sender, comes in
    /// time, for the first time; or what became of it.
    fn admit(&self, signed: SignedIngress, time: Time) -> Result<Ingress, Box<Settled>> {
        if let Err(forgery) = signed.verify(self.state.shard(), time, &self.trust) {
            return Err(Box::new(Settled::Forged(forgery)));
        }
        self.fresh(signed.into_ingress())
    }

    /// `ingress`, if it comes in time, for the first time; or what became
    /// of it.
    fn fresh(&self, ingress: Ingress) -> Result<Ingress, Box<Settled>> {
        let (id, expiry) = (ingress.id(), ingress.expiry());
        match self.receipts.admit(id, expiry) {
            Admission::Fresh => {}
            Admission::Untimely => return Err(Box::new(Settled::Untimely)),
            Admission::Seen(receipt) => return Err(Box::new(Settled::Repeated(receipt))),
        }
        Ok(ingress)
    }

    /// `ingress`, if its sender is a writer, or it resolves a transaction
    /// whose deadline passed; or what became of it. An import needs no
    /// writer: its feeds let its operator in.
    fn written(&mut self, ingress: Ingress) -> Result<Ingress, Box<Settled>> {
        let forbidden = self.writers.admit(ingress.sender()) == Admit::Forbidden;
        if forbidden && !self.resolves(&ingress) {
            self.keep(ingress.id(), ingress.expiry(), Receipt::Forbidden);
            return Err(Box::new(Settled::Forbidden(ingress.sender())));
        }
        Ok(ingress)
    }

    /// Whether `ingress` aborts, at its primary here, a transaction across
    /// shards whose deadline passed, or which is decided already: whoever
    /// runs into its locks may, so that none holds them for good once its
    /// coordinator is gone.
    fn resolves(&self, ingress: &Ingress) -> bool {
        if self.commands != Commands::KeyValue {
            return false;
        }
        let Ok(Command::Decide(decide)) = Command::decode(ingress.command()) else {
            return false;
        };
        let (here, kv) = (self.state.shard(), self.state.kv());
        let primary = decide.primary();
        let at_primary =
            here.namespace() == primary.namespace() && here.span().contains(primary.key());
        let now = moment(self.receipts.now());
        let expired = kv
            .prepared(decide.id())
            .is_some_and(|prepared| prepared.deadline().has_passed(now));
        let decided = kv.decided(decide.id()).is_some();
        decide.decision() == Decision::Abort && at_primary && (expired || decided)
    }

    /// What becomes of the command `ingress` carries, with `grounds`.
    fn command(&mut self, ingress: Ingress, grounds: &Grounds) -> Settled {
        let (id, expiry, sender) = (ingress.id(), ingress.expiry(), ingress.sender());
        let command = match self
            .commands
            .read(self.state.kv(), sender, ingress.into_command())
        {
            Ok(command) => command,
            Err(Unread::Garbled) => {
                self.keep(id, expiry, Receipt::Unapplied);
                return Settled::Garbled;
            }
            Err(Unread::Disallowed(disallowed)) => {
                self.keep(id, expiry, Receipt::Unapplied);
                return Settled::Disallowed(disallowed);
            }
        };
        if let Err(ungrounded) = self.grounded(&command, grounds) {
            return Settled::Ungrounded(ungrounded);
        }
        let Some(applied) = self.write(command) else {
            return Settled::Exhausted;
        };
        self.keep(id, expiry, Receipt::of(&applied));
        Settled::Applied(applied)
    }

    /// Whether `command` stands on `grounds`: a decision on a transaction
    /// across shards needs those the shard's terms ask for, any other
    /// command none.
    fn grounded(&self, command: &Command, grounds: &Grounds) -> Result<(), Ungrounded> {
        let Command::Decide(decide) = command else {
            return Ok(());
        };
        let prepared = self.state.kv().prepared(decide.id());
        grounds::check(self.state.shard(), &self.terms, prepared, decide, grounds)
    }

    /// What becomes of the step of an import `ingress` carries, on
    /// `grounds`, as of the ledger's clock.
    fn import(&mut self, ingress: &Ingress, grounds: &Grounds) -> Settled {
        let (id, expiry, sender) = (ingress.id(), ingress.expiry(), ingress.sender());
        let Ok(step) = ImportStep::decode(ingress.command()) else {
            self.keep(id, expiry, Receipt::Unapplied);
            return Settled::Garbled;
        };
        let taken = match self.commands {
            Commands::KeyValue => {
                let shard = (self.state.shard(), self.state.kv(), &self.terms);
                self.imports.take(sender, step, shard, self.receipts.now())
            }
            Commands::Ruled(_) => Err(Unimported::Ruled),
        };
        let (import, command, then) = match taken {
            Ok(Taken::Kept(import)) => {
                self.touched.import(import);
                self.keep(id, expiry, Receipt::Imported);
                return Settled::Imported(import);
            }
            Ok(Taken::Asked(at)) => {
                self.keep(id, expiry, Receipt::Imported);
                return Settled::Asked(at);
            }
            Ok(Taken::Drafted(import, digest)) => {
                self.touched.import(import);
                self.keep(id, expiry, Receipt::Drafted(digest));
                return Settled::Drafted(import, digest);
            }
            Ok(Taken::Write(import, command, then)) => (import, command, then),
            Err(unimported) => {
                self.keep(id, expiry, Receipt::Unimported(unimported.clone()));
                return Settled::Unimported(unimported);
            }
        };
        // As for a command, no receipt: the same step may come again on
        // the grounds it needs.
        if let Err(ungrounded) = self.grounded(&command, grounds) {
            return Settled::Ungrounded(ungrounded);
        }
        let Some(applied) = self.write(*command) else {
            return Settled::Exhausted;
        };
        let outcome = match &applied {
            Applied::Data(outcome) => Some(outcome),
            Applied::Split(_) | Applied::Misrouted(_) | Applied::Locked | _ => None,
        };
        self.imports.wrote(sender, import, then, outcome);
        self.touched.import(import);
        self.keep(id, expiry, Receipt::of(&applied));
        Settled::Applied(applied)
    }

    /// Applies `command` at the next version, with the tree kept to
    /// match; `None` when the shard used every version there is.
    fn write(&mut self, command: Command) -> Option<Applied> {
        let next = self.state.kv().version().get().checked_add(1)?;
        let mut keys = BTreeSet::new();
        let mut txns = BTreeSet::new();
        let mut moments = BTreeSet::new();
        let now = moment(self.receipts.now());
        let applied = self
            .state
            .apply_noting(Version::new(next), now, command, |change| match change {
                Noted::Key(key) => drop(keys.insert(key.to_vec())),
                Noted::Txn(txn) => drop(txns.insert(txn)),
                Noted::Moment(version) => drop(moments.insert(version)),
                _ => {}
            })
            .sure();
        for version in moments {
            self.touched.moment(version);
        }
        for key in &keys {
            self.touched.key(key);
            self.recut.write(key);
        }
        for txn in txns {
            self.touched.txn(txn);
        }
        Some(applied)
    }

    /// Keeps the receipt of ingress `id`, and its leaf in the tree.
    fn keep(&mut self, id: IngressId, expiry: Time, receipt: Receipt) {
        self.receipts.keep(id, expiry, receipt);
        self.touched.receipt(id);
    }

    /// The shard it holds the state of.
    #[must_use]
    pub const fn shard(&self) -> &Shard {
        self.state.shard()
    }

    /// The shard's data.
    #[must_use]
    pub const fn kv(&self) -> &KvState {
        self.state.kv()
    }

    /// The key an import's sender last asked the shard split at, while
    /// it is inside the shard's span, after its start.
    #[must_use]
    pub fn asked(&self) -> Option<&[u8]> {
        let at = self.imports.asked()?;
        self.shard().span().split_at(at).is_some().then_some(at)
    }
}

/// The start of a shard a split made.
///
/// The ledger of the shard it split from hands it on: the keys from the
/// split on, and the terms the shard it split from held once it followed
/// the listing that recorded the split.
///
/// Every member of the committee makes the same split at the same block,
/// so every member hands on the same: the new shard's replicas start
/// alike, and their first state needs no certificate of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parted {
    state: ShardState,
    terms: Terms,
}

impl Parted {
    /// The new shard holding `state`, on `terms`, as a split hands it on.
    #[must_use]
    pub const fn new(state: ShardState, terms: Terms) -> Self {
        Self { state, terms }
    }

    /// The new shard's id.
    #[must_use]
    pub const fn shard(&self) -> ShardId {
        self.state.shard().id()
    }

    /// Who vouches for the new shard from its first epoch, as the
    /// registry listed it, if it did.
    #[must_use]
    pub fn vouchers(&self) -> Option<&Vouchers> {
        self.terms.believes(self.shard())
    }

    /// Writes it framed: its terms as the first chunk, then the state in
    /// its chunks, as [`ShardState::chunks`] cuts it.
    ///
    /// # Errors
    ///
    /// When `out` fails or a key or value is too long for its prefix.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        let mut terms = Vec::new();
        self.terms.encode(&mut terms)?;
        let mut chunks = vec![terms];
        chunks.extend(self.state.chunks()?);
        out.write_all(&Framed::frame(&chunks)?)
    }

    /// Reads what [`Parted::encode`] wrote, all of `bytes`.
    ///
    /// # Errors
    ///
    /// When `bytes` hold anything else.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut chunks = Framed::read(bytes)?.chunks();
        let mut reader = Reader::new(chunks.next().ok_or(DecodeError::Truncated)?);
        let terms = Terms::decode(&mut reader)?;
        reader.finish()?;
        let state = ShardState::assemble(chunks)?;
        Ok(Self::new(state, terms))
    }
}

/// Splits `state` as `split` says, if its span is in the split's epoch,
/// with the leaves it changes in `touched` and `recut` kept to match, and returns the keys it hands on; a split
/// made already, or not of this shard, changes nothing.
fn part(
    state: &mut ShardState,
    (touched, recut): (&mut Touched, &mut Recut),
    split: &Split,
) -> Result<Option<ShardState>, Unlisted> {
    match state.split(split, Memory::default()).sure() {
        Ok((_halves, right)) => {
            for (key, _) in right.kv().all_versions().map(Sure::sure) {
                touched.key(&key);
                recut.write(&key);
            }
            Ok(Some(right))
        }
        Err(Unsplit::Locked) => Err(Unlisted::Locked),
        Err(Unsplit::Misfit(_) | _) => Ok(None),
    }
}

fn undecodable(error: DecodeError) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}

#[cfg(test)]
mod tests {
    use oleaph_shard::{Applied, ShardState};
    use oleaph_storage::Sure as _;
    use oleaph_storage::{Command, Outcome, Version, WriteBatch};

    use std::collections::BTreeMap;

    use super::super::receipts::{Lookup, Receipt, Receipts};
    use std::collections::BTreeSet;

    use oleaph_crypto::ic::{CanisterKey, Rejection, RootKey};
    use oleaph_crypto::{Broken, CanisterRoot, Chain, Delegation, Principal, Trust};

    use super::{Admit, Ledger, Settled, Writers};
    use crate::chain::block::{Block, Ingress, Nonce, Order};
    use crate::chain::block::{Forgery, SignedBatch, SignedIngress};
    use crate::chain::vote::{BlockId, Justify};
    use crate::checkpoint::Manifest;
    use crate::checkpoint::{
        Checkpoint, CheckpointCertificate, Height, Interval, Milestone, StateRoot,
    };
    use crate::core::{Annals, Record, Recovered};
    use crate::fixture::{
        DOMAIN, caller, certify, change_to, ingress, key, order, shard, vouchers,
    };
    use crate::rejection::Rejection as Refusal;
    use crate::replica::terms::{Amendment, AmendmentCertificate, Peers, Setting, Taking, Terms};
    use crate::view::Epoch;
    use crate::view::Time;
    use crate::view::{Rank, View};

    use std::num::NonZeroU64;

    use oleaph_consensus::NodeId;
    use oleaph_storage::{KvState, NamespaceId, Retention};
    use proptest::prelude::*;

    use crate::replica::certified::StateTree;

    fn encoded(state: &ShardState, receipts: &Receipts, terms: &Terms) -> Vec<u8> {
        let parts = (
            state,
            receipts,
            &super::super::imports::Imports::default(),
            terms,
            &Annals::default(),
        );
        super::super::states::encode(parts, &[], Milestone::NONE).unwrap()
    }

    fn put(key: &str, value: &str) -> Vec<u8> {
        let command = Command::Kv(WriteBatch::new().put(key, value)).encode();
        let command = command.unwrap().payload().to_vec();
        order(&ingress(1, 0, command))
    }

    #[test]
    fn decided_commands_apply_in_order_and_garbage_is_skipped() {
        let block = Block::untimed(
            View::new(1),
            Justify::Genesis,
            vec![put("a", "1"), b"garbage".to_vec(), put("a", "2")],
        );
        let mut ledger = Ledger::new(ShardState::default());
        let settled = ledger.apply(&block, &vouchers());
        assert_eq!(
            settled,
            vec![
                Settled::Applied(Applied::Data(Outcome::Committed(Version::new(1)))),
                Settled::Garbled,
                Settled::Applied(Applied::Data(Outcome::Committed(Version::new(2)))),
            ],
            "one version each"
        );
        assert_eq!(
            ledger.kv().get(b"a").sure().as_deref(),
            Some(b"2".as_slice()),
            "the later write wins"
        );
    }

    #[test]
    fn a_height_is_its_commands_and_its_time_whichever_consensus_decided_it() {
        let commands = vec![put("a", "1"), b"garbage".to_vec(), put("b", "2")];
        let block = Block::untimed(View::new(1), Justify::Genesis, commands.clone());
        let mut chained = Ledger::new(ShardState::default());
        let settled = chained.apply(&block, &vouchers());
        let mut other = Ledger::new(ShardState::default());
        let orders = commands.iter().map(Vec::as_slice);
        assert_eq!(other.advance(block.time(), orders, &vouchers()), settled);
        assert_eq!(other.height(), Height::new(1));
        assert_eq!(other.attested(), chained.attested());
        assert_eq!(other.attested(), other.afresh());
        // The next, with nothing to run, moves the ledger's time alone.
        let later = Time::new(7);
        assert_eq!(other.advance(later, [], &vouchers()), Vec::new());
        assert_eq!((other.height(), other.now()), (Height::new(2), later));
        assert_ne!(other.attested(), chained.attested());
    }

    #[test]
    fn a_batch_settles_each_ingress_as_a_command_and_is_checked_once() {
        let write = |key: &str, nonce| {
            let command = Command::Kv(WriteBatch::new().put(key, "1")).encode();
            ingress(5, nonce, command.unwrap().payload().to_vec())
        };
        let alone = write("a", 1);
        let signed = |ingresses| {
            let session = caller();
            let chain = Chain::new(session.verifying_key(), Vec::new());
            Order::Batch(SignedBatch::delegated(chain, &session, &shard(), ingresses).unwrap())
                .encode()
        };
        // Expired before the block.
        let late = ingress(0, 3, b"c".to_vec());
        let batch = signed(vec![
            write("b", 2),
            alone.clone(),
            write("b", 2),
            late,
            Ingress::new(
                Time::new(5),
                Nonce::new([4; 16]),
                alone.sender(),
                b"x".to_vec(),
            ),
        ]);
        let mut forged = batch.clone();
        if let Some(last) = forged.last_mut() {
            *last ^= 1;
        }
        let block = Block::new(
            (View::new(1), Rank::TOP),
            Justify::Genesis,
            Time::new(1),
            vec![order(&alone), batch, forged],
        );
        let mut ledger = Ledger::new(ShardState::default());
        let settled = ledger.apply(&block, &vouchers());
        let committed =
            |version| Settled::Applied(Applied::Data(Outcome::Committed(Version::new(version))));
        let repeated = |version| {
            Settled::Repeated(Receipt::of(&Applied::Data(Outcome::Committed(
                Version::new(version),
            ))))
        };
        assert_eq!(
            settled,
            vec![
                committed(1),
                Settled::Batch(vec![
                    committed(2),
                    repeated(1),
                    repeated(2),
                    Settled::Untimely,
                    Settled::Garbled,
                ]),
                Settled::Forged(Forgery::Signature),
            ],
            "each its own"
        );
        assert_eq!(
            ledger.kv().get(b"b").sure().as_deref(),
            Some(b"1".as_slice()),
            "applied"
        );
        assert_eq!(
            ledger.lookup(&write("b", 2)),
            Lookup::Settled(Receipt::of(&Applied::Data(Outcome::Committed(
                Version::new(2)
            )))),
            "a receipt each"
        );
    }

    /// Rules that let each key be claimed once, by its first claimant.
    #[derive(Debug)]
    struct Claims;

    impl crate::replica::Rules for Claims {
        fn read(
            &self,
            kv: &KvState,
            sender: Principal,
            command: &[u8],
        ) -> Result<Command, crate::replica::Disallowed> {
            if kv.get(command).sure().is_some() {
                return Err(crate::replica::Disallowed::new("already claimed"));
            }
            let owner = sender.as_bytes().to_vec();
            Ok(Command::Kv(WriteBatch::new().put(command.to_vec(), owner)))
        }
    }

    #[test]
    fn ruled_commands_apply_as_the_rules_read_them_or_not_at_all() {
        let claim = |expiry, key: &str| order(&ingress(expiry, 0, key.as_bytes().to_vec()));
        let block = Block::new(
            (View::new(1), Rank::TOP),
            Justify::Genesis,
            Time::ZERO,
            vec![claim(5, "a"), claim(6, "a"), claim(7, "b")],
        );
        let rules: std::sync::Arc<dyn crate::replica::Rules> = std::sync::Arc::new(Claims);
        let mut ledger = Ledger::new(ShardState::default()).ruled(std::sync::Arc::clone(&rules));
        assert_eq!(
            ledger.apply(&block, &vouchers()),
            vec![
                Settled::Applied(Applied::Data(Outcome::Committed(Version::new(1)))),
                Settled::Disallowed(crate::replica::Disallowed::new("already claimed")),
                Settled::Applied(Applied::Data(Outcome::Committed(Version::new(2)))),
            ],
            "the second claim of a is refused"
        );
        let owner = Principal::of(&caller().verifying_key());
        assert_eq!(
            ledger.kv().get(b"a").sure().as_deref(),
            Some(owner.as_bytes()),
            "its claimant"
        );
        assert_eq!(
            ledger.kv().get(b"b").sure().as_deref(),
            Some(owner.as_bytes()),
            "its claimant"
        );
        assert_eq!(
            ledger.lookup(&ingress(6, 0, b"a".to_vec())),
            Lookup::Settled(Receipt::Unapplied),
            "refused once, for good"
        );
        let plain = Ledger::new(ShardState::default());
        assert_ne!(
            plain,
            Ledger::new(ShardState::default()).ruled(std::sync::Arc::clone(&rules)),
            "ruled"
        );
        assert_eq!(
            Ledger::new(ShardState::default()).ruled(std::sync::Arc::clone(&rules)),
            Ledger::new(ShardState::default()).ruled(rules),
            "by the same rules"
        );
        assert_ne!(
            Ledger::new(ShardState::default()).ruled(std::sync::Arc::new(Claims)),
            Ledger::new(ShardState::default()).ruled(std::sync::Arc::new(Claims)),
            "by other rules"
        );
    }

    #[test]
    fn a_repeated_ingress_applies_once_and_a_late_one_not_at_all() {
        let command = Command::Kv(WriteBatch::new().put("a", "1")).encode();
        let bytes = command.unwrap().payload().to_vec();
        let ingress = |expiry| ingress(expiry, 1, bytes.clone());
        let twice = ingress(2);
        let first = Block::new(
            (View::new(1), Rank::TOP),
            Justify::Genesis,
            Time::new(1),
            vec![order(&twice), order(&twice), order(&ingress(0))],
        );
        let mut ledger = Ledger::new(ShardState::default());
        assert_eq!(ledger.lookup(&twice), Lookup::Pending, "not yet");
        let committed = Outcome::Committed(Version::new(1));
        assert_eq!(
            ledger.apply(&first, &vouchers()),
            vec![
                Settled::Applied(Applied::Data(committed.clone())),
                Settled::Repeated(Receipt::Data(committed.clone())),
                Settled::Untimely,
            ],
            "once, and not past its expiry"
        );
        let later = Block::new(
            (View::new(2), Rank::TOP),
            Justify::Genesis,
            Time::new(2),
            vec![order(&twice)],
        );
        assert_eq!(
            ledger.apply(&later, &vouchers()),
            vec![Settled::Repeated(Receipt::Data(committed.clone()))],
            "nor in a later block"
        );
        assert_eq!(ledger.kv().version(), Version::new(1), "one version");
        assert_eq!(
            ledger.lookup(&twice),
            Lookup::Settled(Receipt::Data(committed)),
            "its receipt"
        );
        assert_eq!(ledger.lookup(&ingress(1)), Lookup::Expired, "never");
        let garbled = crate::fixture::ingress(9, 2, b"junk".to_vec());
        let third = Block::untimed(View::new(3), Justify::Genesis, vec![order(&garbled)]);
        assert_eq!(
            ledger.apply(&third, &vouchers()),
            vec![Settled::Garbled],
            "garbled"
        );
        assert_eq!(
            ledger.lookup(&garbled),
            Lookup::Settled(Receipt::Unapplied),
            "garbled once"
        );
    }

    #[test]
    fn a_script_answers_in_its_receipt() {
        let script = oleaph_storage::Script::new().add("n", 2).get("n");
        let bytes = Command::Script(script).encode().unwrap().payload().to_vec();
        let sent = ingress(2, 1, bytes);
        let block = Block::new(
            (View::new(1), Rank::TOP),
            Justify::Genesis,
            Time::new(1),
            vec![order(&sent)],
        );
        let mut ledger = Ledger::new(ShardState::default());
        let ran = Outcome::Ran {
            at: Version::new(1),
            answers: vec![
                oleaph_storage::Answer::Integer(2),
                oleaph_storage::Answer::Value(Some(b"2".to_vec())),
            ],
        };
        assert_eq!(
            ledger.apply(&block, &vouchers()),
            vec![Settled::Applied(Applied::Data(ran.clone()))],
            "ran"
        );
        assert_eq!(
            ledger.lookup(&sent),
            Lookup::Settled(Receipt::Data(ran)),
            "its receipt holds the answers"
        );
    }

    #[test]
    fn only_a_writer_writes_and_a_forgery_leaves_no_trace() {
        let command = Command::Kv(WriteBatch::new().put("a", "1")).encode();
        let bytes = command.unwrap().payload().to_vec();
        let genuine = ingress(5, 1, bytes);
        let forged =
            Order::Command(SignedIngress::sign(&key(1), &shard(), genuine.clone())).encode();
        let block = |view, commands| {
            Block::new(
                (View::new(view), Rank::TOP),
                Justify::Genesis,
                Time::ZERO,
                commands,
            )
        };
        let mut open = Ledger::new(ShardState::default());
        assert_eq!(
            open.apply(&block(1, vec![forged]), &vouchers()),
            vec![Settled::Forged(Forgery::Sender)],
            "forged"
        );
        assert_eq!(open.lookup(&genuine), Lookup::Pending, "no trace");
        let committed = Outcome::Committed(Version::new(1));
        assert_eq!(
            open.apply(&block(2, vec![order(&genuine)]), &vouchers()),
            vec![Settled::Applied(Applied::Data(committed))],
            "the sender's own applies after"
        );
        let me = Principal::of(&caller().verifying_key());
        let others = Writers::Only(BTreeSet::from([Principal::of(&key(1).verifying_key())]));
        let mut closed = Ledger::new(ShardState::default()).writers(others);
        assert_eq!(
            closed.apply(&block(1, vec![order(&genuine)]), &vouchers()),
            vec![Settled::Forbidden(me)],
            "not a writer"
        );
        assert_eq!(closed.kv().version(), Version::ZERO, "nothing applied");
        assert_eq!(
            closed.lookup(&genuine),
            Lookup::Settled(Receipt::Forbidden),
            "its receipt"
        );
        let mine = Writers::Only(BTreeSet::from([me]));
        assert_eq!(mine.admit(me), Admit::Writer, "a writer");
        assert_eq!(Writers::default().admit(me), Admit::Writer, "anyone");
    }

    #[test]
    fn a_ledger_checks_chains_from_a_canister_with_its_trust() {
        let session = key(3);
        let canister = "rdmx6-jaaaa-aaaaa-aaadq-cai".parse().unwrap();
        let identity = CanisterKey::new(canister, vec![9; 32]).unwrap();
        let sender = Principal::self_authenticating(&identity.to_der());
        let genuine = Ingress::new(Time::new(5), Nonce::new([1; 16]), sender, b"put".to_vec());
        let root = CanisterRoot::new(
            identity,
            Delegation::new(session.verifying_key(), 10),
            b"not a signature".to_vec(),
        );
        let chain = Chain::from_canister(root, Vec::new());
        let signed = SignedIngress::delegated(chain, &session, &shard(), genuine);
        let block = Block::untimed(
            View::new(1),
            Justify::Genesis,
            vec![Order::Command(signed).encode()],
        );
        let mut untrusting = Ledger::new(ShardState::default());
        assert_eq!(
            untrusting.apply(&block, &vouchers()),
            vec![Settled::Forged(Forgery::Delegation(Broken::Untrusted))],
            "no Internet Computer"
        );
        let mut trusting =
            Ledger::new(ShardState::default()).trust(Trust::internet_computer(RootKey::mainnet()));
        assert_eq!(
            trusting.apply(&block, &vouchers()),
            vec![Settled::Forged(Forgery::Delegation(Broken::Canister(
                Rejection::Malformed
            )))],
            "checked against mainnet"
        );
    }

    #[test]
    fn receipts_survive_a_restart() {
        let mut ledger = Ledger::new(ShardState::default());
        let first = Block::untimed(View::new(1), Justify::Genesis, vec![put("a", "1")]);
        let _first = ledger.apply(&first, &vouchers());
        let snapshot = ledger.snapshot(&Annals::default()).unwrap();
        let certificate = CheckpointCertificate::new(*snapshot.checkpoint(), BTreeMap::new());
        let mut fresh = Ledger::new(ShardState::default());
        let _restarted = fresh.restart(&certificate, &ledger.encoded());
        assert_eq!(fresh, ledger, "the same receipts");
        assert_eq!(
            fresh.apply(
                &Block::untimed(View::new(2), Justify::Genesis, vec![put("a", "1")]),
                &vouchers()
            ),
            vec![Settled::Repeated(Receipt::Data(Outcome::Committed(
                Version::new(1)
            )))],
            "still applied once"
        );
    }

    /// `setting`, amending the terms of `serial`, signed by `signers`.
    fn amendment(serial: u64, setting: Setting, signers: &[u64]) -> Vec<u8> {
        let amendment = Amendment::new(serial, setting);
        let signatures: Vec<_> = signers
            .iter()
            .map(|node| amendment.endorse(&key(*node), DOMAIN, NodeId::new(*node)))
            .collect();
        AmendmentCertificate::new(amendment, signatures)
            .order()
            .unwrap()
            .encode()
    }

    #[test]
    fn an_amendment_changes_the_terms_once_and_in_turn() {
        let mut ledger = Ledger::new(ShardState::default());
        let before = ledger.attested();
        let first = amendment(0, Setting::Prove, &[1, 2, 3]);
        let block = Block::untimed(View::new(1), Justify::Genesis, vec![first.clone()]);
        assert_eq!(
            ledger.apply(&block, &vouchers()),
            vec![Settled::Amended(1)],
            "amended"
        );
        assert_eq!(ledger.terms().serial(), 1, "the next serial");
        assert_eq!(
            ledger.terms().taking(NamespaceId::DEFAULT),
            Taking::Proven(&Peers::none()),
            "proving"
        );
        assert_eq!(ledger.kv().version(), Version::new(0), "no version taken");
        assert_ne!(ledger.attested(), before, "the attested root covers them");
        assert_eq!(ledger.attested(), ledger.afresh(), "as a fresh tree");
        let again = Block::untimed(View::new(2), Justify::Genesis, vec![first]);
        assert_eq!(
            ledger.apply(&again, &vouchers()),
            vec![Settled::Refused(Refusal::OutOfTurn(1))],
            "not twice"
        );
    }

    #[test]
    fn an_amendment_needs_a_quorum_of_the_committee() {
        let mut ledger = Ledger::new(ShardState::default());
        let short = amendment(0, Setting::Prove, &[1, 2]);
        let stranger = amendment(0, Setting::Prove, &[1, 2, 5]);
        let whole = amendment(0, Setting::Prove, &[1, 2, 3]);
        let longer = Order::Amend([&whole[1..], &[0]].concat()).encode();
        let garbled = Order::Amend(vec![1, 2]).encode();
        let commands = vec![short, stranger, longer, garbled];
        let block = Block::untimed(View::new(1), Justify::Genesis, commands);
        assert_eq!(
            ledger.apply(&block, &vouchers()),
            vec![
                Settled::Refused(Refusal::Short { have: 2, need: 3 }),
                Settled::Refused(Refusal::Stranger(NodeId::new(5))),
                Settled::Garbled,
                Settled::Garbled,
            ],
            "refused"
        );
        assert_eq!(ledger.terms(), &Terms::first(), "unchanged");
    }

    #[test]
    fn terms_survive_a_restart() {
        let mut ledger = Ledger::new(ShardState::default());
        let mix = amendment(0, Setting::Mix(NamespaceId::new(3)), &[1, 2, 3]);
        let first = Block::untimed(View::new(1), Justify::Genesis, vec![mix]);
        let _first = ledger.apply(&first, &vouchers());
        let snapshot = ledger.snapshot(&Annals::default()).unwrap();
        let certificate = CheckpointCertificate::new(*snapshot.checkpoint(), BTreeMap::new());
        let mut fresh = Ledger::new(ShardState::default());
        let encoded = ledger.encoded();
        let _restarted = fresh.restart(&certificate, &encoded).unwrap();
        assert_eq!(fresh.terms(), ledger.terms(), "the same terms");
        assert_eq!(fresh.attested(), ledger.attested(), "the same root");
    }

    #[test]
    fn a_change_takes_no_version() {
        let change = Order::Change(change_to(1, &[1, 2, 3])).encode();
        let block = Block::untimed(View::new(1), Justify::Genesis, vec![change, put("a", "1")]);
        let mut ledger = Ledger::new(ShardState::default());
        assert_eq!(
            ledger.apply(&block, &vouchers()),
            vec![
                Settled::Change(Epoch::new(1)),
                Settled::Applied(Applied::Data(Outcome::Committed(Version::new(1)))),
            ],
            "the command after takes the first version"
        );
    }

    #[test]
    fn a_replay_rebuilds_the_state() {
        let first = Block::untimed(View::new(1), Justify::Genesis, vec![put("a", "1")]);
        let mut recovered = Recovered::default();
        recovered.note(Record::Block(first.clone()));
        recovered.note(Record::Committed(first.id(), View::new(1)));
        let mut ledger = Ledger::new(ShardState::default());
        let _settled = ledger.apply(&first, &vouchers());
        assert_eq!(
            Ledger::new(ShardState::default())
                .replay(&recovered, vouchers())
                .unwrap(),
            ledger,
            "the same state"
        );
    }

    #[test]
    fn a_replay_starts_from_the_kept_state() {
        let mut ledger = Ledger::new(ShardState::default());
        let prove = amendment(0, Setting::Prove, &[1, 2, 3]);
        let first = Block::untimed(View::new(1), Justify::Genesis, vec![put("a", "1"), prove]);
        let _first = ledger.apply(&first, &vouchers());
        let snapshot = ledger.snapshot(&Annals::default()).unwrap();
        let certificate = CheckpointCertificate::new(*snapshot.checkpoint(), BTreeMap::new());
        let mut recovered = Recovered::default();
        recovered.note(Record::Checkpoint(certificate));
        recovered.rest_on(ledger.encoded(), Annals::default());
        assert_eq!(
            Ledger::new(ShardState::default())
                .replay(&recovered, vouchers())
                .unwrap(),
            ledger,
            "its state, receipts, terms, height and last block"
        );
        recovered.rest_on(b"garbage".to_vec(), Annals::default());
        assert!(
            Ledger::new(ShardState::default())
                .replay(&recovered, vouchers())
                .is_err(),
            "undecodable"
        );
    }

    #[test]
    fn a_checkpoint_falls_every_interval() {
        let every = Interval::new(NonZeroU64::new(2).unwrap());
        let mut ledger = Ledger::new(ShardState::default()).every(every);
        assert!(
            ledger.checkpoint(&Annals::default()).unwrap().is_none(),
            "nothing decided"
        );
        let first = Block::untimed(View::new(1), Justify::Genesis, vec![put("a", "1")]);
        let _first = ledger.apply(&first, &vouchers());
        assert_eq!(ledger.height(), Height::new(1), "one block");
        assert!(
            ledger.checkpoint(&Annals::default()).unwrap().is_none(),
            "between"
        );
        let second = Block::untimed(View::new(2), Justify::Genesis, Vec::new());
        let _second = ledger.apply(&second, &vouchers());
        let snapshot = ledger.checkpoint(&Annals::default()).unwrap().unwrap();
        let checkpoint = snapshot.checkpoint();
        assert_eq!(checkpoint.height(), Height::new(2), "at two");
        assert_eq!(checkpoint.block(), second.id(), "after the second");
        assert_eq!(
            checkpoint.root(),
            Manifest::of_framed(&ledger.encoded()).unwrap().root(),
            "of the state"
        );
    }

    #[test]
    fn the_root_says_the_state_last_kept_before_its_height() {
        let every = Interval::new(NonZeroU64::new(2).unwrap());
        let mut ledger = Ledger::new(ShardState::default()).every(every);
        let annals = Annals::default();
        let decide = |deciding: &mut Ledger, view: u8| {
            let commands = vec![put(&view.to_string(), "1")];
            let block = Block::untimed(View::new(view.into()), Justify::Genesis, commands);
            let _settled = deciding.apply(&block, &vouchers());
            let before = deciding.attested();
            let snapshot = deciding.checkpoint(&annals).unwrap();
            // The state it keeps holds what its root says: the root
            // says nothing of that state yet.
            assert_eq!(deciding.attested(), before);
            snapshot
        };
        assert!(decide(&mut ledger, 1).is_none());
        let second = decide(&mut ledger, 2).unwrap().milestone();
        assert_eq!(second.height(), Height::new(2));
        assert_eq!(ledger.summary().kept(), Milestone::NONE);
        assert!(decide(&mut ledger, 3).is_none());
        assert_eq!(ledger.summary().kept(), second, "from the next on");
        assert_eq!(ledger.attested(), ledger.afresh());
        let fourth = decide(&mut ledger, 4).unwrap();
        assert_eq!(ledger.summary().kept(), second, "until the next after");
        assert_ne!(fourth.milestone().root(), second.root());
        // A member that takes the state at four says the same after it.
        let taken = ledger.encoded();
        // One that starts again from the state it kept says what that
        // state says, of the state kept before it.
        let resumed = Ledger::new(ShardState::default())
            .every(every)
            .resume(Height::new(4), &taken)
            .unwrap();
        assert_eq!(resumed.summary().kept(), second);
        assert_eq!(resumed.attested(), ledger.attested());
        let mut other = Ledger::new(ShardState::default()).every(every);
        let certificate = certify(*fourth.checkpoint());
        let (again, _annals) = other.restart(&certificate, &taken).unwrap();
        assert_eq!(again.milestone(), fourth.milestone());
        assert_eq!(other.attested(), ledger.attested());
        assert!(decide(&mut ledger, 5).is_none());
        assert!(decide(&mut other, 5).is_none());
        assert_eq!(other.summary().kept(), fourth.milestone());
        assert_eq!(other.attested(), ledger.attested());
        // And it reads back as it was written.
        let mut bytes = Vec::new();
        second.encode(&mut bytes).unwrap();
        let mut reader = oleaph_codec::Reader::new(&bytes);
        assert_eq!(Milestone::decode(&mut reader), Ok(second));
        assert_eq!((bytes.len(), reader.finish()), (40, Ok(())));
    }

    #[test]
    fn a_checkpoint_keeps_the_chunks_no_block_wrote() {
        let every = Interval::new(NonZeroU64::new(1).unwrap());
        let big = (0_u32..20_000).fold(WriteBatch::new(), |batch, key| {
            batch.put(key.to_be_bytes(), [9; 128])
        });
        let mut state = ShardState::default();
        let _applied = state.apply(Version::new(1), Command::Kv(big));
        let mut ledger = Ledger::new(state).every(every);
        let annals = Annals::default();
        let decide = |deciding: &mut Ledger, view: u64, commands: Vec<Vec<u8>>| {
            let block = Block::untimed(View::new(view), Justify::Genesis, commands);
            let _settled = deciding.apply(&block, &vouchers());
            let snapshot = deciding.checkpoint(&annals).unwrap().unwrap();
            assert_eq!(
                snapshot.checkpoint().root(),
                Manifest::of_framed(&deciding.encoded()).unwrap().root(),
                "as the whole state cut afresh, at {view}"
            );
            snapshot
        };
        let first = decide(&mut ledger, 1, Vec::new());
        assert!(first.fresh().len() > 3, "several chunks, all fresh");
        let second = decide(&mut ledger, 2, Vec::new());
        assert_eq!(second.fresh().len(), 2, "its own and the shard's head");
        let third = decide(&mut ledger, 3, vec![put("a", "1")]);
        assert_eq!(third.fresh().len(), 3, "and the chunk written");
        let mut restarted = ledger.clone();
        restarted.recut = super::Recut::default();
        let _fourth = decide(&mut ledger, 4, Vec::new());
        let again = decide(&mut restarted, 4, Vec::new());
        assert_eq!(again.fresh().len(), first.fresh().len(), "all afresh");
    }

    #[test]
    fn a_restart_moves_only_forward() {
        let mut theirs = ShardState::default();
        let _applied = theirs.apply(
            Version::new(1),
            Command::Kv(WriteBatch::new().put("t", "1")),
        );
        let encoded = encoded(&theirs, &Receipts::default(), &Terms::first());
        let at = |height| {
            let checkpoint = Checkpoint::new(
                Height::new(height),
                BlockId::new([4; 32]),
                View::new(height),
                StateRoot::new([0; 32]),
            );
            CheckpointCertificate::new(checkpoint, BTreeMap::new())
        };
        let mut ledger = Ledger::new(ShardState::default());
        let first = Block::untimed(View::new(1), Justify::Genesis, vec![put("a", "1")]);
        let _first = ledger.apply(&first, &vouchers());
        let before = ledger.clone();
        for height in [0, 1] {
            assert!(ledger.restart(&at(height), &encoded).is_err(), "{height}");
            assert_eq!(ledger, before, "as it was");
        }
        assert!(ledger.restart(&at(3), b"garbage").is_err(), "undecodable");
        assert_eq!(ledger, before, "as it was");
        let (snapshot, annals) = ledger.restart(&at(3), &encoded).unwrap();
        assert_eq!(annals, Annals::default(), "the turns it holds");
        assert_eq!(
            snapshot.checkpoint().height(),
            Height::new(3),
            "at its height"
        );
        assert_eq!(ledger.height(), Height::new(3), "moved on");
        assert_eq!(
            ledger.kv().get(b"t").sure().as_deref(),
            Some(b"1".as_slice()),
            "their state"
        );
    }

    /// Writes to keys, each a put or a removal.
    type Writes = Vec<(u8, Option<u8>)>;

    /// A step of [`the_tree_follows_the_state`]: a block some time after
    /// the last, of writes to keys `0` to `3`, each a put or a removal.
    fn blocks() -> impl Strategy<Value = Vec<(u64, Writes)>> {
        let writes = proptest::collection::vec((0..4_u8, proptest::option::of(any::<u8>())), 0..4);
        proptest::collection::vec((0..4_u64, writes), 1..16)
    }

    proptest! {
        /// After every block, the tree the ledger kept up to date as keys
        /// were written and forgotten, and receipts kept and forgotten,
        /// is the tree of what it holds.
        #[test]
        fn the_tree_follows_the_state(steps in blocks()) {
            let retention = Retention::new(NonZeroU64::new(2).unwrap());
            let mut ledger = Ledger::new(ShardState::new(shard(), KvState::new(retention)));
            let minutes = 60_000_000_000_u64;
            let mut time = 0_u64;
            for (view, (gap, writes)) in (1..).zip(steps) {
                time = time.checked_add(gap.checked_mul(2 * minutes).unwrap()).unwrap();
                let commands = writes
                    .iter()
                    .zip(0..)
                    .map(|((key, value), nonce)| {
                        let batch = value.map_or_else(
                            || WriteBatch::new().delete([*key]),
                            |value| WriteBatch::new().put([*key], [value]),
                        );
                        let command = Command::Kv(batch).encode().unwrap().payload().to_vec();
                        let nonce = u8::try_from(view % 200).unwrap() ^ nonce;
                        order(&ingress(time.checked_add(minutes).unwrap(), nonce, command))
                    })
                    .collect();
                let block = Block::new((View::new(view), Rank::TOP), Justify::Genesis, Time::new(time), commands);
                let _settled = ledger.apply(&block, &vouchers());
                prop_assert_eq!(
                    ledger.tree.attested(&ledger.summary()),
                    StateTree::of(ledger.kv(), &ledger.receipts, &ledger.imports).attested(&ledger.summary())
                );
            }
        }
    }
}
