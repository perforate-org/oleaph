//! The shard state the decided blocks make.

use oleaph_storage::Sure as _;
use std::collections::BTreeSet;
use std::io;
use std::mem;
use std::sync::Arc;

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::NodeId;
use oleaph_crypto::{Principal, Trust};

use oleaph_shard::{
    Applied, FieldedShard, Mark, Reading, Shard, ShardId, ShardState, Split, Unsplit,
};
use oleaph_storage::{
    Command, Deadline, Decision, Fielded, FieldedState, KvState, NamespaceId, Noted, OutcallId,
    Outcome, PartDigest, Request, TxnId, Version,
};

use oleaph_crypto::merkle::Digest;
use oleaph_storage::{End, Span};

use super::annals::Annals;
use super::certified::{Claim, Outline, Proof, StateTree, Summary, Touched};
use super::fault::{Fault, Faulty as _, Undone};
use super::imports::{ImportId, ImportStep, Imports, Taken, Unimported, moment};
use super::listing::{self, Directing, Directory, Listed, Parted, Unlisted};
use super::pieces::{Piece, Recut};
use super::receipts::{Admission, Lookup, Receipt, Receipts};
use super::rules::apps::{self, Apps, Brought, Letter, Posted, Spent, Turn};
use super::rules::grounds::{self, Grounds, Ungrounded};
use super::rules::{Asker, Commands, Credence, Disallowed, Rules, Unread};
use super::states::{Snapshot, decode, leading};
use super::terms::{AmendmentCertificate, Terms};
use crate::checkpoint::{Height, Interval, Milestone};
use crate::committee::{Committee, Endorsement, Passing, Vouchers};
use crate::order::Order;
use crate::order::{Forgery, Ingress, IngressId, SignedBatch, SignedIngress};
use crate::rejection::Rejection;
use crate::view::Epoch;
use crate::view::Time;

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
    /// One member's answer to a request an app made of the web, which
    /// counts from now on: it takes no version.
    Answered,
    /// A proof from another shard that brought a message to an app or the
    /// reply to one.
    Carried,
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
/// [`Milestone`], which the ledgers after it say it kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ledger {
    state: FieldedShard,
    /// What became of the ingress that applied lately.
    receipts: Receipts,
    /// The imports open into the shard, and what they staged.
    imports: Imports,
    /// What it keeps for the apps the shard has installed, beside their
    /// keys.
    apps: Apps,
    /// The tree over the keys and receipts, which names the state after
    /// every block.
    tree: StateTree,
    /// How many blocks it applied.
    height: Height,
    interval: Interval,
    writers: Writers,
    trust: Trust,
    /// Its namespace's name, if its charter gives it one.
    name: Option<Arc<str>>,
    terms: Terms,
    commands: Commands,
    directing: Directing,
    origin: Origin,
    /// The chunks of keys at its last checkpoint, and the keys written
    /// since.
    recut: Recut,
    /// The leaves of the tree the blocks applied since it last named its
    /// state changed: empty but between [`Ledger::pass`] and
    /// [`Ledger::name`].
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
        let tree = StateTree::of(&state, (&Receipts::new(), &Imports::default()), []).sure();
        Self::over(state.into_medium(), tree)
    }

    /// The state `state`, over which `tree` is, as [`Ledger::new`] says.
    fn over(state: FieldedShard, tree: StateTree) -> Self {
        Self {
            tree,
            state,
            receipts: Receipts::new(),
            imports: Imports::default(),
            apps: Apps::default(),
            height: Height::ZERO,
            interval: Interval::DEFAULT,
            writers: Writers::Anyone,
            trust: Trust::keys_only(),
            name: None,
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
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub fn born(parted: Parted) -> Result<Self, Fault> {
        let (state, apps, terms) = parted.into_parts();
        let nothing = (&Receipts::new(), &Imports::default());
        let tree = StateTree::of(&state, nothing, apps.all_came_to())?;
        Ok(Self {
            origin: Origin::Parted,
            apps,
            ..Self::over(state, tree).on(terms)
        })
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

    /// The same ledger, of the namespace called `name`: a call that carries
    /// a request its caller signed counts only if the request names it.
    /// Every replica of the shard must take the same, before it replays.
    #[must_use]
    pub fn named(self, name: &str) -> Self {
        Self {
            name: Some(name.into()),
            ..self
        }
    }

    /// What it checks callers' chains with.
    pub(crate) const fn trusted(&self) -> &Trust {
        &self.trust
    }

    /// Whom it believes about who made a call.
    pub(crate) fn credence(&self) -> Credence<'_> {
        Credence::new(&self.trust, self.name.as_deref())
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

    /// This ledger, of the state before any height, moved on to the
    /// state it kept at `height`, framed as `encoded`.
    ///
    /// # Errors
    ///
    /// When the kept state does not decode, or a key cannot be read.
    pub(crate) fn resume(self, height: Height, encoded: &[u8]) -> io::Result<Self> {
        let ((state, receipts, imports, apps, terms, _annals), kept) =
            decode(encoded).map_err(undecodable)?;
        let held = Snapshot::framed(height, encoded).map_err(undecodable)?;
        Ok(Self {
            tree: StateTree::of(&state, (&receipts, &imports), apps.all_came_to())
                .map_err(Fault::from)?,
            state,
            receipts,
            imports,
            apps,
            terms,
            height,
            origin: self.origin.taken(),
            kept,
            keeping: Some(held.milestone()),
            ..self
        })
    }

    /// Applies `decided`, the commands of the height after the last one
    /// applied, as [`Ledger::advance`] does.
    #[cfg(test)]
    pub(crate) fn apply(
        &mut self,
        decided: &crate::fixture::Tick,
        vouchers: &Vouchers,
    ) -> Vec<Settled> {
        self.advance(decided.time(), decided.commands(), vouchers)
            .unwrap()
    }

    /// Applies `commands`, those of the height decided after the last one
    /// applied, at the ledger's time there, `time`, by the committee and
    /// in the domain of `vouchers`, and returns what became of each:
    /// what a height is to the ledger, whichever consensus decided it.
    ///
    /// # Errors
    ///
    /// When a key cannot be read or kept: the ledger is then of no use.
    pub fn advance<'a>(
        &mut self,
        time: Time,
        commands: impl IntoIterator<Item = &'a [u8]>,
        vouchers: &Vouchers,
    ) -> Result<Vec<Settled>, Fault> {
        let settled = self.pass(time, commands, vouchers)?;
        self.name()?;
        Ok(settled)
    }

    /// As [`Ledger::advance`], but leaves the state without a name: its
    /// attested root and its proofs are of the state it last named, until
    /// [`Ledger::name`]. What several heights change of the tree is
    /// brought up to date once for them all.
    ///
    /// # Errors
    ///
    /// As [`Ledger::advance`].
    pub(crate) fn pass<'a>(
        &mut self,
        time: Time,
        commands: impl IntoIterator<Item = &'a [u8]>,
        vouchers: &Vouchers,
    ) -> Result<Vec<Settled>, Fault> {
        self.height = self.height.next().unwrap_or(self.height);
        self.kept = self.keeping.take().unwrap_or(self.kept);
        let touched = &mut self.touched;
        self.receipts.advance(time, |page| touched.page(page));
        for forgotten in self.apps.advance(self.state.kv(), self.receipts.now()) {
            self.touched.taken(forgotten, None);
        }
        let mut dropped = Vec::new();
        let held = (self.state.shard(), self.state.kv());
        let aborts = self
            .imports
            .advance(self.receipts.now(), held, |id| dropped.push(id));
        // What the primary held ready past its deadline, it aborts.
        for abort in aborts {
            let _aborted: Option<Applied> = self.write(Command::Decide(abort))?;
        }
        for id in dropped {
            self.touched.import(id);
        }
        // Before the commands, so that they leave it fuel; and after, for
        // what they asked for or answered.
        self.run_errands(vouchers.committee())?;
        let settled = commands
            .into_iter()
            .map(|command| self.settle(command, time, vouchers))
            .collect::<Result<_, _>>()?;
        self.run_errands(vouchers.committee())?;
        Ok(settled)
    }

    /// Names the state at the height it reached: brings the tree up to
    /// date with it, and keeps that tree to prove reads against.
    ///
    /// # Errors
    ///
    /// As [`Ledger::advance`].
    pub(crate) fn name(&mut self) -> Result<(), Fault> {
        self.tree.update(
            mem::take(&mut self.touched),
            &self.state,
            (&self.receipts, &self.imports),
        )?;
        self.tree.seal(self.height, self.summary());
        Ok(())
    }

    /// Does what the shard's apps asked for, as far as `committee` can
    /// now.
    fn run_errands(&mut self, committee: &Committee) -> Result<(), Fault> {
        let now = moment(self.receipts.now());
        let state = (self.state.shard(), &self.terms, self.state.kv());
        let errands = self.apps.errands(state, committee, now);
        errands.run(|command| {
            if self.apps.rests() {
                return Err(Spent.into());
            }
            let applied = self.write(command).map_err(Undone::Fault)?;
            applied.ok_or_else(|| Spent.into())
        })
    }

    /// What the shard's apps published at the height it applied last, in
    /// order, unless it was taken: the member's node hands it out.
    pub(crate) fn take_posted(&mut self) -> Vec<Posted> {
        self.apps.take_posted()
    }

    /// The first moment `committee` has something the shard's apps asked
    /// for to do at.
    pub(crate) fn errand(&self, committee: &Committee) -> Option<Deadline> {
        self.apps.errand(self.standing(), committee)
    }

    /// The shard, its terms and its keys: what its apps ask on.
    const fn standing(&self) -> (&Shard, &Terms, &FieldedState) {
        (self.state.shard(), &self.terms, self.state.kv())
    }

    /// The messages the shard's apps sent to keys of other shards, for
    /// `member` of `committee` to carry.
    pub(crate) fn letters(&self, member: NodeId, committee: &Committee) -> Vec<Letter> {
        Apps::letters(self.standing(), (member, committee))
    }

    /// Why a height that held `carried` now would take nothing from it, if
    /// it would not.
    pub(crate) fn takes(&self, carried: &[u8]) -> Result<(), Disallowed> {
        self.apps.brought(self.standing(), carried).map(drop)
    }

    /// The requests to the web `member` of `committee` is to send for the
    /// shard's apps, and when.
    pub(crate) fn requests(
        &self,
        member: NodeId,
        committee: &Committee,
    ) -> Vec<(OutcallId, Request, Turn)> {
        self.apps.requests(self.state.kv(), (member, committee))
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

    /// As [`Ledger::snapshot`], with where the consensus starts again.
    fn cut(&mut self, annals: &Annals, start: &[u8]) -> io::Result<Snapshot> {
        let own = (
            &mut self.receipts,
            &self.imports,
            &mut self.apps,
            &self.terms,
            annals,
        );
        let mut pieces = leading(own, start, self.kept)?;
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
            let after = after.map(|key| Mark::Key(key.to_vec()));
            // The chunk of keys after `after`: past the head, and none
            // once the graph's pages begin.
            match state
                .chunks_after(after.as_ref())
                .find(|chunk| !matches!(chunk, Ok((_, None))))
                .transpose()?
            {
                Some((bytes, Some(Mark::Key(last)))) => Ok(Some((bytes, last))),
                Some((_, Some(Mark::Pages(_) | _) | None)) | None => Ok(None),
            }
        })?);
        // What comes after the last key, the graph's pages, is cut afresh
        // each time; the head, when there are no keys, went before.
        let end = self.recut.end().map(|key| Mark::Key(key.to_vec()));
        for chunk in state.chunks_after(end.as_ref()) {
            if let (bytes, Some(_)) = chunk? {
                pieces.push(Piece::fresh(bytes));
            }
        }
        let snapshot = Snapshot::of(self.height, pieces);
        self.keeping = Some(snapshot.milestone());
        Ok(snapshot)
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
        let named = Snapshot::framed(state.height(), encoded).map_err(undecodable)?;
        if named.milestone() != state {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "the state is not the one named",
            ));
        }
        let height = state.height();
        if height <= self.height {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the state is no further than the ledger's",
            ));
        }
        let ((shard, receipts, imports, apps, terms, _annals), kept) =
            decode(encoded).map_err(undecodable)?;
        let held = (&receipts, &imports);
        self.tree = StateTree::of(&shard, held, apps.all_came_to()).map_err(Fault::from)?;
        self.kept = kept;
        self.keeping = Some(named.milestone());
        self.state = shard;
        self.receipts = receipts;
        self.imports = imports;
        self.apps = apps;
        self.terms = terms;
        self.height = height;
        self.origin = self.origin.taken();
        self.recut = Recut::default();
        Ok(named)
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

    /// What it keeps for its apps.
    #[cfg(test)]
    pub(super) const fn apps(&self) -> &Apps {
        &self.apps
    }

    /// The state it holds, its keys and its graph.
    #[cfg(test)]
    pub(crate) const fn state(&self) -> &FieldedShard {
        &self.state
    }

    /// The attested root of a tree made afresh from what it holds, which
    /// the tree it keeps as it applies must match.
    #[cfg(test)]
    pub(crate) fn afresh(&self) -> Digest {
        let held = (&self.receipts, &self.imports);
        let tree = StateTree::of(&self.state, held, self.apps.all_came_to());
        tree.unwrap().attested(&self.summary())
    }

    /// As [`Ledger::afresh`], as if no import were open.
    #[cfg(test)]
    pub(crate) fn afresh_without_imports(&self) -> Digest {
        let held = (&self.receipts, &Imports::default());
        let tree = StateTree::of(&self.state, held, self.apps.all_came_to());
        tree.unwrap().attested(&self.summary())
    }

    /// As [`Ledger::afresh`], as if the shard held no graph.
    #[cfg(test)]
    pub(crate) fn afresh_without_graph(&self) -> Digest {
        let bare = FieldedShard::new(self.state.shard().clone(), self.state.kv().clone());
        let held = (&self.receipts, &self.imports);
        let tree = StateTree::of(&bare, held, self.apps.all_came_to());
        tree.unwrap().attested(&self.summary())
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
            &self.apps,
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
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub fn prove_keys(&self, span: &Span) -> Result<Proof, Fault> {
        self.prove_keys_at(span, self.state.kv().version())
    }

    /// A proof of what the shard held in `span` at version `at`, against
    /// [`Ledger::attested`].
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub fn prove_keys_at(&self, span: &Span, at: Version) -> Result<Proof, Fault> {
        let kv = self.state.kv();
        Ok(self.tree.prove_keys(self.summary(), kv, span, at)?)
    }

    /// A proof of what became of ingress `id`, which expires at
    /// `expiry`, against [`Ledger::attested`].
    #[must_use]
    pub fn prove_receipt(&self, id: IngressId, expiry: Time) -> Proof {
        self.tree
            .prove_receipt(self.summary(), &self.receipts, (id, expiry))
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
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub fn prove(&self, claim: &Claim) -> Result<Proof, Fault> {
        Ok(match claim {
            Claim::Keys(span) => self.prove_keys(span)?,
            Claim::KeysAt(span, at) => self.prove_keys_at(span, *at)?,
            Claim::Receipt(id, expiry) => self.prove_receipt(*id, *expiry),
            Claim::Txn(id) => self.prove_txn(*id),
            Claim::Sent(id) => self.tree.prove_sent(self.summary(), self.state.kv(), *id),
            Claim::Taken(id) => {
                let came = self.apps.came_to(*id);
                self.tree
                    .prove_taken(self.summary(), (*id, came.as_deref()))
            }
            Claim::Graph(read) => self
                .tree
                .prove_graph(self.summary(), self.state.graph(), read),
            Claim::State => self.prove_keys(&self.first_key())?,
        })
    }

    /// The first key its shard holds, alone.
    fn first_key(&self) -> Span {
        let start = self.shard().start();
        Span::new(start, End::Before([start, &[0]].concat())).unwrap_or(Span::FULL)
    }

    /// [`Ledger::prove`] against the state it reached at `height`, one
    /// of the last few it applied: unless `claim` is of a receipt or the
    /// graph, the ledger no longer keeps that state, or the transaction or
    /// the message came further since.
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub fn prove_back(&self, height: Height, claim: &Claim) -> Result<Option<Proof>, Fault> {
        if height == self.height {
            return self.prove(claim).map(Some);
        }
        let kv = self.state.kv();
        Ok(match claim {
            Claim::Keys(span) => self.tree.prove_keys_back(height, kv, span, None)?,
            Claim::KeysAt(span, at) => self.tree.prove_keys_back(height, kv, span, Some(*at))?,
            Claim::State => {
                let first = self.first_key();
                self.tree.prove_keys_back(height, kv, &first, None)?
            }
            Claim::Txn(id) => self.tree.prove_txn_back(height, kv, *id),
            Claim::Sent(id) => self.tree.prove_sent_back(height, kv, *id),
            Claim::Taken(id) => {
                let came = (*id, self.apps.came_to(*id));
                self.tree.prove_taken_back(height, came)
            }
            Claim::Receipt(..) | Claim::Graph(_) => None,
        })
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
    fn list(&mut self, listed: &Listed) -> Result<(u64, Vec<Parted>), Undone<Unlisted>> {
        let directory = self.directing.directory().ok_or(Unlisted::Unfollowed)?;
        let listing = listing::check(&self.terms, self.state.shard().id(), listed, directory)?;
        let Self {
            state,
            touched,
            terms,
            imports,
            apps,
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
                return Err(Unlisted::Importing.into());
            }
            part(state, (touched, recut), split).map(|made| {
                parted.extend(made.map(|right| Parted::new(right, born).with(apps.split_off())));
            })
        })?;
        Ok((version, parted))
    }

    /// What becomes of `command`, in a block made at `time` by the
    /// committee of `vouchers`. A change it takes as made: only the core
    /// knows whether the committee made it.
    ///
    /// # Errors
    ///
    /// As [`Ledger::advance`], as for all that applies a command.
    fn settle(&mut self, order: &[u8], time: Time, vouchers: &Vouchers) -> Result<Settled, Fault> {
        // Grounds that do not decode ground nothing.
        let grounded = |grounds: &[u8]| Grounds::decode(grounds).unwrap_or_default();
        let (signed, grounds) = match Order::decode(order) {
            Ok(Order::Command(signed)) => (signed, Grounds::default()),
            Ok(Order::Grounded(signed, grounds)) => (signed, grounded(&grounds)),
            Ok(Order::Import(signed, grounds)) => {
                return self.admit(signed, time).map_or_else(
                    |settled| Ok(*settled),
                    |ingress| self.import(&ingress, &grounded(&grounds)),
                );
            }
            Ok(Order::Batch(batch)) => return self.settle_batch(batch, time),
            Ok(Order::Change(change)) => return Ok(Settled::Change(change.epoch())),
            Ok(Order::Endorse(..) | Order::Reshape(..)) => return Ok(Settled::Endorsed),
            Ok(Order::Answer(answer, by)) => return Ok(self.answered(&answer, &by, vouchers)),
            Ok(Order::Carry(carried)) => return self.carry(&carried),
            Ok(Order::Amend(bytes)) => {
                let mut reader = Reader::new(&bytes);
                let Ok(certificate) = AmendmentCertificate::decode(&mut reader)
                    .and_then(|certificate| reader.finish().map(|()| certificate))
                else {
                    return Ok(Settled::Garbled);
                };
                let amended = self.terms.amend(&certificate, vouchers);
                return Ok(amended.map_or_else(Settled::Refused, Settled::Amended));
            }
            Ok(Order::List(bytes)) => {
                let Ok(listed) = Listed::decode(&bytes) else {
                    return Ok(Settled::Garbled);
                };
                let taken = Undone::apart(self.list(&listed))?;
                return Ok(taken.map_or_else(Settled::Unlisted, |(version, parted)| {
                    Settled::Listed(version, parted)
                }));
            }
            Err(_) => return Ok(Settled::Garbled),
        };
        self.admit(signed, time)
            .and_then(|ingress| self.written(ingress))
            .map_or_else(
                |settled| Ok(*settled),
                |ingress| self.command(ingress, &grounds),
            )
    }

    /// What becomes of each ingress of `batch`, in a block made at `time`,
    /// as of a command each: its signature is checked once for them all,
    /// and a forgery forges them all.
    fn settle_batch(&mut self, batch: SignedBatch, time: Time) -> Result<Settled, Fault> {
        let ingresses = match batch.verified(self.state.shard(), time, &self.trust) {
            Ok(ingresses) => ingresses,
            Err(forgery) => return Ok(Settled::Forged(forgery)),
        };
        let settled = ingresses.into_iter().map(|ingress| {
            self.fresh(ingress)
                .and_then(|ingress| self.written(ingress))
                .map_or_else(
                    |settled| Ok(*settled),
                    |ingress| self.command(ingress, &Grounds::default()),
                )
        });
        settled.collect::<Result<_, _>>().map(Settled::Batch)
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
    /// whose deadline passed, or it is a controller's change to what is
    /// installed; or what became of it. An import needs no
    /// writer: its feeds let its operator in.
    fn written(&mut self, ingress: Ingress) -> Result<Ingress, Box<Settled>> {
        let forbidden = self.writers.admit(ingress.sender()) == Admit::Forbidden;
        if forbidden && !self.resolves(&ingress) && !self.installs(&ingress) {
            self.keep(ingress.id(), ingress.expiry(), &Receipt::Forbidden);
            return Err(Box::new(Settled::Forbidden(ingress.sender())));
        }
        Ok(ingress)
    }

    /// Whether `ingress` is a change to what the shard has installed, by
    /// one of its controllers, who need not write its data.
    fn installs(&self, ingress: &Ingress) -> bool {
        self.terms.controls(ingress.sender())
            && matches!(Command::decode(ingress.command()), Ok(Command::Install(_)))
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
            here.namespace() == primary.namespace() && here.keys().contains(primary.key());
        let now = moment(self.receipts.now());
        let expired = kv
            .prepared(decide.id())
            .is_some_and(|prepared| prepared.deadline().has_passed(now));
        let decided = kv.decided(decide.id()).is_some();
        decide.decision() == Decision::Abort && at_primary && (expired || decided)
    }

    /// What becomes of the command `ingress` carries, with `grounds`.
    fn command(&mut self, ingress: Ingress, grounds: &Grounds) -> Result<Settled, Fault> {
        let (id, expiry, sender) = (ingress.id(), ingress.expiry(), ingress.sender());
        let signed = (Asker::of(sender, &self.terms), moment(self.receipts.now()));
        let seen = (self.state.kv(), self.passing(), self.credence());
        let command = match self.commands.read(seen, signed, ingress.into_command()) {
            Ok(command) => command,
            Err(Unread::Garbled) => {
                self.keep(id, expiry, &Receipt::Unapplied);
                return Ok(Settled::Garbled);
            }
            Err(Unread::Fault(fault)) => return Err(fault),
            Err(Unread::Disallowed(disallowed)) => {
                self.keep(id, expiry, &Receipt::Unapplied);
                return Ok(Settled::Disallowed(disallowed));
            }
        };
        if let Err(ungrounded) = self.grounded(&command, grounds) {
            return Ok(Settled::Ungrounded(ungrounded));
        }
        let installs = matches!(command, Command::Install(_));
        let whole = match self.apps.read(command, self.receipts.now()) {
            Ok(command) => command,
            Err(disallowed) => {
                self.keep(id, expiry, &Receipt::Unapplied);
                return Ok(Settled::Disallowed(disallowed));
            }
        };
        let applied = if let Some(abort) = self.apps.holds_back(&whole) {
            Applied::Data(Outcome::Aborted(abort))
        } else if let Some(applied) = self.write(whole)? {
            applied
        } else {
            return Ok(Settled::Exhausted);
        };
        if installs {
            self.apps.installed(self.state.kv());
        }
        self.keep(id, expiry, &Receipt::of(&applied));
        Ok(Settled::Applied(applied))
    }

    /// What becomes of `answer`, which a member of the committee of
    /// `vouchers` gives to a request of an app, if `by` signs it.
    fn answered(&mut self, answer: &[u8], by: &Endorsement, vouchers: &Vouchers) -> Settled {
        let statement = apps::statement(answer, vouchers.domain());
        let member = by.signer();
        let signed = vouchers.committee();
        if let Err(rejection) = signed.check(member, &statement, by.signature()) {
            return Settled::Refused(rejection);
        }
        let on = (self.state.kv(), moment(self.receipts.now()));
        self.apps
            .answered(on, member, answer)
            .map_or_else(Settled::Disallowed, |()| Settled::Answered)
    }

    /// What becomes of `carried`, a proof from another shard: a message for
    /// an app here, or the reply to one an app here sent.
    fn carry(&mut self, carried: &[u8]) -> Result<Settled, Fault> {
        let brought = match self.apps.brought(self.standing(), carried) {
            Ok(brought) => brought,
            Err(disallowed) => return Ok(Settled::Disallowed(disallowed)),
        };
        if self.apps.rests() {
            return Ok(Settled::Disallowed(Disallowed::new(
                "the height has no fuel left for it",
            )));
        }
        let now = moment(self.receipts.now());
        let (incoming, applied) = match brought {
            Brought::Known => return Ok(Settled::Carried),
            Brought::Reply(reply) => {
                let told = self.write(Command::Outcalled(reply))?;
                return Ok(told.map_or(Settled::Exhausted, |_| Settled::Carried));
            }
            Brought::Stray(incoming) => (incoming, None),
            Brought::Message(incoming, call) => {
                let Some(applied) = self.write(Command::Call(*call))? else {
                    return Ok(Settled::Exhausted);
                };
                (incoming, Some(applied))
            }
        };
        let message = incoming.message();
        if self.apps.came(incoming, applied, now) {
            self.touched.taken(message, self.apps.came_to(message));
            Ok(Settled::Carried)
        } else {
            let held = Disallowed::new("a transaction holds its keys");
            Ok(Settled::Disallowed(held))
        }
    }

    /// What it may hand over to another shard now, or take: nothing while an
    /// import is open, whose span could go.
    fn passing(&self) -> Option<Passing<'_>> {
        if !self.imports.is_empty() {
            return None;
        }
        let now = moment(self.receipts.now());
        self.terms.passing(self.state.shard(), now)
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
    fn import(&mut self, ingress: &Ingress, grounds: &Grounds) -> Result<Settled, Fault> {
        let (id, expiry, sender) = (ingress.id(), ingress.expiry(), ingress.sender());
        let Ok(step) = ImportStep::decode(ingress.command()) else {
            self.keep(id, expiry, &Receipt::Unapplied);
            return Ok(Settled::Garbled);
        };
        let taken = match self.commands {
            Commands::KeyValue => {
                let shard = (self.state.shard(), self.state.kv(), &self.terms);
                Undone::apart(self.imports.take(sender, step, shard, self.receipts.now()))?
            }
            Commands::Ruled(_) => Err(Unimported::Ruled),
        };
        let (import, command, then) = match taken {
            Ok(Taken::Kept(import)) => {
                self.touched.import(import);
                self.keep(id, expiry, &Receipt::Imported);
                return Ok(Settled::Imported(import));
            }
            Ok(Taken::Asked(at)) => {
                self.keep(id, expiry, &Receipt::Imported);
                return Ok(Settled::Asked(at));
            }
            Ok(Taken::Drafted(import, digest)) => {
                self.touched.import(import);
                self.keep(id, expiry, &Receipt::Drafted(digest));
                return Ok(Settled::Drafted(import, digest));
            }
            Ok(Taken::Write(import, command, then)) => (import, command, then),
            Err(unimported) => {
                self.keep(id, expiry, &Receipt::Unimported(unimported.clone()));
                return Ok(Settled::Unimported(unimported));
            }
        };
        // As for a command, no receipt: the same step may come again on
        // the grounds it needs.
        if let Err(ungrounded) = self.grounded(&command, grounds) {
            return Ok(Settled::Ungrounded(ungrounded));
        }
        let Some(applied) = self.write(*command)? else {
            return Ok(Settled::Exhausted);
        };
        let outcome = match &applied {
            Applied::Data(outcome) => Some(outcome),
            Applied::Split(_) | Applied::Misrouted(_) | Applied::Locked | _ => None,
        };
        self.imports.wrote(sender, import, then, outcome);
        self.touched.import(import);
        self.keep(id, expiry, &Receipt::of(&applied));
        Ok(Settled::Applied(applied))
    }

    /// Applies `command` at the next version, with the tree kept to
    /// match; `None` when the shard used every version there is.
    ///
    /// # Errors
    ///
    /// As [`Ledger::advance`].
    fn write(&mut self, command: Command) -> Result<Option<Applied>, Fault> {
        let Some(next) = self.state.kv().version().get().checked_add(1) else {
            return Ok(None);
        };
        let Self {
            touched,
            recut,
            apps,
            height,
            ..
        } = self;
        let mut burned = 0_u64;
        let now = moment(self.receipts.now());
        let applied = self
            .state
            .apply_noting(Version::new(next), now, command, |change| match change {
                Noted::Key(key, versions) => {
                    touched.key(key, versions);
                    recut.write(key);
                }
                Noted::Txn(txn) => touched.txn(txn),
                Noted::Moment(version) => touched.moment(version),
                Noted::Partition(vgp) => touched.partition(vgp),
                Noted::Burned(fuel) => burned = burned.saturating_add(fuel),
                Noted::Published(app, published) => apps.publish(*height, app, published),
                // Keys that change hands keep their versions here.
                Noted::Handed(_) | _ => {}
            })?;
        self.apps.burn(burned);
        Ok(Some(applied))
    }

    /// Keeps the receipt of ingress `id`, and its page's leaf in the
    /// tree.
    fn keep(&mut self, id: IngressId, expiry: Time, receipt: &Receipt) {
        let page = self.receipts.keep(id, expiry, receipt);
        self.touched.page(page);
    }

    /// The shard it holds the state of.
    #[must_use]
    pub const fn shard(&self) -> &Shard {
        self.state.shard()
    }

    /// The shard's data.
    #[must_use]
    pub const fn kv(&self) -> &FieldedState {
        self.state.kv()
    }

    /// What a read sees of the shard's state, its keys and its graph.
    #[must_use]
    pub fn reading(&self) -> Reading<'_, Fielded> {
        Reading::from(&self.state)
    }

    /// The key an import's sender last asked the shard split at, while
    /// it is inside the shard's span, after its start.
    #[must_use]
    pub fn asked(&self) -> Option<&[u8]> {
        let at = self.imports.asked()?;
        self.shard().keys().split_at(at).is_some().then_some(at)
    }
}

