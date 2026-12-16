//! Checkpoints: the state a shard's decided blocks made, every so many
//! blocks, and the committee's word for it.
//!
//! Every honest replica decides the same blocks and applies them alike,
//! so at every [`Interval`] of decided blocks each holds the same state.
//! Each signs a [`Checkpoint`] naming that state by its [`StateRoot`], and
//! a quorum of those [`Share`]s is a [`CheckpointCertificate`]: the
//! committee's word that the shard's state at that height has that root.
//! A replica whose own root differs from a certified one has diverged:
//! its state is not the shard's, and it must stop.
//!
//! A vote certifies a block before anyone applies it, so it cannot speak
//! for the state after it. Checkpoints speak for the state, apart from the
//! votes, every so often.
//!
//! A root names the state in chunks: a head, all that is not a key, then
//! the shard's keys as [`oleaph_storage::KvState::chunks`] cuts them, by
//! what the keys are, so that a write changes the chunk that holds it and
//! no other far from it. Every replica holding the same state cuts it
//! byte for byte alike. Each chunk is named by its hash, and the state by
//! the root over its chunks' hashes, its [`Manifest`], so that a replica
//! catching up can take each chunk from anyone and check it. A chunk the
//! blocks since the last checkpoint did not write is the one that
//! checkpoint named: a replica cuts and keeps only the chunks they wrote,
//! and one catching up takes only those its own states lack.

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::num::NonZeroU64;
use std::ops::Range;

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::{NodeId, Peer};
use oleaph_crypto::{Signature, SigningKey};
use oleaph_shard::ShardState;

use crate::attest::Certificate;
use crate::chain::vote::BlockId;
use crate::committee::{ChangeCertificate, Committee, Domain, Vouchers};
use crate::rejection::Rejection;
pub use crate::view::Height;
use crate::view::{Epoch, View};
use crate::wire::{
    put_count, put_node, put_signature, put_view, read_count, read_node, read_signature, read_view,
};

/// What a checkpoint share's signature is over, after the domain.
const SHARE: &[u8] = b"oleaph-bft checkpoint";

/// How many heights past the last certified one a replica keeps each
/// member's shares for, the lowest first: a faulty member cannot fill its
/// memory with shares for heights the shard will not reach for long, and
/// an honest one is never that far ahead.
const AHEAD: usize = 4;

/// How many decided blocks apart checkpoints are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Interval(NonZeroU64);

impl Interval {
    /// Two thousand blocks.
    ///
    /// A checkpoint stops a replica while it cuts and hashes the chunks
    /// the blocks since the last one wrote, a millisecond or so a chunk;
    /// writing them goes on behind. Writes spread over the whole state
    /// make every chunk new: about 190 ms for a shard at the 128 MiB split
    /// ceiling, which spread over two thousand blocks is about 2% of a
    /// committee in one region deciding a block every 5 ms. The
    /// blocks since the last certified checkpoint are what a replica that
    /// fell behind can take one by one, at tens of microseconds each,
    /// rather than the whole state, which costs it seconds to rebuild;
    /// the longer that stretch, the fewer replicas need the state. A
    /// restart replays at most that many blocks.
    pub const DEFAULT: Self = Self(NonZeroU64::new(2000).unwrap());

    /// Every `blocks` blocks.
    #[must_use]
    pub const fn new(blocks: NonZeroU64) -> Self {
        Self(blocks)
    }

    /// Whether a checkpoint falls at `height`.
    #[must_use]
    pub const fn at(self, height: Height) -> bool {
        height.get() != 0 && height.get().is_multiple_of(self.0.get())
    }
}

/// Names a shard's state: a hash of all of it, as
/// [`Manifest`] computes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StateRoot([u8; 32]);

impl StateRoot {
    /// Wraps the 32 bytes of a hash.
    #[must_use]
    pub const fn new(hash: [u8; 32]) -> Self {
        Self(hash)
    }

    /// The 32 bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

/// The state a shard kept at a checkpoint: how many heights it had
/// applied, and the root of the manifest of the state's chunks.
///
/// The attested root of a ledger says which the last before its height
/// was ([`Summary::kept`](crate::Summary::kept)): whoever holds the
/// committee's word for any later ledger can check the chunks of that
/// state as they come.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Milestone {
    height: Height,
    root: StateRoot,
}

impl Milestone {
    /// No state kept yet.
    pub const NONE: Self = Self {
        height: Height::ZERO,
        root: StateRoot::new([0; 32]),
    };

    /// The state of the manifest root `root`, kept at `height`.
    #[must_use]
    pub const fn new(height: Height, root: StateRoot) -> Self {
        Self { height, root }
    }

    /// The height the state was kept at.
    #[must_use]
    pub const fn height(self) -> Height {
        self.height
    }

    /// The root of the manifest of its chunks.
    #[must_use]
    pub const fn root(self) -> StateRoot {
        self.root
    }

    /// Writes it to `out`: the height, `u64`, and the root.
    ///
    /// # Errors
    ///
    /// When `out` fails.
    pub fn encode(self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        out.write_all(&self.height.get().to_le_bytes())?;
        out.write_all(self.root.as_bytes())
    }

    /// Reads what [`Milestone::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            height: Height::new(reader.read()?),
            root: StateRoot::new(reader.read()?),
        })
    }
}

/// Whether the epoch goes on after a checkpoint's block, or ends there.
///
/// The members sign it with the rest, so a certificate of the checkpoint
/// at the block that ends an epoch shows, to anyone who trusts that
/// epoch's committee, where the epoch ended and which domain the next one
/// decides in: what a replica that missed the end needs to follow on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Boundary {
    /// More blocks follow in the same epoch.
    Within,
    /// The block ends the epoch, and the next decides in this domain.
    Ends(Domain),
}

/// The tags of [`Boundary`] on the wire and in signatures.
const WITHIN: u8 = 0;
const ENDS: u8 = 1;

impl Boundary {
    fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        match self {
            Self::Within => out.write_all(&[WITHIN]),
            Self::Ends(next) => {
                out.write_all(&[ENDS])?;
                out.write_all(next.as_bytes())
            }
        }
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            WITHIN => Ok(Self::Within),
            ENDS => Ok(Self::Ends(Domain::new(reader.read()?))),
            _ => Err(DecodeError::Invalid),
        }
    }
}

