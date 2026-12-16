//! One replica's part in the protocol, as a deterministic state machine:
//! events in, a [`Step`] out. It reads no clock, opens no socket and
//! writes no file, so a simulation and a real node drive the same code.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;
use std::{cmp, mem};

use oleaph_consensus::{NodeId, Peer};
use oleaph_crypto::{Signature, SigningKey, lms};

use crate::chain::block::{Block, Order, Proposal, prune};
use oleaph_crypto::merkle::Digest;

pub use self::annals::Annals;
pub use self::leaves::{Forge, Forged, Recipe};
use self::leaves::{Leaves, Signer};
pub use self::message::Message;
pub use self::schedule::{LAG, OWN_TURNS, SPAN, Schedule, TURNS, Track};
pub use self::step::{Act, Effects, Recovered, Safety, Step, Timer, To, Wait};
pub(crate) use self::step::{Due, Heard, Record};
use crate::attest::{Attestation, Attestations, Attesting};
use crate::chain::evidence::Equivocation;
use crate::chain::vote::{
    Backing, BlockId, Certificate, Introduction, Introductions, Justify, Mark, Seal, Stage, Vote,
};
use crate::checkpoint::{
    Boundary, Checkpoint, CheckpointCertificate, Height, Share, Succession, Tally,
};
use crate::committee::{
    Change, ChangeCertificate, Committee, Division, Domain, Endorsement, Ranking, Signatures,
    Vouchers,
};
use crate::rejection::Rejection;
use crate::view::Epoch;
use crate::view::{Rank, Time, View};
use forwarded::Forwarded;
use lately::Lately;

/// How far past its own clock a replica lets the time of a block it votes
/// for run.
///
/// Clocks of honest nodes differ by less. A faulty leader can
/// date its block no later than this ahead, and the ledger's clock, which
/// never runs back, shrugs off one dated early.
pub const DRIFT: Duration = Duration::from_secs(2);

/// How long each rank's turn comes after the one before, Δ.
///
/// It should be long enough for a proposal and its shares to cross the
/// network, so that a live proposer of a lower rank is seldom passed
/// over. A proposer that keeps silent, or sends late, costs this much; a
/// shorter one suits a committee whose members are close.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pace(Duration);

impl Pace {
    /// Two hundred milliseconds: a round trip across a continent, and
    /// some.
    pub const DEFAULT: Self = Self(Duration::from_millis(200));

    /// Each rank's turn `rank` after the one before.
    #[must_use]
    pub const fn new(rank: Duration) -> Self {
        Self(rank)
    }

    /// How long after a rank's turn the next rank's comes.
    #[must_use]
    pub const fn rank(self) -> Duration {
        self.0
    }
}

impl Default for Pace {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// Who a replica is and whom it decides with.
#[derive(Debug)]
pub struct Config {
    node: NodeId,
    key: SigningKey,
    committee: Committee,
    domain: Domain,
    pace: Pace,
}

impl Config {
    /// Replica `node`, which votes with `key`, in `committee`, signing in
    /// `domain`: the charter's committee and domain, in the first epoch.
    /// A replica that ran before goes on in the epoch its journal
    /// recorded.
    #[must_use]
    pub const fn new(node: NodeId, key: SigningKey, committee: Committee, domain: Domain) -> Self {
        Self {
            node,
            key,
            committee,
            domain,
            pace: Pace::DEFAULT,
        }
    }

    /// The same replica, whose ranks take turns at `pace`, not
    /// [`Pace::DEFAULT`].
    #[must_use]
    pub fn paced(self, pace: Pace) -> Self {
        Self { pace, ..self }
    }

    /// Who vouches for what it decides: its committee, in its domain.
    #[must_use]
    pub fn vouchers(&self) -> Vouchers {
        Vouchers::new(self.committee.clone(), self.domain)
    }
}

/// What happens to a replica.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Event {
    /// The replica starts, in the first view.
    Start,
    /// A message arrived from `from`, which the transport authenticated.
    Received {
        /// The sender.
        from: NodeId,
        /// What it sent.
        message: Message,
    },
    /// The timer of a view expired.
    Expired(View),
    /// A client asks for a command to be decided.
    Submitted(Vec<u8>),
    /// The replica's state reached a checkpoint, for the committee to
    /// certify.
    Reached(Checkpoint),
    /// The driver made the LMS key the replica asked for with a
    /// [`Forge`].
    Forged(Forged),
    /// The replica applied the blocks up to a height, and its state there
    /// has an attested root, for the committee to attest: now, or, unless
    /// its view is idle, when a view next stalls.
    Stated(Height, Digest, Attesting),
}

/// One replica of a shard: rounds of ranked proposers, as the Internet
/// Computer's consensus runs them, a round to a view.
///
/// - **Proposals.** Each view has up to [`Rank::COUNT`] proposers in an
///   order its hash draws. The proposer of rank `r` proposes once its
///   turn comes, `r` delays after the view began, unless it holds a block
///   of a lower rank already: a block of commands on top of a block of
///   the view before that a quorum notarized.
/// - **Notarization.** A replica shares notarization, with every replica,
///   for valid blocks of its view whose rank's turn came: one block of
///   each rank at most, none of a rank that proposed twice, and none
///   above a lower rank it holds a block of. A quorum's shares notarize a
///   block, and a replica moves on to the next view on any notarized
///   block of its view, or of a later one.
/// - **Finalization.** Leaving its view on a block it alone shared
///   notarization for there, or none, a replica shares finalization for
///   that block. A quorum's shares finalize it and its ancestors: any two
///   quorums share an honest replica, so a view that finalizes a block
///   notarizes no other, and every block after it extends it.
/// - **Commands.** A replica hands the commands submitted to it to the
///   proposers of its view. A proposer proposes only while it holds
///   commands no block it extends holds: an idle committee stays in its
///   view, and its timer only has it send again what it sent.
/// - **Epochs.** A committee hands the shard on to the next by deciding
///   a block holding a [`ChangeCertificate`] it admits. It decides
///   nothing after that block, and votes no more: once it certifies the
///   checkpoint at that block, the next committee starts from that state,
///   in the first view and a domain of its own.
#[derive(Debug)]
pub struct Core {
    /// Who it is, and the committee and domain of the epoch it decides
    /// in.
    config: Config,
    /// How each epoch since the charter's succeeded the one before,
    /// oldest first: the last started the epoch it decides in.
    eras: Vec<Succession>,
    /// The view this replica is in.
    view: View,
    /// The block of each rank it shared notarization for in its view.
    noted: BTreeSet<(Rank, BlockId)>,
    /// The last view it proposed in.
    proposed: View,
    /// The notarization of the view before that it entered its view on.
    entered: Justify,
    /// The last rank whose turn came in its view.
    turn: Rank,
    /// How many times in a row its view made no progress for a while.
    stalls: u32,
    /// The shares it cast in its view and the view before, and the
    /// finalization shares it cast for views it did not decide yet, to
    /// send again when its view stalls: those of the view before form
    /// again the notarization it entered on, should every replica that
    /// held it have restarted.
    cast: Vec<Vote>,
    /// The last block it decided, and its view.
    committed: (BlockId, View),
    /// The newest block a quorum finalized, which it decides once it
    /// holds the blocks up to it.
    finalized: Option<Certificate>,
    /// Every block it has the body of.
    blocks: BTreeMap<BlockId, Block>,
    /// The seals of the proposals of its view and later ones it heard, to
    /// pass on those it notarized when its view stalls: a proposer's may
    /// not have reached everyone, and every replica it did reach may
    /// have restarted since.
    heard: Heard,
    /// Blocks it asked for.
    wanted: BTreeSet<BlockId>,
    /// The votes it collects, by view, stage and block.
    votes: BTreeMap<(View, Stage, BlockId), BTreeMap<NodeId, Vote>>,
    /// The notarizations of its view and the view before that it holds no
    /// fast votes enough to unlock yet, which it may not leave its view
    /// on, nor propose on.
    locked: BTreeMap<(View, BlockId), Certificate>,
    /// Commands submitted and not yet decided.
    pending: Vec<Vec<u8>>,
    /// The proposers each pending command went to.
    forwarded: Forwarded,
    /// Proofs that proposers equivocated, not yet decided, encoded as
    /// orders. A block it proposes carries them, but they make it propose
    /// none: the chain counts them whenever it moves on.
    exposures: Vec<Vec<u8>>,
    /// The commands it decided lately, which it drops when another
    /// replica forwards them.
    lately: Lately,
    /// The certified checkpoint its blocks start after: those before it
    /// it let go, its state kept instead.
    base: Option<CheckpointCertificate>,
    /// The checkpoint shares it collects.
    tally: Tally,
    /// The last checkpoint share it signed.
    shared: Option<Share>,
    /// The attestations it collects, and the state it is at.
    attestations: Attestations,
    /// The change it decided, which ends the epoch at the last decided
    /// block.
    ending: Option<ChangeCertificate>,
    /// Those it showed how its epochs succeeded, since its view began or
    /// its timer last fired: once in that time each.
    handed: BTreeSet<NodeId>,
    /// What the decided blocks record: who proposes in each view, and
    /// the endorsements of a change.
    annals: Annals,
    /// The LMS keys it checks votes and proposals against: those the
    /// decided blocks introduce, and those of every block it holds of
    /// its epoch.
    known: Introductions,
    /// Its own LMS keys of the epoch.
    leaves: Leaves,
    /// Whether it asked for a new key that has not come yet.
    forging: Forging,
    /// The keys it asked to have made again, by the view each signs
    /// from, that have not come yet, with how to make each.
    awaiting: BTreeMap<View, Recipe>,
    /// How it made the new keys the event in hand brought, to write down.
    made: Vec<(View, Recipe)>,
    /// The latest time its node's clock told it.
    now: Time,
    /// Blocks the event in hand taught it, to write down.
    learned: Vec<Block>,
    /// Shares the event in hand cast, to write down.
    signed: Vec<Vote>,
    /// The proposals, by view and block, whose seals the event in hand
    /// taught it, to write down.
    sealed: Vec<(View, BlockId)>,
    /// What the event in hand asks of the driver.
    effects: Effects,
}