/// Splits `state` as `split` says, if its span is in the split's epoch,
/// with the leaves it changes in `touched` and `recut` kept to match, and returns the keys it hands on; a split
/// made already, or not of this shard, changes nothing.
fn part(
    state: &mut FieldedShard,
    (touched, recut): (&mut Touched, &mut Recut),
    split: &Split,
) -> Result<Option<FieldedShard>, Undone<Unlisted>> {
    match state.split(split, Fielded::default()).faulty()? {
        Ok((_halves, right)) => {
            for record in right.kv().all_versions() {
                let (key, _) = record.faulty()?;
                touched.key(&key, None);
                recut.write(&key);
            }
            // The partitions the right half took are gone from this one.
            for vgp in right.graph().held() {
                touched.partition(vgp);
            }
            Ok(Some(right))
        }
        Err(Unsplit::Locked) => Err(Unlisted::Locked.into()),
        Err(Unsplit::Misfit(_) | _) => Ok(None),
    }
}

fn undecodable(error: DecodeError) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}

#[cfg(test)]
mod tests {
    use crate::replica::fault::Faulty as _;
    use oleaph_shard::{Applied, ShardState};
    use oleaph_storage::{Command, Outcome, Version, WriteBatch};

    use super::super::receipts::{Lookup, Receipt};
    use std::collections::BTreeSet;