/// The state of a shard once it decided `block`, of `view`, its block at
/// `height`: the state named by `root`, and whether the epoch ends there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Checkpoint {
    height: Height,
    block: BlockId,
    view: View,
    root: StateRoot,
    boundary: Boundary,
}

impl Checkpoint {
    /// The state named by `root`, after `block` of `view`, decided at
    /// `height`, with more blocks to follow in the epoch.
    #[must_use]
    pub const fn new(height: Height, block: BlockId, view: View, root: StateRoot) -> Self {
        Self {
            height,
            block,
            view,
            root,
            boundary: Boundary::Within,
        }
    }

    /// The same state, at the block that ends the epoch, the next deciding
    /// in `next`.
    #[must_use]
    pub const fn ending(self, next: Domain) -> Self {
        Self {
            boundary: Boundary::Ends(next),
            ..self
        }
    }

    /// Whether the epoch ends at its block.
    #[must_use]
    pub const fn boundary(&self) -> Boundary {
        self.boundary
    }

    /// Whether it names the same state as `other`, whatever each says of
    /// the epoch: the state a replica reaches knows nothing of epochs.
    #[must_use]
    pub fn names(&self, other: &Self) -> bool {
        (self.height, self.block, self.view, self.root)
            == (other.height, other.block, other.view, other.root)
    }

    /// How many blocks were decided.
    #[must_use]
    pub const fn height(&self) -> Height {
        self.height
    }

    /// The last of them.
    #[must_use]
    pub const fn block(&self) -> BlockId {
        self.block
    }

    /// The view of the last of them.
    #[must_use]
    pub const fn view(&self) -> View {
        self.view
    }

    /// The state they made.
    #[must_use]
    pub const fn root(&self) -> StateRoot {
        self.root
    }

    /// The bytes a share of it signs.
    fn statement(&self, domain: Domain) -> Vec<u8> {
        let mut statement = [domain.as_bytes().as_slice(), SHARE].concat();
        // Writing to a vector cannot fail.
        let _written = self.encode(&mut statement);
        statement
    }

    /// Writes it to `out`.
    ///
    /// # Errors
    ///
    /// When `out` fails.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.height.get().to_le_bytes())?;
        self.block.encode(out)?;
        put_view(out, self.view)?;
        out.write_all(&self.root.0)?;
        self.boundary.encode(out)
    }

    /// Reads what [`Self::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early or a part does not parse.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let height = Height::new(reader.read()?);
        let block = BlockId::decode(reader)?;
        let view = read_view(reader)?;
        let root = StateRoot(reader.read()?);
        let boundary = Boundary::decode(reader)?;
        Ok(Self {
            boundary,
            ..Self::new(height, block, view, root)
        })
    }
}

/// One member's word for a checkpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Share {
    checkpoint: Checkpoint,
    signer: NodeId,
    signature: Signature,
}

impl Share {
    /// `signer`'s share of `checkpoint`, signed with `key` in `domain`.
    #[must_use]
    pub fn sign(key: &SigningKey, domain: Domain, signer: NodeId, checkpoint: Checkpoint) -> Self {
        Self {
            checkpoint,
            signer,
            signature: key.sign(&checkpoint.statement(domain)),
        }
    }

    /// The checkpoint.
    #[must_use]
    pub const fn checkpoint(&self) -> &Checkpoint {
        &self.checkpoint
    }

    /// Who signed it.
    #[must_use]
    pub const fn signer(&self) -> NodeId {
        self.signer
    }

    /// The signer's signature on it.
    #[must_use]
    pub const fn signature(&self) -> &Signature {
        &self.signature
    }

    /// Checks that a member of `committee` signed it in `domain`.
    ///
    /// # Errors
    ///
    /// When the signer is not a member or the signature is not theirs.
    pub fn verify(&self, committee: &Committee, domain: Domain) -> Result<(), Rejection> {
        let statement = self.checkpoint.statement(domain);
        committee.check(self.signer, &statement, &self.signature)
    }

    pub(crate) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.checkpoint.encode(out)?;
        put_node(out, self.signer)?;
        put_signature(out, &self.signature)
    }

    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            checkpoint: Checkpoint::decode(reader)?,
            signer: read_node(reader)?,
            signature: read_signature(reader)?,
        })
    }
}

/// A quorum's word for a checkpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckpointCertificate {
    checkpoint: Checkpoint,
    signatures: BTreeMap<NodeId, Signature>,
}

impl CheckpointCertificate {
    /// The checkpoint `signatures` sign.
    #[must_use]
    pub const fn new(checkpoint: Checkpoint, signatures: BTreeMap<NodeId, Signature>) -> Self {
        Self {
            checkpoint,
            signatures,
        }
    }

    /// The checkpoint.
    #[must_use]
    pub const fn checkpoint(&self) -> &Checkpoint {
        &self.checkpoint
    }

    /// The height of the checkpoint.
    #[must_use]
    pub const fn height(&self) -> Height {
        self.checkpoint.height
    }

    /// The block after which it certifies the state.
    #[must_use]
    pub const fn block(&self) -> BlockId {
        self.checkpoint.block
    }

    /// The view of that block.
    #[must_use]
    pub const fn view(&self) -> View {
        self.checkpoint.view
    }

    /// The root of the state it certifies.
    #[must_use]
    pub const fn root(&self) -> StateRoot {
        self.checkpoint.root
    }

    /// Whether it certifies the state `checkpoint` names.
    #[must_use]
    pub fn certifies(&self, checkpoint: &Checkpoint) -> bool {
        self.checkpoint.names(checkpoint)
    }

    /// Whether the epoch ends at its block.
    #[must_use]
    pub const fn boundary(&self) -> Boundary {
        self.checkpoint.boundary
    }

    /// Whether it certifies a later checkpoint than `older` does.
    #[must_use]
    pub fn supersedes(&self, older: &Self) -> bool {
        self.height() > older.height()
    }

    /// Checks that a quorum of `committee` signed it in `domain`.
    ///
    /// # Errors
    ///
    /// When it has fewer signatures than a quorum, or one is not its
    /// signer's.
    pub fn verify(&self, committee: &Committee, domain: Domain) -> Result<(), Rejection> {
        let need = committee.quorum();
        let have = self.signatures.len();
        if have < need {
            return Err(Rejection::Short { have, need });
        }
        let statement = self.checkpoint.statement(domain);
        self.signatures
            .iter()
            .try_for_each(|(signer, signature)| committee.check(*signer, &statement, signature))
    }