/// Whether a replica asked its driver for a new LMS key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Forging {
    /// It did not, or the key came.
    Idle,
    /// It did, and the key has not come.
    Asked,
}

/// Why a replica cannot rank a view on a chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unranked {
    /// It lacks this block of the chain, after the last it decided.
    Lacking(BlockId),
    /// The chain leaves the blocks it decided: nothing on it is decided.
    Astray,
}

/// The state a replica that follows a handoff must take before it moves
/// on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Following {
    /// The state at the end of the epoch it ends, which starts the next.
    End(CheckpointCertificate),
    /// The state at a checkpoint that the committee of the epoch this
    /// succession starts certified, past the start.
    Past(Box<Succession>, CheckpointCertificate),
}

impl Core {
    /// A replica that never ran: it knows only the genesis block.
    #[must_use]
    pub fn new(config: Config) -> Self {
        Self::recover(config, Recovered::default())
    }

    /// A replica that ran before and remembers `recovered`. It goes on in
    /// the view it was in, with the shares it cast there, and does not
    /// propose again in a view it proposed in.
    #[must_use]
    pub fn recover(config: Config, recovered: Recovered) -> Self {
        let decided: Vec<Block> = recovered.decided().into_iter().cloned().collect();
        let leaves: Vec<(View, Recipe)> = recovered.leaves().collect();
        let annals = recovered.annals().clone();
        let (safety, (blocks, (mut heard, mut cast)), committed, certified, eras) =
            recovered.into_parts();
        // It passes on again the proposals of its view and later ones, and
        // the shares it would have kept: those of views it did not decide
        // go below.
        heard.retain(|(view, _), _| *view >= safety.view());
        cast.retain(|vote| {
            vote.stage() == Stage::Finalize || vote.view().next() >= Some(safety.view())
        });
        let mut core = Self {
            config,
            eras: Vec::new(),
            view: safety.view(),
            noted: safety.noted().clone(),
            proposed: safety.proposed(),
            entered: Justify::Genesis,
            turn: Rank::TOP,
            stalls: 0,
            cast,
            committed,
            finalized: None,
            blocks,
            heard,
            wanted: BTreeSet::new(),
            votes: BTreeMap::new(),
            locked: BTreeMap::new(),
            pending: Vec::new(),
            forwarded: Forwarded::default(),
            exposures: Vec::new(),
            lately: Lately::default(),
            base: certified.clone(),
            tally: Tally::since(certified),
            shared: None,
            attestations: Attestations::default(),
            ending: None,
            handed: BTreeSet::new(),
            annals: Annals::default(),
            known: Introductions::default(),
            leaves: Leaves::default(),
            forging: Forging::Idle,
            awaiting: BTreeMap::new(),
            made: Vec::new(),
            now: Time::ZERO,
            learned: Vec::new(),
            signed: Vec::new(),
            sealed: Vec::new(),
            effects: Effects::default(),
        };
        for succession in eras {
            core.adopt(succession);
        }
        // The turns on record at the checkpoint, and those of the blocks
        // decided past it.
        core.annals = annals;
        for block in &decided {
            core.take_turns(block);
        }
        // The decided chain stops at a change, so only the last decided
        // block can hold one.
        core.ending = core
            .blocks
            .get(&core.committed.0)
            .and_then(|block| core.change_in(block));
        core.forget_before(committed.1);
        core.take_up();
        core.reknow();
        // Its keys of the epoch, made again away from the replica.
        for (since, recipe) in leaves {
            let _asked = core.awaiting.insert(since, recipe);
            core.effects.forge(Forge::Again(since, recipe));
        }
        core
    }

    /// Gathers again the keys it checks ballots against: after its
    /// annals, its committee or its domain changed.
    fn reknow(&mut self) {
        self.known = self.annals.introduced().clone();
        let blocks: Vec<BlockId> = self.blocks.keys().copied().collect();
        for id in blocks {
            self.hear(id);
        }
    }

    /// Takes in the keys the block `id`, which it holds, introduces in
    /// its epoch: an introduction signed in another's domain is not.
    fn hear(&mut self, id: BlockId) {
        let Some(block) = self.blocks.get(&id) else {
            return;
        };
        let (committee, domain) = (&self.config.committee, self.config.domain);
        for introduction in block
            .commands()
            .iter()
            .filter_map(|command| Order::introduction(command))
        {
            if introduction.verify(committee, domain).is_ok() {
                self.known.hear(&introduction);
            }
        }
    }

    /// Moves on to the epoch that `succession` starts.
    fn adopt(&mut self, succession: Succession) {
        self.config.committee = succession.committee().clone();
        self.config.domain = succession.domain();
        self.eras.push(succession);
        self.reknow();
    }

    /// The first change in `block` that the committee can make, if any.
    fn change_in(&self, block: &Block) -> Option<ChangeCertificate> {
        block
            .commands()
            .iter()
            .find_map(|command| match Order::decode(command) {
                Ok(Order::Change(change)) => self.admits(&change).is_ok().then_some(change),
                Ok(_) | Err(_) => None,
            })
    }

    /// Moves on to `certificate`, a certified checkpoint whose state the
    /// replica took from the others instead of deciding the blocks up to
    /// it, and returns the records the journal needs, as
    /// [`Core::compact`] does. The blocks after it it decides as usual,
    /// drawing leaders by `annals`, what the decided blocks record there.
    pub(crate) fn rebase(
        &mut self,
        certificate: &CheckpointCertificate,
        annals: Annals,
    ) -> Vec<Record> {
        self.annals = annals;
        self.reknow();
        self.committed = cmp::max_by_key(
            self.committed,
            (certificate.block(), certificate.view()),
            |(_, view)| *view,
        );
        self.forget_before(self.committed.1);
        let _newer = self.tally.adopt(certificate);
        self.compact(certificate)
    }

    /// Forgets the blocks that `certificate`, a certified checkpoint whose
    /// state the replica keeps, makes no longer matter, and returns the
    /// records that the journal needs to remember all it still knows:
    /// with these written, every record before them can go.
    pub(crate) fn compact(&mut self, certificate: &CheckpointCertificate) -> Vec<Record> {
        prune(&mut self.blocks, certificate.block(), certificate.view());
        self.base = Some(certificate.clone());
        // The epochs first, written again so that the journal can forget
        // the records that started them.
        let mut records: Vec<Record> = self.eras.iter().cloned().map(Record::Epoch).collect();
        records.extend(self.blocks.values().cloned().map(Record::Block));
        records.extend(
            self.heard
                .iter()
                .map(|(&(view, block), seal)| Record::Seal(view, block, seal.clone())),
        );
        records.push(Record::Safety(self.safety()));
        records.extend(self.cast.iter().cloned().map(Record::Vote));
        records.push(Record::Committed(self.committed.0, self.committed.1));
        records.push(Record::Checkpoint(certificate.clone()));
        records.extend(
            self.leaves
                .recipes()
                .map(|(since, recipe)| Record::Leaf(since, recipe)),
        );
        records
    }