    use oleaph_crypto::ic::{CanisterKey, Rejection, RootKey};
    use oleaph_crypto::{Broken, CanisterRoot, Chain, Delegation, Principal, Trust};

    use super::{Admit, Ledger, Settled, Writers};
    use crate::order::{Forgery, SignedBatch, SignedIngress};
    use crate::order::{Ingress, Nonce, Order};

    use crate::checkpoint::Manifest;
    use crate::checkpoint::{Height, Interval, Milestone};
    use crate::fixture::{Tick, caller, change_to, ingress, key, order, shard, vouchers};
    use crate::replica::Annals;
    use crate::replica::terms::{Setting, Terms};
    use crate::view::Epoch;
    use crate::view::Time;

    use std::num::NonZeroU64;

    use oleaph_storage::{KvState, Retention, Span};
    use proptest::prelude::*;

    use crate::replica::certified::Claim;

    fn put(key: &str, value: &str) -> Vec<u8> {
        let command = Command::Kv(WriteBatch::new().put(key, value)).encode();
        let command = command.unwrap().payload().to_vec();
        order(&ingress(1, 0, command))
    }

    /// An ingress that adds a vertex to partition `vgp`.
    fn add_vertex(vgp: u16, nonce: u8) -> Vec<u8> {
        let command = Command::Graph(oleaph_graph::Change::AddNode {
            vgp: oleaph_graph::Vgp::new(vgp),
            labels: Vec::new(),
        })
        .encode();
        order(&ingress(1, nonce, command.unwrap().payload().to_vec()))
    }