    /// Writes it to `out`.
    ///
    /// # Errors
    ///
    /// When `out` fails, or it has more signatures than a count holds.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.checkpoint.encode(out)?;
        put_count(out, self.signatures.len())?;
        self.signatures.iter().try_for_each(|(signer, signature)| {
            put_node(out, *signer)?;
            put_signature(out, signature)
        })
    }

    /// Reads what [`Self::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early, a part does not parse, or a member
    /// signs twice.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let checkpoint = Checkpoint::decode(reader)?;
        let count = read_count(reader)?;
        let mut signatures = BTreeMap::new();
        for _ in 0..count {
            let signer = read_node(reader)?;
            if signatures.insert(signer, read_signature(reader)?).is_some() {
                return Err(DecodeError::Invalid);
            }
        }
        Ok(Self::new(checkpoint, signatures))
    }
}

/// How an epoch succeeded the one before.
///
/// It holds the change that epoch's committee made, and what shows the
/// change is the one that ended it, since a committee may consent to
/// more than one: either the checkpoint it certified at the block that
/// holds the change, or headers that more than `f` members of the
/// committee the change starts signed in the domain it leads to. A
/// member signs there only once the change ended the epoch before, and
/// a committee a quorum consented to has no more than `f` that lie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Succession {
    change: ChangeCertificate,
    shown: Shown,
    domain: Domain,
}

/// What shows that a change ended its epoch.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Shown {
    /// The committee before certified the state the epoch ended in.
    Ended(CheckpointCertificate),
    /// Members of the committee after signed headers in its domain.
    Entered(Certificate),
}

/// The byte that says a succession shows the end of the epoch before.
const ENDED: u8 = 1;

/// The byte that says a succession shows headers of the epoch it starts.
const ENTERED: u8 = 2;

impl Succession {
    /// The epoch `change` starts after `end`, unless `end` says no epoch
    /// ends at its block.
    #[must_use]
    pub fn new(change: ChangeCertificate, end: CheckpointCertificate) -> Option<Self> {
        match end.boundary() {
            Boundary::Ends(domain) => Some(Self {
                change,
                shown: Shown::Ended(end),
                domain,
            }),
            Boundary::Within => None,
        }
    }

    /// The epoch `change` starts, decided in `domain`, which the
    /// headers of `entered` show its committee went on to.
    #[must_use]
    pub const fn entered(change: ChangeCertificate, domain: Domain, entered: Certificate) -> Self {
        Self {
            change,
            shown: Shown::Entered(entered),
            domain,
        }
    }

    /// The epoch it starts.
    #[must_use]
    pub const fn epoch(&self) -> Epoch {
        self.change.epoch()
    }

    /// The change.
    #[must_use]
    pub const fn change(&self) -> &ChangeCertificate {
        &self.change
    }

    /// The committee it starts.
    #[must_use]
    pub const fn committee(&self) -> &Committee {
        self.change.committee()
    }

    /// Where each member of the committee it starts is.
    pub(crate) fn peers(&self) -> impl Iterator<Item = (NodeId, Peer)> + '_ {
        self.change.peers()
    }

    /// The state the epoch starts from, if the committee before
    /// certified it.
    #[must_use]
    pub const fn end(&self) -> Option<&CheckpointCertificate> {
        match &self.shown {
            Shown::Ended(end) => Some(end),
            Shown::Entered(_) => None,
        }
    }

    /// The domain the epoch decides in.
    #[must_use]
    pub const fn domain(&self) -> Domain {
        self.domain
    }

    /// Who decides the epoch: the committee it starts, in its domain.
    #[must_use]
    pub fn vouchers(&self) -> Vouchers {
        Vouchers::new(self.change.committee().clone(), self.domain)
    }

    /// Checks that the epoch before, `epoch` decided by `committee` in
    /// `domain`, made the change, that the change leads to the domain it
    /// names, and that what it shows is that committee's end of its
    /// epoch there, or the next committee's headers in it.
    ///
    /// # Errors
    ///
    /// When the change is not that committee's, or leads to another
    /// domain, or the checkpoint is not that committee's, or the headers
    /// are not those of more than `f` members of the committee it
    /// starts.
    pub fn verify(
        &self,
        committee: &Committee,
        domain: Domain,
        epoch: Epoch,
    ) -> Result<(), Rejection> {
        self.change.verify(committee, domain, epoch)?;
        if domain.next(&self.change) != self.domain {
            return Err(Rejection::Unended(self.epoch()));
        }
        match &self.shown {
            Shown::Ended(end) => end.verify(committee, domain),
            Shown::Entered(entered) => entered.verify(self.change.committee(), self.domain),
        }
    }

    /// Who decides after `successions`, and the epoch they decide, from
    /// `vouchers`, who decide `epoch`: each succession past `epoch`
    /// checked, in order, against the committee before it. Those not past
    /// `epoch` are passed over.
    ///
    /// # Errors
    ///
    /// When one does not follow from the committee before it.
    pub fn chain<'a>(
        vouchers: &Vouchers,
        epoch: Epoch,
        successions: impl IntoIterator<Item = &'a Self>,
    ) -> Result<(Epoch, Vouchers), Rejection> {
        let (mut at, mut deciding) = (epoch, vouchers.clone());
        for succession in successions {
            if succession.epoch() <= at {
                continue;
            }
            succession.verify(deciding.committee(), deciding.domain(), at)?;
            (at, deciding) = (succession.epoch(), succession.vouchers());
        }
        Ok((at, deciding))
    }

    /// Writes the change, then a byte that says what it shows, and that:
    /// the checkpoint that ends the epoch before, or the domain the
    /// change leads to and the headers signed in it.
    ///
    /// # Errors
    ///
    /// When a part is too long for its prefix, or `out` fails.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.change.encode(out)?;
        match &self.shown {
            Shown::Ended(end) => {
                out.write_all(&[ENDED])?;
                end.encode(out)
            }
            Shown::Entered(entered) => {
                out.write_all(&[ENTERED])?;
                out.write_all(self.domain.as_bytes())?;
                entered.encode(out)
            }
        }
    }

    /// Reads what [`Succession::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early or do not parse, or the checkpoint ends
    /// no epoch.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let change = ChangeCertificate::decode(reader)?;
        match reader.read::<u8>()? {
            ENDED => {
                let end = CheckpointCertificate::decode(reader)?;
                Self::new(change, end).ok_or(DecodeError::Invalid)
            }
            ENTERED => {
                let domain = Domain::new(reader.read()?);
                let entered = Certificate::decode(reader)?;
                Ok(Self {
                    change,
                    shown: Shown::Entered(entered),
                    domain,
                })
            }
            _ => Err(DecodeError::Invalid),
        }
    }
}