    /// Starts the epoch that the change it decided begins, once the
    /// committee certified `certificate`, the checkpoint at the block that
    /// holds the change, and returns the records the journal needs, as
    /// [`Core::compact`] does. The commands it holds wait for the new
    /// committee. It returns nothing, and changes nothing, unless the
    /// checkpoint is that one.
    pub(crate) fn succeed(&mut self, certificate: &CheckpointCertificate) -> Option<Vec<Record>> {
        if certificate.block() != self.committed.0 {
            return None;
        }
        let change = self.ending.clone()?;
        if certificate.boundary() != Boundary::Ends(self.config.domain.next(&change)) {
            return None;
        }
        let succession = Succession::new(change, certificate.clone())?;
        self.begin(succession);
        // The checkpoint first: the state the new epoch starts from must
        // be on record before the epoch is.
        let mut records = vec![Record::Checkpoint(certificate.clone())];
        records.extend(self.compact(certificate));
        Some(records)
    }

    /// Starts the epoch `succession` starts: afresh, in the first view of
    /// a committee of its own, with only the commands it holds kept.
    fn begin(&mut self, succession: Succession) {
        self.tally = Tally::since(succession.end().cloned());
        self.adopt(succession);
        self.view = View::GENESIS;
        self.noted.clear();
        self.proposed = View::GENESIS;
        self.entered = Justify::Genesis;
        self.turn = Rank::TOP;
        self.stalls = 0;
        self.cast.clear();
        self.committed = (BlockId::GENESIS, View::GENESIS);
        self.finalized = None;
        self.blocks.clear();
        self.heard.clear();
        self.wanted.clear();
        self.votes.clear();
        self.locked.clear();
        self.shared = None;
        self.ending = None;
        self.handed.clear();
        self.forwarded.forget();
        self.annals = Annals::default();
        self.reknow();
        // Views start over: a key of the epoch before would sign in a
        // view twice.
        self.leaves.clear();
        self.forging = Forging::Idle;
        self.awaiting.clear();
    }

    /// Follows `successions` past the epoch it decides in, as a member of
    /// a later epoch sent them with `newest`, the newest checkpoint that
    /// member's committee certified: it checks each against the committee
    /// before it, starts every epoch but the last, and ends the one it is
    /// then in at the last one's change, as if it had decided it. It
    /// returns the state the replica must take before it moves on, or
    /// nothing when none of them is new.
    ///
    /// # Errors
    ///
    /// When one does not follow from the committee before it.
    pub(crate) fn follow(
        &mut self,
        successions: &[Succession],
        newest: Option<&CheckpointCertificate>,
    ) -> Result<Option<Following>, Rejection> {
        let epoch = self.epoch();
        let new: Vec<&Succession> = successions
            .iter()
            .filter(|succession| succession.epoch() > epoch)
            .collect();
        let Some((last, before)) = new.split_last() else {
            return Ok(None);
        };
        let end = last.end().ok_or_else(|| Rejection::Unended(last.epoch()))?;
        // Every one checked before any is taken on.
        let today = Vouchers::new(self.config.committee.clone(), self.config.domain);
        let (_, after) = Succession::chain(&today, epoch, new.iter().copied())?;
        let (committee, domain) = (after.committee(), after.domain());
        for succession in before {
            self.begin((*succession).clone());
        }
        self.ending = Some(last.change().clone());
        // Once the last committee certified a checkpoint of its own, the
        // state at the end may be gone: the replica takes the newer one.
        let newer = newest.filter(|certificate| {
            certificate.verify(committee, domain).is_ok() && certificate.supersedes(end)
        });
        Ok(Some(newer.map_or_else(
            || Following::End(end.clone()),
            |certificate| Following::Past(Box::new((*last).clone()), certificate.clone()),
        )))
    }

    /// Starts the epoch `succession` starts, past its start: at
    /// `certificate`, a checkpoint its committee certified, whose state the
    /// replica took from that committee. It returns the records the
    /// journal needs, as [`Core::compact`] does.
    pub(crate) fn leap(
        &mut self,
        succession: Succession,
        certificate: &CheckpointCertificate,
        annals: Annals,
    ) -> Vec<Record> {
        self.begin(succession);
        self.rebase(certificate, annals)
    }

    /// Shows `to`, who sent what this epoch's committee cannot have
    /// signed, how its epochs succeeded and the newest checkpoint it
    /// knows, once a view or stall at most: `to` may have missed the end of an
    /// epoch, or this replica may have, and `to` answers.
    fn hand_off(&mut self, to: NodeId) {
        if self.handed.insert(to) {
            self.effects.send(
                To::One(to),
                Message::Handoff(self.eras.clone(), self.base.clone()),
            );
        }
    }

    /// What it must not forget across a crash.
    fn safety(&self) -> Safety {
        Safety::new(self.view, self.noted.clone(), self.proposed)
    }

    /// Where the members of every committee since the charter's are, as
    /// the changes that started them name them: the newest place of each.
    pub(crate) fn peers(&self) -> BTreeMap<NodeId, Peer> {
        self.eras.iter().flat_map(Succession::peers).collect()
    }

    /// The node it runs on.
    #[must_use]
    pub const fn node(&self) -> NodeId {
        self.config.node
    }

    /// The view it is in.
    #[must_use]
    pub const fn view(&self) -> View {
        self.view
    }

    /// Whom it decides with.
    #[must_use]
    pub const fn committee(&self) -> &Committee {
        &self.config.committee
    }

    /// The domain its members sign in this epoch.
    #[must_use]
    pub const fn domain(&self) -> Domain {
        self.config.domain
    }

    /// Who vouches for what it decides now: its committee, in this
    /// epoch's domain.
    #[must_use]
    pub fn vouchers(&self) -> Vouchers {
        self.config.vouchers()
    }

    /// How its ranks take turns.
    #[must_use]
    pub const fn pace(&self) -> Pace {
        self.config.pace
    }

    /// The proposers of the view it is in, by rank, on the chain it
    /// entered the view on; while it lacks a block of that chain, as the
    /// blocks it decided draw them.
    #[must_use]
    pub fn ranking(&self) -> Ranking {
        self.ranking_on(self.view, self.entered.block())
            .unwrap_or_else(|_| self.annals.ranking(&self.config.committee, self.view))
    }

    /// The proposers of `view` by rank on the chain that `parent` ends:
    /// as the turns of its blocks draw them, the decided ones and those
    /// after. A view's ranking looks only at views [`LAG`] views or more
    /// before it, so every replica that holds the chain ranks a proposal
    /// alike, however far it decided, and a decision never ranks the view
    /// it is in anew.
    fn ranking_on(&self, view: View, parent: BlockId) -> Result<Ranking, Unranked> {
        let committee = &self.config.committee;
        let before = view.get().saturating_sub(LAG);
        if before <= self.committed.1.get().saturating_add(1) {
            return Ok(self.annals.ranking(committee, view));
        }
        let mut undecided = Vec::new();
        let mut id = parent;
        while id != self.committed.0 {
            let block = self.blocks.get(&id).ok_or(Unranked::Lacking(id))?;
            if block.view() <= self.committed.1 {
                return Err(Unranked::Astray);
            }
            if block.view().get() < before {
                undecided.push(block);
            }
            id = block.parent();
        }
        Ok(self.annals.ranking_after(
            (committee, self.config.domain, self.epoch()),
            view,
            undecided.into_iter().rev(),
        ))
    }

    /// The last block it decided.
    #[must_use]
    pub const fn committed(&self) -> BlockId {
        self.committed.0
    }

    /// How each epoch after `epoch` succeeded the one before, in order.
    pub(crate) fn successions(&self, epoch: Epoch) -> Vec<Succession> {
        self.eras
            .iter()
            .filter(|succession| succession.epoch() > epoch)
            .cloned()
            .collect()
    }

    /// The LMS keys decided blocks introduced in the epoch it decides in.
    #[must_use]
    pub const fn introductions(&self) -> &Introductions {
        self.annals.introduced()
    }

    /// The epoch it decides in.
    #[must_use]
    pub fn epoch(&self) -> Epoch {
        self.eras.last().map_or(Epoch::FIRST, Succession::epoch)
    }

    /// Each member's own last turns, by member, as the blocks it decided
    /// in its epoch record them.
    #[must_use]
    pub fn tracks(&self) -> BTreeMap<NodeId, Track> {
        self.annals.tracks().clone()
    }