    #[test]
    fn the_attested_root_covers_the_graph_as_it_changes() {
        let mut ledger = Ledger::new(ShardState::default());
        let mut roots = vec![ledger.attested()];
        for (nonce, vgp) in [(0, 3), (1, 3), (2, 9)] {
            let settled = ledger.apply(&Tick::untimed(vec![add_vertex(vgp, nonce)]), &vouchers());
            assert!(
                matches!(
                    settled.as_slice(),
                    [Settled::Applied(Applied::Data(Outcome::Graphed { .. }))]
                ),
                "{settled:?}"
            );
            let root = ledger.attested();
            assert!(!roots.contains(&root), "a new root");
            assert_eq!(root, ledger.afresh(), "as a fresh tree");
            assert_ne!(
                root,
                ledger.afresh_without_graph(),
                "the graph is in the root"
            );
            roots.push(root);
        }
    }

    #[test]
    fn the_tree_follows_a_key_written_often_in_a_block() {
        let values = ["1", "2", "3", "4", "5", "6"];
        let block = Tick::untimed(values.map(|value| put("a", value)).to_vec());
        let mut ledger = Ledger::new(ShardState::default());
        let _settled = ledger.apply(&block, &vouchers());
        let versions = ledger.kv().versions(b"a").unwrap().unwrap();
        assert_eq!(versions.count(), 6, "more than are hashed as they change");
        assert_eq!(ledger.attested(), ledger.afresh(), "as a fresh tree");
    }