/// A replica's own checkpoints, until the committee certifies one at
/// their height.
#[derive(Debug, Clone, Default)]
pub(crate) struct Own(BTreeMap<Height, Checkpoint>);

impl Own {
    /// Keeps `checkpoint`, which the replica's state reached.
    pub(crate) fn take(&mut self, checkpoint: Checkpoint) {
        let _replaced = self.0.insert(checkpoint.height, checkpoint);
    }

    /// Forgets the checkpoints up to `certificate`'s height, and says how
    /// the one at its height compares.
    pub(crate) fn judge(&mut self, certificate: &CheckpointCertificate) -> Verdict {
        let at = certificate.height();
        let mine = self.0.get(&at).copied();
        self.0.retain(|height, _| *height > at);
        match mine {
            None => Verdict::Unknown,
            Some(mine) if certificate.certifies(&mine) => Verdict::Agrees,
            Some(mine) => Verdict::Differs(mine),
        }
    }
}

/// How a replica's own checkpoint compares with a certified one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// It has none at that height, or judged it already.
    Unknown,
    /// Its state is the one certified.
    Agrees,
    /// Its state is another: this one.
    Differs(Checkpoint),
}

/// The shares a replica collected, until a quorum certifies a checkpoint.
#[derive(Debug, Clone, Default)]
pub(crate) struct Tally {
    /// The newest certified checkpoint.
    certified: Option<CheckpointCertificate>,
    /// The first share of each member at each height past it.
    shares: BTreeMap<Height, BTreeMap<NodeId, Share>>,
}

impl Tally {
    /// A tally that counts only shares past `certified`.
    pub(crate) const fn since(certified: Option<CheckpointCertificate>) -> Self {
        Self {
            certified,
            shares: BTreeMap::new(),
        }
    }

    /// Takes in `certificate`, already verified, when it is newer than any
    /// it knows, and says whether it was.
    pub(crate) fn adopt(&mut self, certificate: &CheckpointCertificate) -> bool {
        if certificate.height() <= self.last() {
            return false;
        }
        self.shares = self.shares.split_off(&certificate.height());
        let _done = self.shares.remove(&certificate.height());
        self.certified = Some(certificate.clone());
        true
    }

    /// The height of the newest certified checkpoint.
    fn last(&self) -> Height {
        self.certified
            .as_ref()
            .map_or(Height::ZERO, |certified| certified.checkpoint.height)
    }

    /// Counts `share`, already verified, and returns the certificate it
    /// completes, if it does. A member's second share at a height counts
    /// for nothing, as do shares for heights already certified, or above
    /// the member's [`AHEAD`] lowest.
    pub(crate) fn count(&mut self, share: Share, quorum: usize) -> Option<CheckpointCertificate> {
        let checkpoint = share.checkpoint;
        let height = checkpoint.height;
        if height <= self.last() || !self.room(share.signer, height) {
            return None;
        }
        let at = self.shares.entry(height).or_default();
        let _first = at.entry(share.signer).or_insert(share);
        let signatures: BTreeMap<NodeId, Signature> = at
            .values()
            .filter(|other| other.checkpoint == checkpoint)
            .map(|other| (other.signer, other.signature.clone()))
            .collect();
        if signatures.len() < quorum {
            return None;
        }
        let certified = CheckpointCertificate::new(checkpoint, signatures);
        self.adopt(&certified).then_some(certified)
    }

    /// Whether `signer` may have a share at `height` counted: it has fewer
    /// than [`AHEAD`] heights waiting, or one higher, which then goes.
    fn room(&mut self, signer: NodeId, height: Height) -> bool {
        let mut waiting: Vec<Height> = self
            .shares
            .iter()
            .filter(|(_, shares)| shares.contains_key(&signer))
            .map(|(at, _)| *at)
            .collect();
        if waiting.contains(&height) {
            return true;
        }
        waiting.push(height);
        waiting.sort_unstable();
        match waiting.get(AHEAD) {
            None => true,
            Some(dropped) if *dropped == height => false,
            Some(dropped) => {
                if let Some(shares) = self.shares.get_mut(dropped) {
                    let _evicted = shares.remove(&signer);
                }
                true
            }
        }
    }
}

/// The key derivation context of chunk hashes. Fixed forever.
const CHUNK_CONTEXT: &str = "oleaph 2026-12 bft state chunk";

/// The key derivation context of state roots. Fixed forever.
const ROOT_CONTEXT: &str = "oleaph 2026-12 bft state root";

/// A part of the state at a checkpoint, as a replica catching up asks for
/// it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Part {
    /// Its manifest.
    Manifest,
    /// Its chunk of this index, from 0.
    Chunk(u32),
}

/// Names one chunk of a state: a hash of its bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ChunkHash([u8; 32]);

impl ChunkHash {
    /// The hash of `chunk`.
    #[must_use]
    pub fn of(chunk: &[u8]) -> Self {
        Self(
            *blake3::Hasher::new_derive_key(CHUNK_CONTEXT)
                .update(chunk)
                .finalize()
                .as_bytes(),
        )
    }

    /// The 32 bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

/// A state at a checkpoint in chunks, framed as one run of bytes:
///
/// ```text
/// chunks u32 | (length u64)* | chunk*
/// ```
///
/// Chunk 0 is the head, all that is not a key; the others are the shard's
/// keys as [`oleaph_storage::KvState::chunks`] cuts them.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Framed<'a> {
    lengths: &'a [u8],
    body: &'a [u8],
}