    /// Whether the blocks it decided in its epoch hold its own
    /// endorsement of `change` as its latest.
    #[must_use]
    pub fn seconded(&self, change: &Change) -> bool {
        self.annals.endorses(self.node(), change)
    }

    /// Whether the blocks it decided in its epoch hold its own
    /// endorsement of `division` as its latest of a split.
    #[must_use]
    pub fn divides(&self, division: &Division) -> bool {
        self.annals.divides(self.node(), division)
    }

    /// The split of `shard`, as it is, that a quorum of the committee
    /// endorsed in the blocks it decided in its epoch, with their
    /// signatures, if one did.
    #[must_use]
    pub fn divided(&self, shard: &oleaph_shard::Shard) -> Option<(Division, Signatures)> {
        self.annals.divided(&self.config.committee, shard)
    }

    /// The split of `shard`, as it is, that the most members endorse in
    /// the blocks it decided in its epoch, as [`Annals::division`] picks
    /// it.
    #[must_use]
    pub fn division(&self, shard: &oleaph_shard::Shard) -> Option<Division> {
        self.annals.division(shard)
    }

    /// This replica's consent to `division`, in the domain of the epoch
    /// it decides in.
    ///
    /// # Errors
    ///
    /// [`Rejection::Stranger`] when this replica is not a member of the
    /// committee.
    pub fn divide(&self, division: &Division) -> Result<Endorsement, Rejection> {
        let (signer, signature) = self.countersign(|domain| division.statement(domain))?;
        Ok(Endorsement::new(signer, signature))
    }

    /// The change it decided, which ends its epoch, if it did.
    #[cfg(test)]
    pub(crate) const fn ending(&self) -> Option<&ChangeCertificate> {
        self.ending.as_ref()
    }

    /// Checks that the committee can make `change`.
    ///
    /// # Errors
    ///
    /// As [`ChangeCertificate::verify`], for the committee of its epoch.
    pub fn admits(&self, change: &ChangeCertificate) -> Result<(), Rejection> {
        change.verify(&self.config.committee, self.config.domain, self.epoch())
    }

    /// This replica's signature, as a member of the committee, on the
    /// statement `statement` makes for the domain of the epoch it decides
    /// in.
    ///
    /// # Errors
    ///
    /// [`Rejection::Stranger`] when this replica is not a member of the
    /// committee.
    pub(crate) fn countersign(
        &self,
        statement: impl FnOnce(Domain) -> Vec<u8>,
    ) -> Result<(NodeId, Signature), Rejection> {
        let node = self.node();
        if self.config.committee.key(node).is_none() {
            return Err(Rejection::Stranger(node));
        }
        Ok((node, self.config.key.sign(&statement(self.config.domain))))
    }

    /// This replica's consent to `change`, which ends the epoch it
    /// decides in.
    ///
    /// # Errors
    ///
    /// [`Rejection::OtherEpoch`] when the change starts another epoch than
    /// the next, [`Rejection::Ended`] when the committee decided a change
    /// already, and [`Rejection::Stranger`] when this replica is not a
    /// member of the committee.
    pub fn endorse(&self, change: &Change) -> Result<Endorsement, Rejection> {
        let epoch = self.epoch();
        if epoch.next() != Some(change.epoch()) {
            return Err(Rejection::OtherEpoch(change.epoch(), epoch));
        }
        if self.ending.is_some() {
            return Err(Rejection::Ended(epoch));
        }
        let node = self.node();
        if self.config.committee.key(node).is_none() {
            return Err(Rejection::Stranger(node));
        }
        Ok(Endorsement::sign(
            &self.config.key,
            self.config.domain,
            node,
            change,
        ))
    }

    /// Checks that the committee made `change`, a change it decided: the
    /// one that ends its epoch.
    ///
    /// # Errors
    ///
    /// As [`Core::admits`], or [`Rejection::Ended`] for a change decided
    /// after the one that ends the epoch.
    pub(crate) fn made(&self, change: &ChangeCertificate) -> Result<(), Rejection> {
        if self.ending.as_ref() == Some(change) {
            return Ok(());
        }
        self.admits(change)
            .and_then(|()| Err(Rejection::Ended(self.epoch())))
    }

    /// Learns that its node's clock reads `now`: it dates the blocks it
    /// proposes so, and votes for none dated more than [`DRIFT`] later.
    /// A clock that runs back changes nothing.
    pub fn tick(&mut self, now: Time) {
        self.now = self.now.max(now);
    }

    /// Handles `event`.
    pub fn handle(&mut self, event: Event) -> Step {
        let before = self.safety();
        let committed = self.committed;
        let sender = match &event {
            Event::Received { from, .. } => Some(*from),
            Event::Start
            | Event::Expired(_)
            | Event::Submitted(_)
            | Event::Reached(_)
            | Event::Forged(_)
            | Event::Stated(..) => None,
        };
        let handled = match event {
            Event::Start => {
                self.start();
                Ok(())
            }
            Event::Received { from, message } => self.receive(from, message),
            Event::Expired(view) => {
                self.expire(view);
                Ok(())
            }
            Event::Submitted(command) => {
                self.take(vec![command.clone()]);
                // The proposers hold the commands it forwarded before: it
                // forwards them again on entering a view.
                self.offer_of(|unproposed| *unproposed == command);
                Ok(())
            }
            Event::Reached(checkpoint) => {
                let checkpoint = self.bound(checkpoint);
                let share = Share::sign(
                    &self.config.key,
                    self.config.domain,
                    self.node(),
                    checkpoint,
                );
                self.effects
                    .send(To::Others, Message::Checkpoint(share.clone()));
                self.shared = Some(share.clone());
                self.count(share);
                Ok(())
            }
            Event::Stated(height, root, attesting) => {
                self.attestations.state(height, root);
                // One after the first in its window is attested once
                // nothing follows it, below: it stays there a while.
                if attesting == Attesting::Now {
                    self.attest();
                }
                Ok(())
            }
            Event::Forged(forged) => {
                self.equip(forged);
                Ok(())
            }
        };
        self.restock();
        // Whatever made its view idle leaves the state where it is.
        if self.attestations.owed() && self.idle() {
            self.attest();
        }
        if let Err(rejection) = handled {
            // Signed by its sender, but not in this epoch's domain.
            if let (Some(from), Rejection::Forged(signer) | Rejection::Stranger(signer)) =
                (sender, rejection)
                && signer == from
            {
                self.hand_off(from);
            }
            self.effects.reject(rejection);
        }
        // Ancestors first, so that any prefix of the records makes sense.
        let mut records: Vec<Record> = mem::take(&mut self.learned)
            .into_iter()
            .map(Record::Block)
            .collect();
        for (view, block) in mem::take(&mut self.sealed) {
            if let Some(seal) = self.heard.get(&(view, block)) {
                records.push(Record::Seal(view, block, seal.clone()));
            }
        }
        let safety = self.safety();
        if before != safety {
            records.push(Record::Safety(safety));
        }
        records.extend(mem::take(&mut self.signed).into_iter().map(Record::Vote));
        if committed != self.committed {
            records.push(Record::Committed(self.committed.0, self.committed.1));
        }
        records.extend(
            mem::take(&mut self.made)
                .into_iter()
                .map(|(since, recipe)| Record::Leaf(since, recipe)),
        );
        Step::new(records, mem::take(&mut self.effects))
    }

    fn start(&mut self) {
        // Stopped at the end of its epoch: it takes the state there again,
        // and moves on if the committee certified it already.
        if self.ending.is_some() {
            self.effects.end(self.committed.0, self.annals.clone());
            if let Some(base) = self
                .base
                .clone()
                .filter(|base| base.block() == self.committed.0)
            {
                self.effects.certify(base);
            }
        }
        if self.view == View::GENESIS {
            if let Some(first) = View::GENESIS.next() {
                self.enter(first, Justify::Genesis);
            }
        } else {
            // Back in the view it was in, with the shares it cast there:
            // it counts them again, and waits for the blocks of the view,
            // which it asks again for.
            for vote in self.cast.clone() {
                self.count_vote(vote);
            }
            self.turn = Rank::TOP;
            self.wait(Wait::Rank);
            self.ask_again();
        }
    }