    #[test]
    fn decided_commands_apply_in_order_and_garbage_is_skipped() {
        let block = Tick::untimed(vec![put("a", "1"), b"garbage".to_vec(), put("a", "2")]);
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
            ledger.kv().get(b"a").unwrap().as_deref(),
            Some(b"2".as_slice()),
            "the later write wins"
        );
    }

    #[test]
    fn a_height_is_its_commands_and_its_time_whichever_consensus_decided_it() {
        let commands = vec![put("a", "1"), b"garbage".to_vec(), put("b", "2")];
        let block = Tick::untimed(commands.clone());
        let mut chained = Ledger::new(ShardState::default());
        let settled = chained.apply(&block, &vouchers());
        let mut other = Ledger::new(ShardState::default());
        let orders = commands.iter().map(Vec::as_slice);
        assert_eq!(
            other.advance(block.time(), orders, &vouchers()).unwrap(),
            settled
        );
        assert_eq!(other.height(), Height::new(1));
        assert_eq!(other.attested(), chained.attested());
        assert_eq!(other.attested(), other.afresh());
        // The next, with nothing to run, moves the ledger's time alone.
        let later = Time::new(7);
        assert_eq!(other.advance(later, [], &vouchers()).unwrap(), Vec::new());
        assert_eq!((other.height(), other.now()), (Height::new(2), later));
        assert_ne!(other.attested(), chained.attested());
    }

    #[test]
    fn a_state_is_named_alike_whether_each_height_before_it_was_or_none() {
        let heights = [
            vec![put("a", "1"), put("b", "2")],
            vec![put("a", "3")],
            vec![],
            vec![put("c", "4")],
        ];
        let at = |height: usize| Time::new(u64::try_from(height).unwrap() + 1);
        let mut each = Ledger::new(ShardState::default());
        let mut last = each.clone();
        for (height, commands) in heights.iter().enumerate() {
            let orders = || commands.iter().map(Vec::as_slice);
            let settled = each.advance(at(height), orders(), &vouchers()).unwrap();
            assert_eq!(
                last.pass(at(height), orders(), &vouchers()).unwrap(),
                settled
            );
        }
        last.name().unwrap();
        assert_eq!(last.height(), Height::new(4));
        assert_eq!(last.attested(), each.attested());
        assert_eq!(last.attested(), last.afresh());
        // It proves reads of the height it named, and of none it passed.
        let claim = Claim::Keys(Span::FULL);
        for height in 1..=4 {
            let height = Height::new(height);
            let proved = each.prove_back(height, &claim).unwrap();
            assert!(proved.is_some(), "{height:?}");
            let named = last.prove_back(height, &claim).unwrap();
            assert_eq!(named, proved.filter(|_| height == last.height()));
        }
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
        let block = Tick::at(Time::new(1), vec![order(&alone), batch, forged]);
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
            ledger.kv().get(b"b").unwrap().as_deref(),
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
            kv: &oleaph_storage::FieldedState,
            sender: Principal,
            command: &[u8],
        ) -> Result<Command, crate::replica::Undone<crate::replica::Disallowed>> {
            if kv.get(command).faulty()?.is_some() {
                return Err(crate::replica::Disallowed::new("already claimed").into());
            }
            let owner = sender.as_bytes().to_vec();
            Ok(Command::Kv(WriteBatch::new().put(command.to_vec(), owner)))
        }
    }

    #[test]
    fn ruled_commands_apply_as_the_rules_read_them_or_not_at_all() {
        let claim = |expiry, key: &str| order(&ingress(expiry, 0, key.as_bytes().to_vec()));
        let block = Tick::at(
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
            ledger.kv().get(b"a").unwrap().as_deref(),
            Some(owner.as_bytes()),
            "its claimant"
        );
        assert_eq!(
            ledger.kv().get(b"b").unwrap().as_deref(),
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
        let first = Tick::at(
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
        let later = Tick::at(Time::new(2), vec![order(&twice)]);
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
        let third = Tick::untimed(vec![order(&garbled)]);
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
        let block = Tick::at(Time::new(1), vec![order(&sent)]);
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
        let mut open = Ledger::new(ShardState::default());
        assert_eq!(
            open.apply(&Tick::untimed(vec![forged]), &vouchers()),
            vec![Settled::Forged(Forgery::Sender)],
            "forged"
        );
        assert_eq!(open.lookup(&genuine), Lookup::Pending, "no trace");
        let committed = Outcome::Committed(Version::new(1));
        assert_eq!(
            open.apply(&Tick::untimed(vec![order(&genuine)]), &vouchers()),
            vec![Settled::Applied(Applied::Data(committed))],
            "the sender's own applies after"
        );
        let me = Principal::of(&caller().verifying_key());
        let others = Writers::Only(BTreeSet::from([Principal::of(&key(1).verifying_key())]));
        let mut closed = Ledger::new(ShardState::default()).writers(others);
        assert_eq!(
            closed.apply(&Tick::untimed(vec![order(&genuine)]), &vouchers()),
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
        let block = Tick::untimed(vec![Order::Command(signed).encode()]);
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
    fn a_stranger_does_not_change_who_may_write() {
        let mut ledger = Ledger::new(ShardState::default());
        let only_apps = Command::Install(oleaph_storage::Install::Writers(
            oleaph_storage::Writers::Apps,
        ));
        let bytes = only_apps.encode().unwrap().payload().to_vec();
        let sent = ingress(2, 1, bytes);
        let settled = ledger.apply(&Tick::at(Time::new(1), vec![order(&sent)]), &vouchers());
        assert!(
            matches!(settled.as_slice(), [Settled::Disallowed(_)]),
            "{settled:?}"
        );
        assert_eq!(
            ledger.lookup(&sent),
            Lookup::Settled(Receipt::Unapplied),
            "its receipt"
        );
        assert_eq!(
            ledger.apply(&Tick::untimed(vec![put("a", "1")]), &vouchers()),
            vec![Settled::Applied(Applied::Data(Outcome::Committed(
                Version::new(1)
            )))],
            "writers write on"
        );
    }

    #[test]
    fn a_controller_installs_without_being_a_writer() {
        let me = Principal::of(&caller().verifying_key());
        let mut ledger = Ledger::new(ShardState::default())
            .writers(Writers::Only(BTreeSet::new()))
            .on(Terms::first().with(Setting::Control(me)));
        let install = Command::Install(oleaph_storage::Install::Writers(
            oleaph_storage::Writers::Apps,
        ));
        let bytes = install.encode().unwrap().payload().to_vec();
        let sent = Tick::untimed(vec![order(&ingress(2, 1, bytes)), put("a", "1")]);
        assert_eq!(
            ledger.apply(&sent, &vouchers()),
            vec![
                Settled::Applied(Applied::Data(Outcome::Committed(Version::new(1)))),
                Settled::Forbidden(me),
            ],
            "installs, but writes nothing"
        );
    }

    #[test]
    fn receipts_survive_a_restart() {
        let mut ledger = Ledger::new(ShardState::default());
        let first = Tick::untimed(vec![put("a", "1")]);
        let _first = ledger.apply(&first, &vouchers());
        let snapshot = ledger.checkpoint_from(&Annals::default(), &[]).unwrap();
        let mut fresh = Ledger::new(ShardState::default());
        let _taken = fresh.leap(snapshot.milestone(), &ledger.encoded());
        assert_eq!(fresh, ledger, "the same receipts");
        assert_eq!(
            fresh.apply(&Tick::untimed(vec![put("a", "1")]), &vouchers()),
            vec![Settled::Repeated(Receipt::Data(Outcome::Committed(
                Version::new(1)
            )))],
            "still applied once"
        );
    }

    #[test]
    fn a_change_takes_no_version() {
        let change = Order::Change(change_to(1, &[1, 2, 3])).encode();
        let block = Tick::untimed(vec![change, put("a", "1")]);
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
    fn a_ledger_starts_again_from_the_state_it_kept() {
        let proving = Terms::first().with(Setting::Prove);
        let mut ledger = Ledger::new(ShardState::default()).on(proving);
        let first = Tick::untimed(vec![put("a", "1")]);
        let _first = ledger.apply(&first, &vouchers());
        let _kept = ledger.checkpoint_from(&Annals::default(), &[]).unwrap();
        assert_eq!(
            Ledger::new(ShardState::default())
                .resume(ledger.height(), &ledger.encoded())
                .unwrap(),
            ledger,
            "its state, receipts, terms and height"
        );
        // One that awaited the state holds it once it starts from it.
        let awaited = Ledger::awaiting(oleaph_shard::ShardId::new(1))
            .resume(ledger.height(), &ledger.encoded())
            .unwrap();
        assert!(!awaited.awaits(), "it holds the state");
        assert!(
            Ledger::new(ShardState::default())
                .resume(ledger.height(), b"garbage")
                .is_err(),
            "undecodable"
        );
    }

    #[test]
    fn a_checkpoint_falls_every_interval() {
        let every = Interval::new(NonZeroU64::new(2).unwrap());
        let mut ledger = Ledger::new(ShardState::default()).every(every);
        assert!(!ledger.falls(), "nothing decided");
        let first = Tick::untimed(vec![put("a", "1")]);
        let _first = ledger.apply(&first, &vouchers());
        assert_eq!(ledger.height(), Height::new(1), "one block");
        assert!(!ledger.falls(), "between");
        let second = Tick::untimed(Vec::new());
        let _second = ledger.apply(&second, &vouchers());
        assert!(ledger.falls(), "at two");
        let snapshot = ledger.checkpoint_from(&Annals::default(), &[]).unwrap();
        let checkpoint = snapshot.milestone();
        assert_eq!(checkpoint.height(), Height::new(2), "at two");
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
            let _settled = deciding.apply(&Tick::untimed(commands), &vouchers());
            let before = deciding.attested();
            let snapshot = deciding
                .falls()
                .then(|| deciding.checkpoint_from(&annals, &[]).unwrap());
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
        let again = other.leap(fourth.milestone(), &taken).unwrap();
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
            let block = Tick::untimed(commands);
            let _settled = deciding.apply(&block, &vouchers());
            let snapshot = deciding.checkpoint_from(&annals, &[]).unwrap();
            assert_eq!(
                snapshot.milestone().root(),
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
        assert_eq!(
            third.fresh().len(),
            4,
            "and the chunk written and the receipt"
        );
        let mut restarted = ledger.clone();
        restarted.recut = super::Recut::default();
        let _fourth = decide(&mut ledger, 4, Vec::new());
        let again = decide(&mut restarted, 4, Vec::new());
        let all = first.fresh().len().checked_add(1);
        assert_eq!(
            Some(again.fresh().len()),
            all,
            "all afresh, and the receipt"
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
                let block = Tick::at(Time::new(time), commands);
                let _settled = ledger.apply(&block, &vouchers());
                prop_assert_eq!(
                    ledger.tree.attested(&ledger.summary()),
                    ledger.afresh()
                );
            }
        }
    }
}