impl<'a> Framed<'a> {
    /// Frames `chunks`.
    pub(crate) fn frame(chunks: &[Vec<u8>]) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        put_count(&mut out, chunks.len())?;
        for chunk in chunks {
            let length = u64::try_from(chunk.len()).map_err(io::Error::other)?;
            out.write_all(&length.to_le_bytes())?;
        }
        chunks.iter().try_for_each(|chunk| out.write_all(chunk))?;
        Ok(out)
    }

    /// Reads the frame around `framed`, which must hold its chunks and no
    /// more.
    pub(crate) fn read(framed: &'a [u8]) -> Result<Self, DecodeError> {
        let (count, lengths, body) = Self::split(framed)?;
        let total = Self::spans(lengths)
            .try_fold(0_u64, |total, span| span.map(|span| total.max(span.end)))?;
        if count == 0 || u64::try_from(body.len()).ok() != Some(total) {
            return Err(DecodeError::Invalid);
        }
        Ok(Self { lengths, body })
    }

    /// The count, the lengths and what follows them.
    fn split(framed: &[u8]) -> Result<(u32, &[u8], &[u8]), DecodeError> {
        let mut reader = Reader::new(framed);
        let count = read_count(&mut reader)?;
        let width = usize::try_from(count)
            .ok()
            .and_then(|count| count.checked_mul(8))
            .and_then(|width| width.checked_add(4))
            .ok_or(DecodeError::Truncated)?;
        let lengths = framed.get(4..width).ok_or(DecodeError::Truncated)?;
        let body = framed.get(width..).ok_or(DecodeError::Truncated)?;
        Ok((count, lengths, body))
    }

    /// Where each chunk lies in the body, from the lengths.
    fn spans(lengths: &[u8]) -> impl Iterator<Item = Result<Range<u64>, DecodeError>> + '_ {
        let mut start = 0_u64;
        lengths.chunks_exact(8).map(move |length| {
            let mut bytes = [0; 8];
            bytes.copy_from_slice(length);
            let end = start
                .checked_add(u64::from_le_bytes(bytes))
                .ok_or(DecodeError::Invalid)?;
            let span = start..end;
            start = end;
            Ok(span)
        })
    }

    /// The chunks, in order.
    pub(crate) fn chunks(self) -> impl Iterator<Item = &'a [u8]> {
        Self::spans(self.lengths).map(move |span| {
            span.ok()
                .and_then(|span| {
                    let start = usize::try_from(span.start).ok()?;
                    let end = usize::try_from(span.end).ok()?;
                    self.body.get(start..end)
                })
                .unwrap_or_default()
        })
    }
}

/// The hash of each chunk of a shard's state at a checkpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    chunks: Vec<ChunkHash>,
}

impl Manifest {
    /// The manifest of `state` alone, in its chunks as
    /// [`ShardState::chunks`] cuts them.
    ///
    /// # Errors
    ///
    /// When a key or value is too long for its length prefix, which a
    /// state that took it in never holds.
    pub fn of(state: &ShardState) -> io::Result<Self> {
        Ok(Self::over(state.chunks()?.iter().map(Vec::as_slice)))
    }