    fn receive(&mut self, from: NodeId, message: Message) -> Result<(), Rejection> {
        match message {
            Message::Proposal(proposal) => self.on_proposal(proposal),
            Message::Vote(vote) => self.on_vote(vote),
            Message::Certificate(certificate) => {
                certificate.verify(&self.config.committee, &self.known, self.config.domain)?;
                self.observe(certificate);
                Ok(())
            }
            Message::Fetch(id) => {
                if from == self.node() {
                    return Ok(());
                }
                // A block it no longer holds may be one a checkpoint let
                // go: the asker can take the state at it instead. None
                // holds the genesis block: a replica that awaits its
                // shard's state asks for it to learn the newest checkpoint.
                let answer = self.blocks.get(&id).map_or_else(
                    || self.base.clone().map(Message::Certified),
                    |block| Some(Message::Deliver(block.clone())),
                );
                if let Some(answer) = answer {
                    self.effects.send(To::One(from), answer);
                }
                Ok(())
            }
            Message::Forward(mut commands) => {
                commands.retain(|command| !self.lately.holds(command));
                self.take(commands);
                // Forwarded no further: the sender may be in another view,
                // and the two could pass commands back and forth for ever.
                self.propose();
                Ok(())
            }
            Message::Checkpoint(share) => {
                share.verify(&self.config.committee, self.config.domain)?;
                self.count(share);
                Ok(())
            }
            Message::Attestation(attestation) => {
                attestation.verify(&self.config.committee, self.config.domain)?;
                self.count_attestation(attestation);
                Ok(())
            }
            Message::Certified(certificate) => {
                certificate.verify(&self.config.committee, self.config.domain)?;
                if self.tally.adopt(&certificate) {
                    self.effects.certify(certificate);
                }
                Ok(())
            }
            // The replica follows the epochs a handoff shows: what is left
            // is to answer one from a replica further behind.
            Message::Handoff(successions, _) => {
                let theirs = successions.last().map_or(Epoch::FIRST, Succession::epoch);
                if theirs < self.epoch() {
                    self.hand_off(from);
                }
                Ok(())
            }
            // The state at a checkpoint is the replica's to send and take.
            Message::Want(..) | Message::Manifest(..) | Message::Chunk(..) => {
                Err(Rejection::Unwanted)
            }
            Message::Deliver(block) => {
                if !self.wanted.remove(&block.id()) {
                    return Err(Rejection::Unwanted);
                }
                let parent = block.parent();
                let extends = block.justify().view();
                self.store(block);
                // Its parent too, while the chain is newer than what it
                // decided: the chain up to a finalized block, or a block
                // another's key it does not know signed led it here, and
                // the key's introduction is further back.
                if extends > self.committed.1 {
                    self.trace(parent);
                }
                Ok(())
            }
        }
    }

    /// `checkpoint`, saying whether the epoch ends at its block: it does
    /// at the block that holds the change the replica decided, and the
    /// next epoch decides in the domain that change leads to.
    fn bound(&self, checkpoint: Checkpoint) -> Checkpoint {
        match &self.ending {
            Some(change) if checkpoint.block() == self.committed.0 => {
                checkpoint.ending(self.config.domain.next(change))
            }
            _ => checkpoint,
        }
    }

    /// Counts a valid checkpoint share, and has the driver take in the
    /// certificate it completes.
    fn count(&mut self, share: Share) {
        if let Some(certificate) = self.tally.count(share, self.config.committee.quorum()) {
            self.effects.certify(certificate);
        }
    }

    /// Attests the state the replica is at, by its clock now, to every
    /// replica.
    fn attest(&mut self) {
        let signing = (&self.config.key, self.config.domain);
        let node = self.node();
        let Some(attestation) = self.attestations.sign(signing, node, self.now) else {
            return;
        };
        self.effects
            .send(To::Others, Message::Attestation(attestation.clone()));
        self.count_attestation(attestation);
    }

    /// Counts a valid attestation, and has the driver take in the
    /// certificate of its own state it completes or freshens.
    fn count_attestation(&mut self, attestation: Attestation) {
        let need = self.config.committee.tolerance().one_honest();
        if let Some(certificate) = self
            .attestations
            .take(attestation, (self.config.domain, need))
        {
            self.effects.attest(certificate);
        }
    }

    // --- Views ---

    /// Moves to `view`, which `entered`, a notarization of the view
    /// before, lets it enter: its proposers' turns start over, and it
    /// proposes if its own comes at once.
    fn enter(&mut self, view: View, entered: Justify) {
        self.view = view;
        self.entered = entered;
        self.noted.clear();
        self.heard = self.heard.split_off(&(view, BlockId::GENESIS));
        self.cast
            .retain(|vote| vote.stage() == Stage::Finalize || vote.view().next() == Some(view));
        self.locked
            .retain(|(locked, _), _| locked.next() >= Some(view));
        self.turn = Rank::TOP;
        self.stalls = 0;
        self.handed.clear();
        self.wait(Wait::Rank);
        self.ask_again();
        self.offer();
        self.notarize_any();
    }

    /// Arms its timer in its view.
    fn wait(&mut self, wait: Wait) {
        self.effects.arm(Timer::new(self.view, wait));
    }

    /// Holds `commands`, from a client or another replica. When they
    /// rouse an idle view, one it holds no block of and had nothing to
    /// propose in, its ranks' turns, which passed with nothing to do,
    /// start again from the top: the top proposer, whom the commands reach
    /// too, proposes first, not every rank at once, which would split the
    /// shares and leave the view unfinalized.
    fn take(&mut self, commands: Vec<Vec<u8>>) {
        let idle = self.idle();
        self.hold(commands);
        // The top proposer proposes them at once instead.
        let top = self.ranking().top() == Some(self.node());
        if idle && !top && self.holds_unproposed(self.entered.block()) {
            self.turn = Rank::TOP;
            self.wait(Wait::Rank);
        }
    }

    /// Whether its view is idle: under way, with no block of it held and
    /// nothing to propose.
    fn idle(&self) -> bool {
        self.view != View::GENESIS
            && self.ending.is_none()
            && !self.holds_unproposed(self.entered.block())
            && !self.blocks.values().any(|block| block.view() == self.view)
    }

    /// Keeps `commands` until they are decided.
    fn hold(&mut self, commands: Vec<Vec<u8>>) {
        for command in commands {
            if !self.pending.contains(&command) {
                self.pending.push(command);
            }
        }
    }

    /// Proposes in its view when its turn came, or hands the commands it
    /// holds that no block proposes yet to the view's proposers. It
    /// offers on entering a view and as turns come; a command submitted
    /// is forwarded alone.
    fn offer(&mut self) {
        self.offer_of(|_| true);
    }

    /// [`Self::offer`], forwarding only the commands `picked` picks.
    fn offer_of(&mut self, picked: impl Fn(&Vec<u8>) -> bool) {
        if self.view == View::GENESIS || self.ending.is_some() {
            // Not started: it enters its first view, and offers, then. Or
            // ended: the next committee decides the commands.
            return;
        }
        self.propose();
        let proposed = self.proposed(self.entered.block());
        let commands: Vec<(Digest, &Vec<u8>)> = self
            .pending
            .iter()
            .filter(|command| picked(command) && !proposed.contains(command))
            .map(|command| (Digest::of(command), command))
            .collect();
        drop(proposed);
        let me = self.node();
        let ranking = self.ranking();
        for (_, proposer) in ranking.proposers().filter(|(_, them)| *them != me) {
            let unsent = self.forwarded.unsent(proposer, &commands);
            if !unsent.is_empty() {
                self.effects
                    .send(To::One(proposer), Message::Forward(unsent));
            }
        }
    }

    /// Its timer in `view` expired, if it is still in it: the next rank's
    /// turn comes, or, after the last, the view stalled, and it sends
    /// again what it sent, in case it was lost, and asks again for the
    /// blocks it lacks.
    fn expire(&mut self, view: View) {
        if view != self.view {
            return;
        }
        let last = self.ranking().proposers().map(|(rank, _)| rank).last();
        match Rank::new(self.turn.get().saturating_add(1)).filter(|next| Some(*next) <= last) {
            Some(next) => self.take_turn(next, last),
            None => self.stall(last),
        }
    }

    /// The turn of `next` comes, of ranks up to `last`.
    fn take_turn(&mut self, next: Rank, last: Option<Rank>) {
        self.turn = next;
        self.propose();
        self.notarize_any();
        self.wait_after(next, last);
    }

    /// Arms its timer for what follows the turn of `rank`, of ranks up to
    /// `last`: the next rank's turn, or after the last, a stall.
    fn wait_after(&mut self, rank: Rank, last: Option<Rank>) {
        self.wait(if Some(rank) < last {
            Wait::Rank
        } else {
            Wait::Stall(self.stalls)
        });
    }

    /// Its view stalled: it sends again what it sent, in case it was lost,
    /// asks again for the blocks it lacks, and the ranks take their turns
    /// again, now to propose even an empty block, to finalize those before.
    fn stall(&mut self, last: Option<Rank>) {
        // A handoff may have been lost, and a committee that needs the
        // replica it went to stays in its view. So may a command it
        // forwarded: it forwards each again.
        self.handed.clear();
        self.forwarded.forget();
        // So may a key it asked for: its driver may have had no
        // randomness, or no replica yet to hand the key to. It asks
        // again, here for the keys it lost, and for a new one as it
        // restocks after the event; whichever comes second of a new key
        // asked twice is dropped.
        self.forging = Forging::Idle;
        for (since, recipe) in &self.awaiting {
            self.effects.forge(Forge::Again(*since, *recipe));
        }
        for vote in &self.cast {
            self.effects.send(To::Others, Message::Vote(vote.clone()));
        }
        for (_, id) in &self.noted {
            if let (Some(seal), Some(block)) =
                (self.heard.get(&(self.view, *id)), self.blocks.get(id))
            {
                let proposal = Proposal::sealed(block.clone(), seal.clone());
                self.effects.send(To::Others, Message::Proposal(proposal));
            }
        }
        // Those left in the view before catch up on the notarization it
        // left on, and those that lag on the newest finalization: what
        // they decide sets who proposes.
        if let Justify::Certified(certificate) = &self.entered {
            self.effects
                .send(To::Others, Message::Certificate(certificate.clone()));
        }
        if let Some(certificate) = &self.finalized {
            self.effects
                .send(To::Others, Message::Certificate(certificate.clone()));
        }
        self.ask_again();
        // No later checkpoint makes up for a lost share of the one that
        // ends the epoch.
        if let (Some(_), Some(share)) = (&self.ending, &self.shared) {
            self.effects
                .send(To::Others, Message::Checkpoint(share.clone()));
        }
        self.stalls = self.stalls.saturating_add(1);
        self.turn = Rank::TOP;
        self.offer();
        self.notarize_any();
        self.wait_after(Rank::TOP, last);
        // A committee that decides nothing makes no blocks: attesting
        // again shows the state is still fresh.
        self.attest();
    }

    // --- Notarization and finalization ---

    /// Learns of `certificate`, a valid one: a finalization, or a
    /// notarization that `n - p` fast votes make, decides its block, and a
    /// notarization may move it on to the next view.
    fn observe(&mut self, certificate: Certificate) {
        let (view, block) = (certificate.view(), certificate.block());
        // Of a view it decided, a notarization may still move it on: it
        // may have learned the decision first.
        let decided = view <= self.committed.1;
        if !decided {
            self.trace(block);
        }
        if certificate.finalizes(self.config.committee.tolerance()) && !decided {
            if self
                .finalized
                .as_ref()
                .is_none_or(|newest| newest.view() < view)
            {
                self.finalized = Some(certificate.clone());
            }
            self.decide_finalized();
        }
        if let Stage::Notarize(_) = certificate.stage() {
            self.notarized(certificate);
        }
    }

    /// Learns that `certificate`, a notarization, notarizes its block. Of
    /// its view or a later one, it leaves its view for the one after, on
    /// that block, once it sees the block unlocked; until then it holds
    /// the notarization. Of the view before its own, after a restart, the
    /// notarization is what it entered on.
    fn notarized(&mut self, certificate: Certificate) {
        let (view, block) = (certificate.view(), certificate.block());
        let ahead = view >= self.view;
        let entered = view.next() == Some(self.view) && self.entered.view() < view;
        if !ahead && !entered {
            return;
        }
        let Some(unlocked) = self.unlock(&certificate) else {
            drop(self.locked.insert((view, block), certificate));
            return;
        };
        drop(self.locked.remove(&(view, block)));
        if ahead && let Some(next) = view.next() {
            self.leave((view, block));
            self.enter(next, Justify::Certified(unlocked));
        } else {
            // Restarted in its view, it learns again what it entered on,
            // and may propose on it.
            self.entered = Justify::Certified(unlocked);
            self.offer();
        }
    }

    /// The notarization `certificate` with the fast votes that unlock its
    /// block, if those it holds and those the certificate carries do: none
    /// if its own unlock it.
    fn unlock(&self, certificate: &Certificate) -> Option<Certificate> {
        let tolerance = self.config.committee.tolerance();
        let view = certificate.view();
        let Stage::Notarize(_) = certificate.stage() else {
            return None;
        };
        // The view is ranked on the chain the block extends.
        let top = self
            .blocks
            .get(&certificate.block())
            .and_then(|block| self.ranking_on(view, block.parent()).ok())
            .and_then(|ranking| ranking.at(Rank::TOP));
        if certificate.unlocked(tolerance, top) {
            return Some(certificate.clone());
        }
        let backing: Vec<Backing> = self.backing(view, top);
        let backed = certificate.clone().backed(backing);
        backed.unlocked(tolerance, top).then_some(backed)
    }

    /// The fast votes it holds for blocks of `view`: the shares marked fast
    /// it counted, and the proposals of blocks of the top rank it heard,
    /// with `top` the view's top proposer.
    fn backing(&self, view: View, top: Option<NodeId>) -> Vec<Backing> {
        let shares = self
            .votes
            .range((view, Stage::Notarize(Rank::TOP), BlockId::GENESIS)..)
            .take_while(|((of, _, _), _)| *of == view)
            .flat_map(|(_, voters)| voters.values())
            .filter(|vote| vote.mark() == Mark::Fast)
            .cloned()
            .map(Backing::Vote);
        let tops = self
            .heard
            .range((view, BlockId::GENESIS)..)
            .take_while(|((of, _), _)| *of == view)
            // The top proposer holds no other rank: its blocks are of the
            // top rank.
            .filter(|(_, seal)| Some(seal.proposer()) == top)
            .map(|((_, id), seal)| Backing::Top(*id, seal.clone()));
        shares.chain(tops).collect()
    }

    /// Takes up again the notarizations of `view` it held, which the fast
    /// votes it just counted may unlock.
    fn unlock_held(&mut self, view: View) {
        let held: Vec<Certificate> = self
            .locked
            .range((view, BlockId::GENESIS)..)
            .take_while(|((of, _), _)| *of == view)
            .map(|(_, certificate)| certificate.clone())
            .collect();
        for certificate in held {
            self.notarized(certificate);
        }
    }

    /// Leaves its view on `block` of `view`, notarized: when that is its
    /// view, undecided, and it shared notarization for no other block
    /// there, it shares finalization for it. A view the fast path decided
    /// needs no finalization.
    fn leave(&mut self, (view, block): (View, BlockId)) {
        let alone = self.noted.iter().all(|(_, noted)| *noted == block);
        if !alone || view != self.view || view <= self.committed.1 || self.ending.is_some() {
            return;
        }
        let vote = Vote::sign(
            &self.signer(),
            self.config.domain,
            self.node(),
            (self.view, Stage::Finalize, Mark::Plain),
            block,
        );
        self.cast_vote(vote);
    }

    /// Sends `vote`, its own, to every replica, and counts it. The view
    /// it is in, and the shares it cast there, are durable before the
    /// vote leaves.
    fn cast_vote(&mut self, vote: Vote) {
        self.effects.send(To::Others, Message::Vote(vote.clone()));
        self.cast.push(vote.clone());
        self.signed.push(vote.clone());
        self.count_vote(vote);
    }

    /// Shares notarization for the blocks of its view it may: as many
    /// ranks as it may, the lowest first.
    fn notarize_any(&mut self) {
        let mut candidates: Vec<(Rank, BlockId)> = self
            .blocks
            .values()
            .filter(|block| block.view() == self.view)
            .map(|block| (block.rank(), block.id()))
            .collect();
        // The lowest rank first: its first share is its fast vote.
        candidates.sort_unstable();
        for (_, id) in candidates {
            // Most blocks are not fit yet, or not fit at all: one that
            // never will be was rejected as it came.
            let _unfit: Result<(), Rejection> = self.notarize(id);
        }
    }