    /// The manifest of `chunks`, in order.
    pub(crate) fn over<'a>(chunks: impl IntoIterator<Item = &'a [u8]>) -> Self {
        Self::named(chunks.into_iter().map(ChunkHash::of).collect())
    }

    /// The manifest of the chunks `chunks` name, in order.
    pub(crate) const fn named(chunks: Vec<ChunkHash>) -> Self {
        Self { chunks }
    }

    /// The manifest of the framed state `framed`.
    #[cfg(test)]
    pub(crate) fn of_framed(framed: &[u8]) -> Result<Self, DecodeError> {
        Ok(Self::over(Framed::read(framed)?.chunks()))
    }

    /// The hash of each chunk, in order.
    #[must_use]
    pub fn chunks(&self) -> &[ChunkHash] {
        &self.chunks
    }

    /// How many chunks the state takes.
    #[must_use]
    pub const fn count(&self) -> usize {
        self.chunks.len()
    }

    /// Whether `bytes` are chunk `index` of the state.
    #[must_use]
    pub fn holds(&self, index: u32, bytes: &[u8]) -> bool {
        usize::try_from(index)
            .ok()
            .and_then(|index| self.chunks.get(index))
            .is_some_and(|hash| *hash == ChunkHash::of(bytes))
    }

    pub(crate) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        put_count(out, self.chunks.len())?;
        self.chunks
            .iter()
            .try_for_each(|hash| out.write_all(hash.as_bytes()))
    }

    /// Reads a manifest, which names at least the head.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let count = read_count(reader)?;
        if count == 0 {
            return Err(DecodeError::Invalid);
        }
        // Each hash takes 32 bytes: a count past what is left is a lie.
        let bytes = usize::try_from(count)
            .ok()
            .and_then(|count| count.checked_mul(32));
        if bytes.is_none_or(|bytes| bytes > reader.remaining()) {
            return Err(DecodeError::Truncated);
        }
        let chunks = (0..count)
            .map(|_| reader.read().map(ChunkHash))
            .collect::<Result<_, _>>()?;
        Ok(Self { chunks })
    }

    /// The root that names the state.
    #[must_use]
    pub fn root(&self) -> StateRoot {
        let mut hasher = blake3::Hasher::new_derive_key(ROOT_CONTEXT);
        let count = u64::try_from(self.chunks.len()).unwrap_or(u64::MAX);
        let _count = hasher.update(&count.to_le_bytes());
        for chunk in &self.chunks {
            let _chunk = hasher.update(chunk.as_bytes());
        }
        StateRoot::new(*hasher.finalize().as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::num::NonZeroU64;

    use oleaph_codec::{DecodeError, Reader};
    use oleaph_consensus::NodeId;
    use oleaph_crypto::merkle::Digest;
    use oleaph_shard::ShardState;
    use oleaph_storage::{Version, WriteBatch};

    use super::{
        Boundary, Checkpoint, CheckpointCertificate, Framed, Height, Interval, Manifest, Own,
        Share, StateRoot, Succession, Tally, Verdict,
    };
    use crate::attest::Certificate;
    use crate::chain::header::Round;
    use crate::chain::vertex::{Applied, Attested, Block, BlockHeader, Claims, Origin, Payload};
    use crate::chain::vote::BlockId;
    use crate::committee::{Domain, Vouchers};
    use crate::core::Effects;
    use crate::fixture::{
        DOMAIN, certify, change_to, committee, key, succession_in, succession_to, vouchers,
    };
    use crate::rejection::Rejection;
    use crate::view::{Epoch, Time, View};

    fn checkpoint(height: u64, root: u8) -> Checkpoint {
        Checkpoint::new(
            Height::new(height),
            BlockId::new([7; 32]),
            View::new(3),
            StateRoot::new([root; 32]),
        )
    }

    fn share(node: u64, checkpoint: Checkpoint) -> Share {
        Share::sign(&key(node), DOMAIN, NodeId::new(node), checkpoint)
    }

    fn every(blocks: u64) -> Interval {
        Interval::new(NonZeroU64::new(blocks).unwrap())
    }

    #[test]
    fn a_share_is_its_signers_in_its_domain() {
        let signed = share(1, checkpoint(10, 1));
        assert_eq!(signed.verify(&committee(), DOMAIN), Ok(()), "valid");
        assert_eq!(
            signed.verify(&committee(), Domain::new([2; 32])),
            Err(Rejection::Forged(NodeId::new(1))),
            "another domain"
        );
        let stranger = Share::sign(&key(9), DOMAIN, NodeId::new(9), checkpoint(10, 1));
        assert_eq!(
            stranger.verify(&committee(), DOMAIN),
            Err(Rejection::Stranger(NodeId::new(9))),
            "not a member"
        );
        let mut bytes = Vec::new();
        signed.encode(&mut bytes).unwrap();
        let mut reader = Reader::new(&bytes);
        assert_eq!(Share::decode(&mut reader).unwrap(), signed, "round trip");
    }

    #[test]
    fn the_end_of_an_epoch_is_signed_with_the_state() {
        let next = Domain::new([5; 32]);
        let within = checkpoint(10, 1);
        let ends = within.ending(next);
        assert_eq!(within.boundary(), Boundary::Within, "goes on");
        assert_eq!(ends.boundary(), Boundary::Ends(next), "ends");
        assert!(ends.names(&within), "the same state");
        assert!(!ends.names(&checkpoint(10, 2)), "not another");

        let signed = share(1, ends);
        assert_eq!(signed.verify(&committee(), DOMAIN), Ok(()), "valid");
        let claimed = Share {
            checkpoint: within,
            ..signed.clone()
        };
        assert_eq!(
            claimed.verify(&committee(), DOMAIN),
            Err(Rejection::Forged(NodeId::new(1))),
            "the signature covers where the epoch ends"
        );
        let mut bytes = Vec::new();
        signed.encode(&mut bytes).unwrap();
        let mut reader = Reader::new(&bytes);
        assert_eq!(Share::decode(&mut reader).unwrap(), signed, "round trip");

        let certified = certify(ends);
        assert_eq!(certified.boundary(), Boundary::Ends(next), "certified");
        assert!(certified.certifies(&within), "the state the ledger reached");
    }

    #[test]
    fn a_succession_is_the_committee_before_its_word() {
        let change = change_to(1, &[1, 2, 3]);
        let next = DOMAIN.next(&change);
        let within = checkpoint(10, 1);
        assert_eq!(
            Succession::new(change.clone(), certify(within)),
            None,
            "a checkpoint within the epoch ends nothing"
        );
        let succession = Succession::new(change.clone(), certify(within.ending(next))).unwrap();
        assert_eq!(succession.domain(), next, "where the change leads");
        assert_eq!(succession.epoch(), Epoch::new(1), "the epoch it starts");
        assert_eq!(
            succession.verify(&committee(), DOMAIN, Epoch::FIRST),
            Ok(()),
            "the charter's committee made it"
        );
        assert_eq!(
            succession.verify(&committee(), Domain::new([2; 32]), Epoch::FIRST),
            Err(Rejection::Forged(NodeId::new(1))),
            "another domain"
        );
        assert_eq!(
            succession.verify(&committee(), DOMAIN, Epoch::new(1)),
            Err(Rejection::OtherEpoch(Epoch::new(1), Epoch::new(1))),
            "not the epoch after"
        );
        let elsewhere =
            Succession::new(change, certify(within.ending(Domain::new([3; 32])))).unwrap();
        assert_eq!(
            elsewhere.verify(&committee(), DOMAIN, Epoch::FIRST),
            Err(Rejection::Unended(Epoch::new(1))),
            "an end that leads elsewhere"
        );

        let mut bytes = Vec::new();
        succession.encode(&mut bytes).unwrap();
        let mut reader = Reader::new(&bytes);
        assert_eq!(
            Succession::decode(&mut reader).unwrap(),
            succession,
            "round trip"
        );
    }

    /// Headers the members `authors` signed in `domain`, each saying it
    /// applied the same ledger.
    fn headers(domain: Domain, authors: &[u64]) -> Certificate {
        let applied = Applied::new(Height::new(4), Digest::new([7; 32]));
        let refs = BTreeSet::new();
        let blocks: Vec<Block> = authors
            .iter()
            .map(|author| {
                let origin = Origin::new(
                    NodeId::new(*author),
                    Epoch::new(1),
                    Round::new(2),
                    Time::new(5),
                );
                let said = Attested::new(applied, applied);
                let header = BlockHeader::new(origin, &refs, Claims::NONE, Payload::Empty, said);
                Block::sign(&key(*author), domain, header, refs.clone())
            })
            .collect();
        Certificate::of(applied, &blocks)
    }

    #[test]
    fn a_succession_is_the_committee_after_its_word_too() {
        let change = change_to(1, &[1, 2, 3, 4]);
        let next = DOMAIN.next(&change);
        let succession = Succession::entered(change.clone(), next, headers(next, &[2, 3]));
        assert_eq!(succession.domain(), next, "where the change leads");
        assert_eq!(succession.end(), None, "no checkpoint ends the epoch");
        assert_eq!(
            succession.verify(&committee(), DOMAIN, Epoch::FIRST),
            Ok(()),
            "two of the four it starts signed there"
        );
        assert_eq!(
            Succession::chain(&vouchers(), Epoch::FIRST, [&succession]),
            Ok((Epoch::new(1), succession.vouchers())),
            "it leads on as one a checkpoint ends"
        );
        let alone = Succession::entered(change.clone(), next, headers(next, &[2]));
        assert_eq!(
            alone.verify(&committee(), DOMAIN, Epoch::FIRST),
            Err(Rejection::Short { have: 1, need: 2 }),
            "one member's word"
        );
        let before = Succession::entered(change.clone(), next, headers(DOMAIN, &[2, 3]));
        assert_eq!(
            before.verify(&committee(), DOMAIN, Epoch::FIRST),
            Err(Rejection::Forged(NodeId::new(2))),
            "headers of the epoch before show nothing"
        );
        let other = Domain::new([3; 32]);
        let elsewhere = Succession::entered(change, other, headers(other, &[2, 3]));
        assert_eq!(
            elsewhere.verify(&committee(), DOMAIN, Epoch::FIRST),
            Err(Rejection::Unended(Epoch::new(1))),
            "a domain the change does not lead to"
        );

        let mut bytes = Vec::new();
        succession.encode(&mut bytes).unwrap();
        let mut reader = Reader::new(&bytes);
        assert_eq!(
            Succession::decode(&mut reader).unwrap(),
            succession,
            "round trip"
        );
        reader.finish().unwrap();
        let which = bytes.len() - {
            let mut rest = vec![0];
            rest.extend(next.as_bytes());
            headers(next, &[2, 3]).encode(&mut rest).unwrap();
            rest.len()
        };
        bytes[which] = 3;
        assert_eq!(
            Succession::decode(&mut Reader::new(&bytes)),
            Err(DecodeError::Invalid),
            "neither kind"
        );
    }

    #[test]
    fn a_chain_of_successions_leads_from_a_committee_to_who_decides_now() {
        let block = BlockId::new([7; 32]);
        let first = succession_to(1, &[1, 2, 3], block);
        let second = succession_in(first.domain(), 2, &[1, 2, 3, 4], block);
        let now = (Epoch::new(2), second.vouchers());
        assert_eq!(
            Succession::chain(&vouchers(), Epoch::FIRST, [&first, &second]),
            Ok(now.clone()),
            "each from the one before"
        );
        assert_eq!(
            Succession::chain(&first.vouchers(), Epoch::new(1), [&first, &second]),
            Ok(now),
            "those it knows are passed over"
        );
        assert_eq!(
            Succession::chain(&vouchers(), Epoch::FIRST, []),
            Ok((Epoch::FIRST, vouchers())),
            "none"
        );
        assert_eq!(
            Succession::chain(&vouchers(), Epoch::FIRST, [&second]),
            Err(Rejection::OtherEpoch(Epoch::new(2), Epoch::FIRST)),
            "one missed"
        );
        let stranger = Vouchers::new(committee(), Domain::new([2; 32]));
        assert_eq!(
            Succession::chain(&stranger, Epoch::FIRST, [&first]),
            Err(Rejection::Forged(NodeId::new(1))),
            "another committee's"
        );
    }

    #[test]
    fn a_quorum_of_the_same_checkpoint_certifies_it() {
        let mut tally = Tally::default();
        let ours = checkpoint(10, 1);
        assert!(tally.count(share(1, ours), 3).is_none(), "one");
        assert!(
            tally.count(share(2, checkpoint(10, 2)), 3).is_none(),
            "another root counts apart"
        );
        assert!(
            tally.count(share(1, checkpoint(10, 3)), 3).is_none(),
            "a second share"
        );
        assert!(tally.count(share(3, ours), 3).is_none(), "two");
        let certified = tally.count(share(4, ours), 3).unwrap();
        assert_eq!(certified.checkpoint(), &ours, "certified");
        assert_eq!(certified.verify(&committee(), DOMAIN), Ok(()), "a quorum's");
        assert_eq!(certified.signatures.len(), 3, "the three that agree");

        let mut bytes = Vec::new();
        certified.encode(&mut bytes).unwrap();
        let mut reader = Reader::new(&bytes);
        assert_eq!(
            CheckpointCertificate::decode(&mut reader).unwrap(),
            certified,
            "round trip"
        );
        assert!(
            tally.count(share(2, ours), 1).is_none(),
            "certified already"
        );
    }

    #[test]
    fn a_member_has_shares_waiting_at_few_heights() {
        let mut tally = Tally::default();
        for height in [50, 60, 70, 80] {
            assert!(
                tally.count(share(1, checkpoint(height, 1)), 2).is_none(),
                "{height}"
            );
        }
        // Full: a higher height is refused, a lower one takes the place of
        // the highest.
        assert!(
            tally.count(share(1, checkpoint(90, 1)), 2).is_none(),
            "full"
        );
        assert!(
            tally.count(share(2, checkpoint(90, 1)), 2).is_none(),
            "not counted"
        );
        assert!(
            tally.count(share(1, checkpoint(20, 1)), 2).is_none(),
            "lower"
        );
        assert!(
            tally.count(share(2, checkpoint(80, 1)), 2).is_none(),
            "evicted"
        );
        let certified = tally.count(share(2, checkpoint(20, 1)), 2);
        assert_eq!(
            certified.map(|certified| certified.checkpoint().height()),
            Some(Height::new(20)),
            "the lower one counts"
        );
        // Below it, nothing waits any more.
        assert!(
            tally.count(share(2, checkpoint(50, 1)), 2).is_some(),
            "50 still waits"
        );
    }

    #[test]
    fn a_short_certificate_is_refused() {
        let ours = checkpoint(10, 1);
        let signatures = [1, 2]
            .into_iter()
            .map(|node| {
                let Share { signature, .. } = share(node, ours);
                (NodeId::new(node), signature)
            })
            .collect();
        assert_eq!(
            CheckpointCertificate::new(ours, signatures).verify(&committee(), DOMAIN),
            Err(Rejection::Short { have: 2, need: 3 }),
            "short"
        );
    }

    #[test]
    fn heights_and_intervals_count_blocks() {
        let ten = every(10);
        assert!(!ten.at(Height::ZERO), "nothing at zero");
        assert!(ten.at(Height::new(10)), "at ten");
        assert!(!ten.at(Height::new(11)), "not at eleven");
        assert_eq!(Height::new(4).next(), Some(Height::new(5)), "next");
        assert_eq!(Height::new(u64::MAX).next(), None, "the last");
        assert_eq!(Height::new(42).get(), 42, "counts blocks");
        assert_eq!(Height::new(3).to_string(), "height 3", "shown");
        assert_eq!(Interval::DEFAULT, every(2000), "two thousand");
    }

    #[test]
    fn a_certificate_judges_the_replicas_own_checkpoints() {
        let mut own = Own::default();
        for height in [10, 20, 30] {
            own.take(checkpoint(height, 1));
        }
        let judge =
            |judged: &mut Own, height, root| judged.judge(&certify(checkpoint(height, root)));
        assert_eq!(judge(&mut own, 20, 1), Verdict::Agrees, "agrees");
        assert_eq!(judge(&mut own, 10, 2), Verdict::Unknown, "forgotten");
        assert_eq!(
            judge(&mut own, 30, 2),
            Verdict::Differs(checkpoint(30, 1)),
            "differs"
        );
        assert_eq!(judge(&mut own, 30, 2), Verdict::Unknown, "once");
        assert_eq!(judge(&mut own, 40, 2), Verdict::Unknown, "not reached");
    }

    #[test]
    fn a_step_hands_on_its_newest_certificate() {
        let older = certify(checkpoint(10, 1));
        let newer = certify(checkpoint(20, 1));
        assert!(newer.supersedes(&older), "newer");
        assert!(!older.supersedes(&newer), "older");
        assert!(!older.supersedes(&older), "the same");
        assert_eq!(older.height(), Height::new(10), "height");
        assert!(older.certifies(&checkpoint(10, 1)), "its own");
        assert!(!older.certifies(&checkpoint(10, 2)), "another");
        let mut first = Effects::default();
        first.certify(newer.clone());
        first.certify(older.clone());
        assert_eq!(first.certified(), Some(&newer), "keeps the newer");
        let mut last = Effects::default();
        last.certify(older);
        last.certify(newer.clone());
        assert_eq!(last.certified(), Some(&newer), "takes the newer");
    }

    #[test]
    fn the_root_names_the_state() {
        let empty = Manifest::of(&ShardState::default()).unwrap();
        assert_eq!(
            empty,
            Manifest::of(&ShardState::default()).unwrap(),
            "fixed"
        );
        assert_eq!(empty.chunks().len(), 1, "the head alone");
        let mut state = ShardState::default();
        let _applied = state.apply(
            Version::new(1),
            oleaph_storage::Command::Kv(WriteBatch::new().put("a", "1")),
        );
        let written = Manifest::of(&state).unwrap();
        assert_eq!(written.count(), 2, "the head and a chunk of keys");
        assert_ne!(written.root(), empty.root(), "another state");
    }

    #[test]
    fn the_root_names_each_chunk_in_order() {
        let chunks: [&[u8]; 3] = [b"head", b"keys", b"keys"];
        let manifest = Manifest::over(chunks);
        assert_eq!(manifest.count(), 3, "three");
        assert_eq!(manifest.chunks()[1], manifest.chunks()[2], "same bytes");
        assert_ne!(manifest.chunks()[0], manifest.chunks()[1], "other bytes");
        assert!(manifest.holds(0, b"head"), "holds the head");
        assert!(!manifest.holds(0, b"keys"), "not at that index");
        assert!(!manifest.holds(3, b"keys"), "past the end");
        let shorter = Manifest::over(chunks.into_iter().take(2));
        assert_ne!(shorter.root(), manifest.root(), "the count counts");
        let reordered = Manifest::over(chunks.into_iter().rev());
        assert_ne!(reordered.root(), manifest.root(), "the order counts");
    }

    #[test]
    fn a_manifest_names_its_head_at_least() {
        let manifest = Manifest::over([b"head".as_slice(), b"keys"]);
        let mut encoded = Vec::new();
        manifest.encode(&mut encoded).unwrap();
        let mut reader = Reader::new(&encoded);
        assert_eq!(
            Manifest::decode(&mut reader),
            Ok(manifest.clone()),
            "roundtrip"
        );
        let mut followed = encoded.clone();
        followed.extend_from_slice(b"more");
        let mut after = Reader::new(&followed);
        assert_eq!(Manifest::decode(&mut after), Ok(manifest), "followed");
        let mut lying = encoded.clone();
        lying[0] = 3;
        assert_eq!(
            Manifest::decode(&mut Reader::new(&lying)),
            Err(DecodeError::Truncated),
            "more hashes than bytes"
        );
        let none = 0_u32.to_le_bytes();
        assert_eq!(
            Manifest::decode(&mut Reader::new(&none)),
            Err(DecodeError::Invalid),
            "no head"
        );
    }

    #[test]
    fn a_frame_holds_its_chunks_and_no_more() {
        let chunks = vec![b"head".to_vec(), Vec::new(), b"keys".to_vec()];
        let framed = Framed::frame(&chunks).unwrap();
        let read: Vec<&[u8]> = Framed::read(&framed).unwrap().chunks().collect();
        assert_eq!(read, [b"head".as_slice(), b"", b"keys"], "the chunks");
        assert_eq!(
            Manifest::of_framed(&framed),
            Ok(Manifest::over(chunks.iter().map(Vec::as_slice))),
            "its manifest"
        );
        let mut long = framed.clone();
        long.push(0);
        assert_eq!(
            Framed::read(&long).err(),
            Some(DecodeError::Invalid),
            "trailing"
        );
        let short = &framed[..framed.len() - 1];
        assert_eq!(
            Framed::read(short).err(),
            Some(DecodeError::Invalid),
            "short"
        );
        let empty = Framed::frame(&[]).unwrap();
        assert_eq!(
            Framed::read(&empty).err(),
            Some(DecodeError::Invalid),
            "no head"
        );
        let mut huge = 2_u32.to_le_bytes().to_vec();
        huge.extend_from_slice(&u64::MAX.to_le_bytes());
        huge.extend_from_slice(&1_u64.to_le_bytes());
        assert_eq!(
            Framed::read(&huge).err(),
            Some(DecodeError::Invalid),
            "overflow"
        );
        assert_eq!(
            Framed::read(&huge[..6]).err(),
            Some(DecodeError::Truncated),
            "cut in its lengths"
        );
    }

    proptest::proptest! {
        #[test]
        fn reading_arbitrary_frames_never_panics(bytes in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..64)) {
            if let Ok(framed) = Framed::read(&bytes) {
                proptest::prop_assert!(framed.chunks().count() >= 1, "a head");
            }
            let _manifest = Manifest::decode(&mut Reader::new(&bytes));
        }
    }
}

#[cfg(kani)]
mod proofs {
    use oleaph_codec::Reader;

    use super::Manifest;

    /// Reading a manifest never panics, and one read names at least the
    /// head and no more chunks than the input holds hashes.
    #[kani::proof]
    #[kani::unwind(4)]
    fn manifest_decode_is_total() {
        let buf: [u8; 68] = kani::any();
        let len: usize = kani::any_where(|len| *len <= buf.len());
        let mut reader = Reader::new(&buf[..len]);
        if let Ok(manifest) = Manifest::decode(&mut reader) {
            assert!(manifest.count() >= 1, "the head at least");
            assert!(4 + manifest.count() * 32 <= len, "hashes the input holds");
        }
    }
}