    /// Shares notarization for block `id`, which it holds, if it may.
    fn notarize(&mut self, id: BlockId) -> Result<(), Rejection> {
        let block = self.blocks.get(&id).ok_or(Rejection::Unwanted)?;
        self.check_notarize(block)?;
        let (view, rank) = (block.view(), block.rank());
        // Its first share of a view is its fast vote.
        let mark = if self.noted.is_empty() {
            Mark::Fast
        } else {
            Mark::Plain
        };
        // A second share for the top rank, its proposer having equivocated,
        // has no leaf of its own: it signs it with its identity key.
        let again = self.noted.iter().any(|(of, _)| *of == rank);
        let _noted = self.noted.insert((rank, id));
        let at = (view, Stage::Notarize(rank), mark);
        let vote = if again {
            Vote::sign(&self.config.key, self.config.domain, self.node(), at, id)
        } else {
            Vote::sign(&self.signer(), self.config.domain, self.node(), at, id)
        };
        self.cast_vote(vote);
        Ok(())
    }

    /// Whether this replica may share notarization for `block`, a valid
    /// one it holds: in its own view, once its rank's turn came, once for
    /// the block; of a rank after the top, once for the rank and for no
    /// rank that proposed twice; above no lower rank it holds a block of
    /// that did not, and not dated more than [`DRIFT`] past its clock.
    /// Of the top rank it shares for every block, as in Banyan: should its
    /// proposer equivocate, the block most fast votes back must be
    /// notarized for the view to be unlocked.
    fn check_notarize(&self, block: &Block) -> Result<(), Rejection> {
        if self.ending.is_some() {
            return Err(Rejection::Ended(self.epoch()));
        }
        let (view, rank) = (block.view(), block.rank());
        if view != self.view {
            return Err(Rejection::OtherView(view, self.view));
        }
        if rank > self.turn {
            return Err(Rejection::Untimely(view, rank));
        }
        let once = rank == Rank::TOP
            || !(self.noted.iter().any(|(of, _)| *of == rank) || self.disqualified(rank));
        if self.noted.contains(&(rank, block.id())) || !once {
            return Err(Rejection::Voted(view, rank));
        }
        if self.outranked(rank) {
            return Err(Rejection::Outranked(view, rank));
        }
        if block.time() > self.now.after(DRIFT) {
            return Err(Rejection::Early(block.time(), self.now));
        }
        Ok(())
    }

    /// Whether it holds a block of its view of a rank below `rank`, of a
    /// proposer that did not equivocate.
    fn outranked(&self, rank: Rank) -> bool {
        self.blocks.values().any(|block| {
            block.view() == self.view && block.rank() < rank && !self.disqualified(block.rank())
        })
    }

    /// Whether it holds two blocks of `rank` in its view: their proposer
    /// equivocated.
    fn disqualified(&self, rank: Rank) -> bool {
        self.blocks
            .values()
            .filter(|block| block.view() == self.view && block.rank() == rank)
            .nth(1)
            .is_some()
    }

    /// Counts a vote of a view it did not decide yet. Shares go to every
    /// replica, so those of a decided view still come, and are of no use.
    fn on_vote(&mut self, vote: Vote) -> Result<(), Rejection> {
        if vote.view() <= self.committed.1 {
            return Ok(());
        }
        vote.verify(&self.config.committee, &self.known, self.config.domain)?;
        self.count_vote(vote);
        Ok(())
    }

    /// Counts a valid vote, and takes in the certificate it completes. A
    /// fast vote may also unlock a notarization it holds.
    fn count_vote(&mut self, vote: Vote) {
        let (view, stage, block) = (vote.view(), vote.stage(), vote.block());
        let fast = vote.mark() == Mark::Fast;
        let votes = self.votes.entry((view, stage, block)).or_default();
        drop(votes.insert(vote.voter(), vote));
        if votes.len() >= self.config.committee.quorum() {
            let marked = votes
                .values()
                .filter(|share| share.mark() == Mark::Fast)
                .map(Vote::voter)
                .collect();
            let ballots = votes
                .iter()
                .map(|(voter, share)| (*voter, share.ballot().clone()))
                .collect();
            let certificate = Certificate::new((view, stage), block, ballots).marked(marked);
            self.observe(certificate);
        }
        if fast {
            self.unlock_held(view);
        }
    }

    /// Forgets what the views up to `view`, decided, can no longer move
    /// on.
    fn forget_before(&mut self, view: View) {
        self.cast.retain(|vote| vote.view() > view);
        if let Some(next) = view.next() {
            let first = (next, Stage::Notarize(Rank::TOP), BlockId::GENESIS);
            self.votes = self.votes.split_off(&first);
        }
    }

    /// Decides the newest block a quorum finalized, once it holds the
    /// blocks up to it.
    fn decide_finalized(&mut self) {
        if let Some(target) = self
            .finalized
            .as_ref()
            .filter(|finalized| finalized.view() > self.committed.1)
            .map(Certificate::block)
        {
            self.decide(target);
        }
    }

    /// Decides `target` and its undecided ancestors, oldest first, once it
    /// has all their bodies.
    /// A change ends the chain: it decides nothing after the first block
    /// that holds one the committee admits.
    fn decide(&mut self, target: BlockId) {
        if self.ending.is_some() {
            return;
        }
        let mut chain = Vec::new();
        let mut id = target;
        while id != self.committed.0 {
            let Some(block) = self.blocks.get(&id) else {
                self.want(id);
                return;
            };
            if block.view() <= self.committed.1 {
                // Decided already, or not a descendant of the last decided
                // block, which only a quorum with more than a third faulty
                // can certify.
                return;
            }
            id = block.parent();
            chain.push(block.clone());
        }
        let mut decided = Vec::new();
        for block in chain.into_iter().rev() {
            self.ending = self.change_in(&block);
            if self.ending.is_some() {
                decided.push(block);
                break;
            }
            decided.push(block);
        }
        let Some(last) = decided.last() else {
            return;
        };
        self.committed = (last.id(), last.view());
        self.forget_before(last.view());
        for block in decided {
            self.pending
                .retain(|command| !block.commands().contains(command));
            self.forwarded.decided(&block);
            self.lately.note(&block);
            self.exposures
                .retain(|proof| !block.commands().contains(proof));
            self.take_turns(&block);
            self.effects.decide(block, self.annals.clone());
        }
        if self.ending.is_some() {
            self.effects.end(self.committed.0, self.annals.clone());
        }
        self.take_up();
    }

    /// Holds the change a quorum of the committee endorsed in the decided
    /// blocks, if one did and none ended the epoch yet, to offer as any
    /// other command: every replica that decided alike holds the same
    /// bytes, so the leader proposes it once.
    fn take_up(&mut self) {
        if self.ending.is_some() {
            return;
        }
        if let Some(change) = self.annals.endorsed(&self.config.committee) {
            self.hold(vec![Order::Change(change).encode()]);
        }
    }

    /// Records the turns that `block`, the next decided block, shows. A
    /// block that ends the epoch starts the record afresh: the next epoch
    /// draws from its own committee, from its first view on, and its
    /// replicas start from the state at that block.
    fn take_turns(&mut self, block: &Block) {
        if self.change_in(block).is_some() {
            self.annals = Annals::default();
            self.reknow();
        } else {
            let (committee, domain) = (&self.config.committee, self.config.domain);
            self.annals.record(committee, domain, self.epoch(), block);
        }
    }

    /// Asks again for every block it lacks, in case the answers were
    /// lost: once in each view, and as its view stalls.
    fn ask_again(&mut self) {
        for id in &self.wanted {
            self.effects.send(To::Others, Message::Fetch(*id));
        }
    }

    /// Asks for block `id` unless it holds it.
    fn trace(&mut self, id: BlockId) {
        if !self.blocks.contains_key(&id) {
            self.want(id);
        }
    }

    fn want(&mut self, id: BlockId) {
        if id != BlockId::GENESIS && self.wanted.insert(id) {
            self.effects.send(To::Others, Message::Fetch(id));
        }
    }

    fn store(&mut self, block: Block) {
        let id = block.id();
        let _known: bool = self.wanted.remove(&id);
        let view = block.view();
        if let Entry::Vacant(entry) = self.blocks.entry(id) {
            self.learned.push(block.clone());
            let _stored: &mut Block = entry.insert(block);
            self.hear(id);
        }
        // A notarization of a block it lacked waited for it: the block's
        // parent ranks its view, and so tells whose seal unlocks it.
        if self.locked.contains_key(&(view, id)) {
            self.unlock_held(view);
        }
        self.decide_finalized();
    }

    // --- Proposing ---

    /// What signs its proposals and votes.
    fn signer(&self) -> Signer<'_, impl Fn(View, &lms::Public) -> bool + '_> {
        let node = self.node();
        Signer::new(&self.config.key, &self.leaves, move |since, root| {
            self.annals.introduces(node, since, root)
        })
    }

    /// Asks for a new LMS key when its newest runs short of views, or it
    /// holds none, unless it asked already or the epoch is ending.
    fn restock(&mut self) {
        if self.forging == Forging::Idle && self.ending.is_none() && self.leaves.short(self.view) {
            self.forging = Forging::Asked;
            self.effects.forge(Forge::Fresh);
        }
    }

    /// The latest view it is in, signed in, or holds a key of its own
    /// from: a new key starts after it.
    fn unsigned(&self) -> View {
        [
            Some(self.view),
            Some(self.proposed),
            self.leaves.last(),
            self.known.last(self.node()),
        ]
        .into_iter()
        .flatten()
        .max()
        .unwrap_or(View::GENESIS)
    }

    /// Takes `forged`, the key it asked for: a new one it starts in a
    /// view after any it signed in and any key of its own known, or one
    /// it made before and lost as it stopped. It introduces the key
    /// unless the decided blocks already do; a key it asked to have made
    /// again in an epoch that has since ended it drops, and so a new key
    /// that answers an ask another key answered.
    fn equip(&mut self, forged: Forged) {
        let (again, recipe, secret) = forged.into_parts();
        let since = if let Some(since) = again {
            if self.awaiting.remove(&since).is_none() {
                return;
            }
            since
        } else {
            if self.forging == Forging::Idle {
                // Made for an ask that a key answered already.
                return;
            }
            self.forging = Forging::Idle;
            let Some(since) = self.unsigned().next() else {
                return;
            };
            self.made.push((since, recipe));
            since
        };
        let public = secret.public();
        self.leaves.hold(since, recipe, secret);
        if !self.annals.introduces(self.node(), since, &public) {
            let introduction = Introduction::sign(
                &self.config.key,
                self.config.domain,
                self.node(),
                since,
                public,
            );
            self.hold(vec![Order::Introduce(introduction).encode()]);
            self.offer();
        }
    }

    /// Proposes a block in its view, once, when its turn came, it holds
    /// no block of a lower rank that did not equivocate, and there is
    /// something to decide: commands that no block it would extend holds,
    /// or, once its view stalled, the blocks it extends. A proposer with
    /// nothing to decide leaves its view idle.
    fn propose(&mut self) {
        let view = self.view;
        if self.proposed >= view
            || self.ending.is_some()
            || self.entered.view().next() != Some(view)
        {
            return;
        }
        let ranking = match self.ranking_on(view, self.entered.block()) {
            Ok(ranking) => ranking,
            Err(Unranked::Lacking(id)) => {
                self.want(id);
                return;
            }
            Err(Unranked::Astray) => return,
        };
        let Some(rank) = ranking.of(self.node()) else {
            return;
        };
        // A proposal of the top rank is its proposer's fast vote: after a
        // share, it would be its second.
        if rank > self.turn || self.outranked(rank) || (rank == Rank::TOP && !self.noted.is_empty())
        {
            return;
        }
        let mut commands = self.unproposed(self.entered.block());
        // Once its view stalled, it proposes even nothing: the blocks
        // before may have been notarized and not finalized, and a block
        // after them finalizes them.
        let stalled = self.stalls > 0 && self.entered.block() != self.committed.0;
        if commands.is_empty() && !stalled {
            return;
        }
        commands.extend(self.unexposed(self.entered.block()));
        self.proposed = view;
        let block = Block::new((view, rank), self.entered.clone(), self.now, commands);
        let proposal = Proposal::sign(&self.signer(), self.config.domain, self.node(), block);
        self.effects
            .send(To::Others, Message::Proposal(proposal.clone()));
        // It notarizes its own block like any replica.
        if let Err(rejection) = self.on_proposal(proposal) {
            self.effects.reject(rejection);
        }
    }

    /// The pending commands that neither `tip` nor its undecided ancestors
    /// hold.
    fn unproposed(&self, tip: BlockId) -> Vec<Vec<u8>> {
        self.unheld(tip, &self.pending)
    }

    /// The proofs of equivocation it holds that neither `tip` nor its
    /// undecided ancestors hold.
    fn unexposed(&self, tip: BlockId) -> Vec<Vec<u8>> {
        self.unheld(tip, &self.exposures)
    }

    /// The orders of `orders` that neither `tip` nor its undecided
    /// ancestors hold.
    fn unheld(&self, tip: BlockId, orders: &[Vec<u8>]) -> Vec<Vec<u8>> {
        let proposed = self.proposed(tip);
        orders
            .iter()
            .filter(|order| !proposed.contains(order))
            .cloned()
            .collect()
    }

    /// Whether it holds a command that neither `tip` nor its undecided
    /// ancestors hold: [`Self::unproposed`] is not empty, without the
    /// copies.
    fn holds_unproposed(&self, tip: BlockId) -> bool {
        let proposed = self.proposed(tip);
        self.pending
            .iter()
            .any(|command| !proposed.contains(command))
    }

    /// The orders of `tip` and its undecided ancestors.
    fn proposed(&self, tip: BlockId) -> BTreeSet<&Vec<u8>> {
        let mut proposed = BTreeSet::new();
        let mut id = tip;
        while let Some(block) = self.blocks.get(&id).filter(|_| id != self.committed.0) {
            proposed.extend(block.commands().iter());
            id = block.parent();
        }
        proposed
    }

    /// Holds proof that the proposer of `block`, of `view`, equivocated,
    /// to propose: if it heard the proposer seal another block there.
    fn expose(&mut self, (view, block): (View, BlockId), seal: &Seal) {
        let other = self
            .heard
            .range((view, BlockId::GENESIS)..)
            .take_while(|((heard, _), _)| *heard == view)
            .find(|((_, id), other)| *id != block && other.proposer() == seal.proposer());
        let proof = other.and_then(|((_, id), other)| {
            Equivocation::new(view, (block, seal.clone()), (*id, other.clone()))
        });
        if let Some(proof) = proof.map(|proof| Order::Equivocate(proof).encode())
            && !self.exposures.contains(&proof)
        {
            self.exposures.push(proof);
        }
    }

    fn on_proposal(&mut self, proposal: Proposal) -> Result<(), Rejection> {
        let parent = proposal.extends();
        let opened = proposal.open(
            &self.config.committee,
            &self.known,
            self.config.domain,
            |view| {
                self.ranking_on(view, parent)
                    .map_err(|unranked| match unranked {
                        Unranked::Lacking(_) => Rejection::Unranked(view),
                        Unranked::Astray => Rejection::Unjustified(view),
                    })
            },
        );
        let (block, seal) = match opened {
            Ok(opened) => opened,
            Err(rejection @ Rejection::Unranked(view)) => {
                // It ranks the view by the turns of the chain the proposal
                // extends: it fetches the blocks it lacks, back to the
                // last it decided.
                if let Err(Unranked::Lacking(id)) = self.ranking_on(view, parent) {
                    self.want(id);
                }
                return Err(rejection);
            }
            Err(rejection @ Rejection::Unintroduced(..)) => {
                // Signed with a key a block it does not hold introduced:
                // it fetches the blocks the proposal extends, back to the
                // last it decided, and hears the keys they introduce.
                self.trace(parent);
                return Err(rejection);
            }
            Err(rejection) => return Err(rejection),
        };
        if let Justify::Certified(certificate) = block.justify().clone() {
            self.observe(certificate);
        }
        let id = block.id();
        if block.view() >= self.view {
            self.expose((block.view(), id), &seal);
            if self.heard.insert((block.view(), id), seal).is_none() {
                self.sealed.push((block.view(), id));
            }
        }
        let (view, rank) = (block.view(), block.rank());
        let top = rank == Rank::TOP;
        self.store(block);
        // A block of the top rank is its proposer's fast vote, which may
        // unlock a notarization it holds.
        if top {
            self.unlock_held(view);
        }
        let notarized = match self.notarize(id) {
            // It shares for the block once its rank's turn comes, if no
            // lower rank's block came first.
            Err(Rejection::Untimely(..)) => Ok(()),
            other => other,
        };
        // A second block of a rank shows its proposer equivocated: the
        // blocks of the ranks after it it held back may be fit now.
        if matches!(notarized, Err(Rejection::Voted(..))) || self.disqualified(rank) {
            self.notarize_any();
        }
        // A lower rank's block may keep it from proposing now.
        self.propose();
        notarized
    }
}

mod annals;
mod forwarded;
mod lately;
mod leaves;
mod message;
mod schedule;
#[cfg(test)]
mod sim;
mod step;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod trace;
