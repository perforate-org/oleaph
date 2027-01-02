//! The terms a shard decides its parts of transactions across shards on,
//! which its committee amends.
//!
//! A shard's [`Terms`] say whether it decides a part it holds prepared
//! only on proven grounds or on the coordinator's word, whose proofs it
//! believes as grounds ([`Peers`]: the committees of other shards), and
//! which spaces it takes the coordinator's word for even so: those a
//! transaction mixes it with, whose shards prove nothing, so that a
//! transaction decided there is taken on word, as its operators agreed
//! to when they let the spaces mix.
//!
//! Terms change while the shard runs, as other shards are chartered and
//! spaces are let mix, and every replica must decide alike, so they
//! are part of the shard's state, changed only by an [`Amendment`] that a
//! quorum of the committee signs ([`AmendmentCertificate`]), in the log.
//! Each amendment names the serial of the terms it amends, so none
//! applies twice or out of turn.
//!
//! Terms also say who may import keys into the shard, and where: its
//! [`Feeds`]. It cannot check the keys a crash fault tolerant space hands
//! it, so it takes them on the word of that space's operator, and only where
//! its committee let that operator feed it. Terms say too who controls the shard's apps: its controllers, who
//! alone change what it has installed. A shard starts with those its
//! charter names, and one that names none has its apps controlled by no
//! one.
//!
//! Terms of a directory of spaces name the shards that go on in place of its
//! others, each the [`Heir`] of one that its operators took back to a moment of
//! its archive: the one that is gone proves nothing of that, so that a quorum of
//! the directory's own committee says it.
//!
//! Terms say which level the shard does commands by, too ([`Course`]): a part
//! of its state like the rest, so that members of two releases do each command
//! alike. No amendment changes that. The change that ends an epoch does, so
//! that it holds from the first height of the next.
//!
//! Terms may follow a registry instead (`Setting::Follow`): from then
//! on, the peers, spaces and feeds are what the registry lists for
//! the shard, at the latest version its proofs show
//! ([`super::listing`]).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::{self, Write};
use std::ops::Bound;

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::NodeId;
#[cfg(test)]
use oleaph_crypto::SigningKey;
use oleaph_crypto::merkle::Digest;
use oleaph_crypto::{Principal, Signature};
use oleaph_levels::{Course, Heading, Level, Turn};
use oleaph_shard::{Shard, ShardId};
use oleaph_storage::{Deadline, SpaceId, Span};

use crate::committee::{Domain, Signatures, Vouchers};
use crate::order::Order;
use crate::order::{Conveyance, Passing};
use crate::rejection::Rejection;
use crate::wire::{put_count, put_principal, read_count, read_principal};

/// The key derivation context of the digest of terms. Fixed forever.
const TERMS_CONTEXT: &str = "oleaph 2026-11 bft terms";

/// What a signature on an amendment is over, after the domain.
const AMENDMENT: &[u8] = b"oleaph-bft amendment";

const ON_WORD: u8 = 0;
const PROVEN: u8 = 1;

const PROVE: u8 = 1;
const PEER: u8 = 2;
const MIX: u8 = 3;
const FOLLOW: u8 = 4;
const FEED: u8 = 5;
const CONTROL: u8 = 6;
const RELINQUISH: u8 = 7;
const REPLACE: u8 = 8;

const UNFOLLOWED: u8 = 0;
const FOLLOWING: u8 = 1;

const UNNAMED: u8 = 0;
const NAMED: u8 = 1;

const SETTLED: u8 = 0;
const CONVEYING: u8 = 1;

/// The committees of the other shards whose proofs a shard believes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Peers {
    committees: BTreeMap<ShardId, Peer>,
}

/// A shard whose proofs another believes.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Peer {
    /// Its committee and domain.
    vouchers: Vouchers,
    /// The space whose keys it holds, if the shard knows.
    keeps: Option<SpaceId>,
}

impl Peer {
    /// Writes the vouchers, then 0, or 1 and the space, `u32`.
    fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.vouchers.encode(out)?;
        match self.keeps {
            None => out.write_all(&[UNNAMED]),
            Some(space) => {
                out.write_all(&[NAMED])?;
                out.write_all(&space.get().to_le_bytes())
            }
        }
    }

    /// Reads what [`Peer::encode`] wrote.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let vouchers = Vouchers::decode(reader)?;
        let keeps = match reader.read::<u8>()? {
            UNNAMED => None,
            NAMED => Some(SpaceId::new(reader.read()?)),
            other => return Err(DecodeError::Tag(other)),
        };
        Ok(Self { vouchers, keeps })
    }
}

impl Peers {
    /// No other shard's.
    #[must_use]
    pub const fn none() -> Self {
        Self {
            committees: BTreeMap::new(),
        }
    }

    /// The same peers, and `shard`, whose committee and domain are
    /// `vouchers`, in place of whichever it had. Which space's keys it
    /// holds is not known, unless [`Peers::keeping`] says.
    #[must_use]
    pub fn with(mut self, shard: ShardId, vouchers: Vouchers) -> Self {
        let peer = Peer {
            vouchers,
            keeps: None,
        };
        drop(self.committees.insert(shard, peer));
        self
    }

    /// The same peers, of which `shard`, if it is one, holds keys of
    /// `space`.
    #[must_use]
    pub fn keeping(mut self, shard: ShardId, space: SpaceId) -> Self {
        if let Some(peer) = self.committees.get_mut(&shard) {
            peer.keeps = Some(space);
        }
        self
    }

    /// Whether one of them holds keys of `space`.
    pub(crate) fn keep(&self, space: SpaceId) -> bool {
        self.committees
            .values()
            .any(|peer| peer.keeps == Some(space))
    }

    /// The committee and domain of `shard`, if it is a peer.
    pub(crate) fn of(&self, shard: ShardId) -> Option<&Vouchers> {
        self.committees.get(&shard).map(|peer| &peer.vouchers)
    }

    /// The space whose keys `shard` holds, if it is a peer and that is known.
    pub(crate) fn space_of(&self, shard: ShardId) -> Option<SpaceId> {
        self.committees.get(&shard)?.keeps
    }

    /// Writes the count of peers, `u32`, then each shard's id, `u64`, and
    /// what is known of it, in id order.
    fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        put_count(out, self.committees.len())?;
        self.committees.iter().try_for_each(|(shard, peer)| {
            out.write_all(&shard.get().to_le_bytes())?;
            peer.encode(out)
        })
    }

    /// Reads what [`Peers::encode`] wrote.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut committees = BTreeMap::new();
        for _ in 0..read_count(reader)? {
            let shard = ShardId::new(reader.read()?);
            if committees
                .last_key_value()
                .is_some_and(|(last, _): (&ShardId, _)| *last >= shard)
            {
                return Err(DecodeError::Invalid);
            }
            drop(committees.insert(shard, Peer::decode(reader)?));
        }
        Ok(Self { committees })
    }
}

/// Whether a shard decides a part it holds prepared on proven grounds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Proving {
    /// On the coordinator's word, as a CFT shard does.
    #[default]
    OnWord,
    /// On grounds alone, but for the spaces it mixes with.
    Proven,
}

/// A shard that goes on in place of another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Heir {
    shard: ShardId,
    domain: Domain,
}

impl Heir {
    /// The shard `shard`, whose committee signs in `domain`, which names it.
    /// Whoever says that it is one checked what state it started from.
    #[must_use]
    pub const fn new(shard: ShardId, domain: Domain) -> Self {
        Self { shard, domain }
    }

    /// The shard.
    #[must_use]
    pub const fn shard(self) -> ShardId {
        self.shard
    }

    /// The domain its committee signs in.
    #[must_use]
    pub const fn domain(self) -> Domain {
        self.domain
    }

    /// Writes the shard's id, `u64`, and the domain.
    fn encode(self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.shard.get().to_le_bytes())?;
        out.write_all(self.domain.as_bytes())
    }

    /// Reads what [`Heir::encode`] wrote.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            shard: ShardId::new(reader.read()?),
            domain: Domain::new(reader.read()?),
        })
    }
}

/// What a shard decides its parts of transactions across shards on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Terms {
    /// How many amendments made them.
    serial: u64,
    proving: Proving,
    peers: Peers,
    mixed: BTreeSet<SpaceId>,
    following: Option<Following>,
    feeds: Feeds,
    controllers: BTreeSet<Principal>,
    conveyance: Option<Conveyance>,
    /// The shard that goes on in place of each that is gone.
    heirs: BTreeMap<ShardId, Heir>,
    heading: Heading,
}

/// The registry a shard's terms follow, and the version of it they hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Following {
    registry: ShardId,
    version: u64,
}

/// How a shard takes a decision on a transaction decided in a space.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Taking<'terms> {
    /// On the coordinator's word.
    OnWord,
    /// On proofs that these peers certified.
    Proven(&'terms Peers),
}

impl Default for Terms {
    fn default() -> Self {
        Self::first()
    }
}

impl Terms {
    /// The terms a shard starts with: on word, with no peers, mixed with
    /// no space, its apps controlled by no one, and its commands done by the
    /// first level.
    #[must_use]
    pub const fn first() -> Self {
        Self {
            serial: 0,
            proving: Proving::OnWord,
            peers: Peers::none(),
            mixed: BTreeSet::new(),
            following: None,
            feeds: Feeds::none(),
            controllers: BTreeSet::new(),
            conveyance: None,
            heirs: BTreeMap::new(),
            heading: Heading::new(Course::settled_on(Level::FIRST)),
        }
    }

    /// The same terms, where the shard is on `heading`: a charter says so of the
    /// level that the shard starts on, and a shard that goes on from others
    /// stays on theirs.
    #[must_use]
    pub fn on(self, heading: Heading) -> Self {
        Self { heading, ..self }
    }

    /// Which level the shard does commands by, and whether that is settled. Only
    /// a [`Change`](crate::Change) of its committee moves it on.
    #[must_use]
    pub const fn course(&self) -> Course {
        self.heading.course()
    }

    /// The same, and whether the level goes up by itself.
    #[must_use]
    pub const fn heading(&self) -> Heading {
        self.heading
    }

    /// The same terms, for a shard that goes on from the state of one on
    /// `others`: on a level that is settled, and no earlier than theirs was, as
    /// the state may hold what that brought.
    pub(crate) fn since(self, others: &Self) -> Self {
        let settled = others.course().settled();
        if settled <= self.course().settled() {
            return self;
        }
        self.on(Heading::new(Course::settled_on(settled)))
    }

    /// Goes on by `turn`, as the change that ended an epoch says: from the next
    /// one on the shard does commands by the level that is on. One that the
    /// heading cannot take, which no member that follows the rules endorses,
    /// changes nothing.
    pub(crate) fn go_on(&mut self, turn: Turn) {
        self.heading = self.heading.turned(turn).unwrap_or(self.heading);
    }

    /// The shard that goes on in place of `shard`, if one does.
    #[must_use]
    pub fn heir(&self, shard: ShardId) -> Option<Heir> {
        self.heirs.get(&shard).copied()
    }

    /// Each shard that another goes on in place of, with that one, in id
    /// order.
    pub fn heirs(&self) -> impl Iterator<Item = (ShardId, Heir)> {
        self.heirs.iter().map(|(shard, heir)| (*shard, *heir))
    }

    /// Whether `sender` controls the shard's apps: whether it may change
    /// what the shard has installed.
    #[must_use]
    pub fn controls(&self, sender: Principal) -> bool {
        self.controllers.contains(&sender)
    }

    /// How many amendments made them: the serial the next one names.
    #[must_use]
    pub const fn serial(&self) -> u64 {
        self.serial
    }

    /// The registry they follow and the version of it they hold, if they
    /// follow one.
    #[must_use]
    pub fn following(&self) -> Option<(ShardId, u64)> {
        self.following
            .map(|following| (following.registry, following.version))
    }

    /// The peers, each with the committee and domain the terms believe for
    /// it, in id order.
    pub fn peers(&self) -> impl Iterator<Item = (ShardId, &Vouchers)> {
        let committees = self.peers.committees.iter();
        committees.map(|(shard, peer)| (*shard, &peer.vouchers))
    }

    /// The shards whose proofs of what their apps did it believes, whomever it
    /// takes at their word for transactions.
    pub(crate) const fn witnesses(&self) -> &Peers {
        &self.peers
    }

    /// The committee and domain the terms believe for `shard`, if it is
    /// a peer.
    #[must_use]
    pub fn believes(&self, shard: ShardId) -> Option<&Vouchers> {
        self.peers.of(shard)
    }

    /// Who may import keys into the shard, and where.
    #[must_use]
    pub const fn feeds(&self) -> &Feeds {
        &self.feeds
    }

    /// The conveyance the registry holds open by which `giver`, the shard
    /// or another, is to give keys away, if it does.
    #[must_use]
    pub fn giving(&self, giver: ShardId) -> Option<&Conveyance> {
        let open = self.conveyance.as_ref();
        open.filter(|conveyance| conveyance.giver() == giver)
    }

    /// Whether the registry holds a conveyance of the shard open.
    pub(crate) const fn is_conveying(&self) -> bool {
        self.conveyance.is_some()
    }

    /// What `here`, the shard as it is at the moment `now`, may hand over
    /// to another, or take.
    pub(crate) fn passing(&self, here: &Shard, now: Deadline) -> Option<Passing<'_>> {
        Passing::of(self.conveyance.as_ref()?, here, now)
    }

    /// The space from which a feed lets `operator` import every key
    /// of `span`, if any.
    pub(crate) fn fed(&self, operator: Principal, span: &Span) -> Option<SpaceId> {
        self.feeds.source(operator, span)
    }

    /// Follows `version` of the registry they follow, which lists `peers`
    /// and `granted`, in place of the peers, spaces and feeds they
    /// held, but for the registry's own committee: they go on believing the
    /// one that certified the listing, as the registry learns of its own
    /// change only after it, and may list the one before
    /// ([`Terms::succeed`]). Nothing changes when they follow no registry.
    pub(crate) fn follow(&mut self, version: u64, mut peers: Peers, granted: Granted) {
        let Some(following) = self.following.as_mut() else {
            return;
        };
        if let Some(believed) = self.peers.committees.remove(&following.registry) {
            let listed = peers.committees.remove(&following.registry);
            let keeps = listed.map_or(believed.keeps, |listed| listed.keeps);
            let registry = Peer { keeps, ..believed };
            drop(peers.committees.insert(following.registry, registry));
        }
        following.version = version;
        self.peers = peers;
        self.mixed = granted.mixed;
        self.feeds = granted.feeds;
        self.conveyance = granted.conveyance;
    }

    /// The peers whose own word on who decides after them they take: the
    /// registry they follow, or each peer if they follow none.
    ///
    /// The registry cannot list its new committee to a shard that believes
    /// only the old one: the new one certifies what it lists. The committees of
    /// the others it lists.
    pub fn heeded(&self) -> impl Iterator<Item = (ShardId, &Vouchers)> {
        let registry = self.following.map(|following| following.registry);
        self.peers()
            .filter(move |(shard, _)| registry.is_none_or(|registry| registry == *shard))
    }

    /// Has them believe `vouchers` of `shard`, in place of those they believed
    /// of it, which handed it on to them.
    pub(crate) fn succeed(&mut self, shard: ShardId, vouchers: Vouchers) {
        if let Some(peer) = self.peers.committees.get_mut(&shard) {
            peer.vouchers = vouchers;
        }
    }

    /// How it takes a decision on a transaction decided in `space`.
    pub(crate) fn taking(&self, space: SpaceId) -> Taking<'_> {
        match self.proving {
            Proving::Proven if !self.mixed.contains(&space) => Taking::Proven(&self.peers),
            Proving::Proven | Proving::OnWord => Taking::OnWord,
        }
    }

    /// The same terms, with `setting` made, as an amendment would make it,
    /// for a charter to start the shard with.
    #[must_use]
    pub fn with(mut self, setting: Setting) -> Self {
        self.set(setting);
        self
    }

    /// Makes `setting`.
    fn set(&mut self, setting: Setting) {
        match setting {
            Setting::Prove => self.proving = Proving::Proven,
            Setting::Peer(shard, space, vouchers) => {
                let peers = std::mem::take(&mut self.peers);
                self.peers = peers.with(shard, vouchers).keeping(shard, space);
            }
            Setting::Mix(space) => {
                let _new = self.mixed.insert(space);
            }
            Setting::Follow(registry) => {
                self.following = Some(Following {
                    registry,
                    version: 0,
                });
            }
            Setting::Feed(feed) => self.feeds.set(feed),
            Setting::Control(controller) => {
                let _new = self.controllers.insert(controller);
            }
            Setting::Relinquish(controller) => {
                let _held = self.controllers.remove(&controller);
            }
            Setting::Replace(shard, heir) => {
                let _before = self.heirs.insert(shard, heir);
            }
        }
    }

    /// Makes the amendment `certificate` holds, if a quorum of the
    /// committee `vouchers` names signed it for these terms, and returns
    /// the serial of the terms it made.
    ///
    /// # Errors
    ///
    /// [`Rejection::OutOfTurn`] when it amends other terms, or as
    /// [`AmendmentCertificate::verify`].
    pub(crate) fn amend(
        &mut self,
        certificate: &AmendmentCertificate,
        vouchers: &Vouchers,
    ) -> Result<u64, Rejection> {
        let amendment = certificate.verify(vouchers)?;
        if amendment.serial != self.serial {
            return Err(Rejection::OutOfTurn(self.serial));
        }
        let next = self
            .serial
            .checked_add(1)
            .ok_or(Rejection::OutOfTurn(self.serial))?;
        self.set(amendment.setting.clone());
        self.serial = next;
        Ok(next)
    }

    /// The digest of their encoding, which the attested root covers.
    pub(crate) fn digest(&self) -> Digest {
        let mut encoded = Vec::new();
        // Writing to a vector does not fail, and terms that decoded or
        // were amended hold committees a `u32` counts.
        let _written = self.encode(&mut encoded);
        Digest::new(blake3::derive_key(TERMS_CONTEXT, &encoded))
    }

    /// Writes `serial u64 | proving u8 | peers | mixed u32 | space
    /// u32* | following u8 [registry u64 | version u64] | feeds | count u32 |
    /// controller* | conveying u8 [conveyance] | count u32 | (shard u64 |
    /// heir)* | heading`: proving
    /// 0 on word, 1 proven; peers as [`Peers`] encodes them; the
    /// spaces in order; following 0 none, 1 the registry and its
    /// version; the feeds as [`Feeds`] encodes them; each controller, in
    /// order, as [`put_principal`] writes it; conveying 0 nothing, 1 the
    /// [`Conveyance`]; the shards others go on in place of, in id order, each
    /// with its [`Heir`]; and the [`Heading`] as it encodes.
    ///
    /// # Errors
    ///
    /// When `out` fails, or a committee is too large for its prefix.
    pub(crate) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.serial.to_le_bytes())?;
        out.write_all(&[match self.proving {
            Proving::OnWord => ON_WORD,
            Proving::Proven => PROVEN,
        }])?;
        self.peers.encode(out)?;
        put_count(out, self.mixed.len())?;
        self.mixed
            .iter()
            .try_for_each(|space| out.write_all(&space.get().to_le_bytes()))?;
        match self.following {
            None => out.write_all(&[UNFOLLOWED])?,
            Some(following) => {
                out.write_all(&[FOLLOWING])?;
                out.write_all(&following.registry.get().to_le_bytes())?;
                out.write_all(&following.version.to_le_bytes())?;
            }
        }
        self.feeds.encode(out)?;
        put_count(out, self.controllers.len())?;
        self.controllers
            .iter()
            .try_for_each(|controller| put_principal(out, *controller))?;
        match &self.conveyance {
            None => out.write_all(&[SETTLED])?,
            Some(conveyance) => {
                out.write_all(&[CONVEYING])?;
                conveyance.encode(out)?;
            }
        }
        put_count(out, self.heirs.len())?;
        self.heirs.iter().try_for_each(|(shard, heir)| {
            out.write_all(&shard.get().to_le_bytes())?;
            heir.encode(out)
        })?;
        let mut heading = Vec::new();
        self.heading.encode(&mut heading);
        out.write_all(&heading)
    }

    /// Reads what [`Terms::encode`] wrote.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let serial = reader.read()?;
        let proving = match reader.read::<u8>()? {
            ON_WORD => Proving::OnWord,
            PROVEN => Proving::Proven,
            other => return Err(DecodeError::Tag(other)),
        };
        let peers = Peers::decode(reader)?;
        let mut mixed = BTreeSet::new();
        for _ in 0..read_count(reader)? {
            let space = SpaceId::new(reader.read()?);
            if mixed.last().is_some_and(|last| *last >= space) {
                return Err(DecodeError::Invalid);
            }
            let _new = mixed.insert(space);
        }
        let following = match reader.read::<u8>()? {
            UNFOLLOWED => None,
            FOLLOWING => Some(Following {
                registry: ShardId::new(reader.read()?),
                version: reader.read()?,
            }),
            other => return Err(DecodeError::Tag(other)),
        };
        let feeds = Feeds::decode(reader)?;
        let mut controllers = BTreeSet::new();
        for _ in 0..read_count(reader)? {
            let controller = read_principal(reader)?;
            if controllers.last().is_some_and(|last| *last >= controller) {
                return Err(DecodeError::Invalid);
            }
            let _new = controllers.insert(controller);
        }
        let conveyance = match reader.read::<u8>()? {
            SETTLED => None,
            CONVEYING => Some(Conveyance::decode(reader)?),
            other => return Err(DecodeError::Tag(other)),
        };
        let mut heirs = BTreeMap::new();
        for _ in 0..read_count(reader)? {
            let shard = ShardId::new(reader.read()?);
            if heirs
                .last_key_value()
                .is_some_and(|(last, _): (&ShardId, _)| *last >= shard)
            {
                return Err(DecodeError::Invalid);
            }
            let _new = heirs.insert(shard, Heir::decode(reader)?);
        }
        Ok(Self {
            serial,
            proving,
            peers,
            mixed,
            following,
            feeds,
            controllers,
            conveyance,
            heirs,
            heading: Heading::decode(reader)?,
        })
    }
}

/// Shows the serial, how the shard decides, whom it believes and takes
/// the word of, the registry it follows, who feeds it, who controls its
/// apps, what it hands over or takes, and which shards go on in place of
/// others: `2: proven, peer s41 of sp8, mix
/// sp0, follow s0 at 7, feed <operator> from sp3 into <span>, controller
/// <principal>, convey <span> from s41 at e0 to s42 at e1 until <moment>,
/// replace s91 by s94 of <domain>`.
impl fmt::Display for Terms {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let proving = match self.proving {
            Proving::OnWord => "on word",
            Proving::Proven => "proven",
        };
        write!(f, "{}: {proving}", self.serial)?;
        for (shard, peer) in &self.peers.committees {
            write!(f, ", peer {shard}")?;
            if let Some(space) = peer.keeps {
                write!(f, " of {space}")?;
            }
        }
        self.mixed
            .iter()
            .try_for_each(|space| write!(f, ", mix {space}"))?;
        if let Some(following) = self.following {
            write!(
                f,
                ", follow {} at {}",
                following.registry, following.version
            )?;
        }
        self.feeds
            .iter()
            .try_for_each(|feed| write!(f, ", feed {feed}"))?;
        self.controllers
            .iter()
            .try_for_each(|controller| write!(f, ", controller {controller}"))?;
        self.conveyance
            .iter()
            .try_for_each(|conveyance| write!(f, ", convey {conveyance}"))?;
        self.heirs().try_for_each(|(shard, heir)| {
            write!(f, ", replace {shard} by {} of {}", heir.shard, heir.domain)
        })
    }
}

/// What a registry grants a shard: the spaces whose word it takes, who
/// feeds it, and what it may hand over to another shard, or take.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Granted {
    mixed: BTreeSet<SpaceId>,
    feeds: Feeds,
    conveyance: Option<Conveyance>,
}

impl Granted {
    /// Taking the word of `mixed`, fed by `feeds`.
    #[must_use]
    pub const fn new(mixed: BTreeSet<SpaceId>, feeds: Feeds) -> Self {
        Self {
            mixed,
            feeds,
            conveyance: None,
        }
    }

    /// The same, and to hand over or take as `conveyance` says.
    #[must_use]
    pub fn conveying(self, conveyance: Conveyance) -> Self {
        Self {
            conveyance: Some(conveyance),
            ..self
        }
    }
}

/// One change to a shard's terms.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Setting {
    /// Decide on proven grounds from now on.
    Prove,
    /// Believe the proofs of this shard, which holds keys of this
    /// space and whose committee and domain these are, in place of any
    /// it believed of it.
    Peer(ShardId, SpaceId, Vouchers),
    /// Take the coordinator's word for transactions decided in this
    /// space, which the shard's space is let mix with.
    Mix(SpaceId),
    /// Follow the registry this shard keeps: believe and take the word of
    /// whom it lists, as its proofs show, from now on. The terms must
    /// believe its committee already, as a peer.
    Follow(ShardId),
    /// Let this operator import keys from this space into this span,
    /// in place of any span it fed from the space, or no longer.
    Feed(Feed),
    /// Let this principal control the shard's apps.
    Control(Principal),
    /// Let this principal control the shard's apps no longer. Once no one
    /// does, what is installed stays as it is, until the committee names a
    /// controller.
    Relinquish(Principal),
    /// Have the spaces that share this shard, which the shard keeps a
    /// directory of, led to its [`Heir`], in place of any other: it started as
    /// this one was at some moment.
    Replace(ShardId, Heir),
}

impl Setting {
    /// Writes a tag, then what it sets: 1 prove; 2 peer, the shard's id
    /// `u64`, its space `u32` and its vouchers; 3 mix, the space
    /// `u32`; 4 follow, the registry's id `u64`; 5 feed, the [`Feed`]; 6
    /// control and 7 relinquish, the principal; 8 replace, the shard's id
    /// `u64` and its [`Heir`].
    fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        match self {
            Self::Prove => out.write_all(&[PROVE]),
            Self::Peer(shard, space, vouchers) => {
                out.write_all(&[PEER])?;
                out.write_all(&shard.get().to_le_bytes())?;
                out.write_all(&space.get().to_le_bytes())?;
                vouchers.encode(out)
            }
            Self::Mix(space) => {
                out.write_all(&[MIX])?;
                out.write_all(&space.get().to_le_bytes())
            }
            Self::Follow(registry) => {
                out.write_all(&[FOLLOW])?;
                out.write_all(&registry.get().to_le_bytes())
            }
            Self::Feed(feed) => {
                out.write_all(&[FEED])?;
                feed.encode(out)
            }
            Self::Control(controller) => {
                out.write_all(&[CONTROL])?;
                put_principal(out, *controller)
            }
            Self::Relinquish(controller) => {
                out.write_all(&[RELINQUISH])?;
                put_principal(out, *controller)
            }
            Self::Replace(shard, heir) => {
                out.write_all(&[REPLACE])?;
                out.write_all(&shard.get().to_le_bytes())?;
                heir.encode(out)
            }
        }
    }

    /// Reads what [`Setting::encode`] wrote.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            PROVE => Ok(Self::Prove),
            PEER => {
                let shard = ShardId::new(reader.read()?);
                let space = SpaceId::new(reader.read()?);
                Ok(Self::Peer(shard, space, Vouchers::decode(reader)?))
            }
            MIX => Ok(Self::Mix(SpaceId::new(reader.read()?))),
            FOLLOW => Ok(Self::Follow(ShardId::new(reader.read()?))),
            FEED => Ok(Self::Feed(Feed::decode(reader)?)),
            CONTROL => Ok(Self::Control(read_principal(reader)?)),
            RELINQUISH => Ok(Self::Relinquish(read_principal(reader)?)),
            REPLACE => {
                let shard = ShardId::new(reader.read()?);
                Ok(Self::Replace(shard, Heir::decode(reader)?))
            }
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// A setting, for the terms of one serial: what a committee agrees to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Amendment {
    serial: u64,
    setting: Setting,
}

impl Amendment {
    /// `setting`, amending the terms whose serial is `serial`.
    #[must_use]
    pub const fn new(serial: u64, setting: Setting) -> Self {
        Self { serial, setting }
    }

    /// What a member of the committee signs, in `domain`.
    pub(crate) fn statement(&self, domain: Domain) -> Vec<u8> {
        let mut bytes = [domain.as_bytes().as_slice(), AMENDMENT].concat();
        // Writing to a vector does not fail, and a committee holds fewer
        // members than a `u32` counts.
        let _written = self.encode(&mut bytes);
        bytes
    }

    /// `signer`'s consent to it, signed with `key` in `domain`.
    #[cfg(test)]
    pub(crate) fn endorse(
        &self,
        key: &SigningKey,
        domain: Domain,
        signer: NodeId,
    ) -> (NodeId, Signature) {
        (signer, key.sign(&self.statement(domain)))
    }

    /// Writes the serial, `u64`, then the setting.
    fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.serial.to_le_bytes())?;
        self.setting.encode(out)
    }

    /// Reads what [`Amendment::encode`] wrote.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let serial = reader.read()?;
        Ok(Self::new(serial, Setting::decode(reader)?))
    }
}

/// An [`Amendment`] with the signatures of members of the committee.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AmendmentCertificate {
    amendment: Amendment,
    signatures: Signatures,
}

impl AmendmentCertificate {
    /// `amendment`, with `signatures`, each a member's.
    #[must_use]
    pub fn new(
        amendment: Amendment,
        signatures: impl IntoIterator<Item = (NodeId, Signature)>,
    ) -> Self {
        Self {
            amendment,
            signatures: Signatures::new(signatures),
        }
    }

    /// The amendment, once it checks that a quorum of the committee
    /// `vouchers` names signed it in its domain.
    ///
    /// # Errors
    ///
    /// When a signer is not a member, a signature is not its signer's, or
    /// the signers are fewer than a quorum.
    pub fn verify(&self, vouchers: &Vouchers) -> Result<&Amendment, Rejection> {
        self.signatures.verify(
            vouchers.committee(),
            &self.amendment.statement(vouchers.domain()),
        )?;
        Ok(&self.amendment)
    }

    /// The order of it, as a block holds it.
    ///
    /// # Errors
    ///
    /// When a part is too long for its prefix.
    pub fn order(&self) -> io::Result<Order> {
        let mut bytes = Vec::new();
        self.encode(&mut bytes)?;
        Ok(Order::Amend(bytes))
    }

    /// Writes the amendment, then the count of signatures, `u32`, and
    /// each signer and signature, in signer order.
    ///
    /// # Errors
    ///
    /// When `out` fails, or a part is too long for its prefix.
    pub(crate) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.amendment.encode(out)?;
        self.signatures.encode(out)
    }

    /// Reads what [`AmendmentCertificate::encode`] wrote.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let amendment = Amendment::decode(reader)?;
        let signatures = Signatures::decode(reader)?;
        Ok(Self {
            amendment,
            signatures,
        })
    }
}

/// Leave for an operator to import keys from a space it runs into a
/// span of the shard, or the end of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Feed {
    operator: Principal,
    source: SpaceId,
    grant: Grant,
}

/// What a feed grants its operator.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Grant {
    /// Imports into this span, in place of any span granted before.
    Into(Span),
    /// No imports: it takes away the span granted before.
    Withdrawn,
}

/// The tag of [`Grant::Withdrawn`].
const WITHDRAWN: u8 = 0;
/// The tag of [`Grant::Into`].
const INTO: u8 = 1;

impl Feed {
    /// Leave for `operator` to import keys of `source` into `span`.
    #[must_use]
    pub const fn new(operator: Principal, source: SpaceId, span: Span) -> Self {
        Self {
            operator,
            source,
            grant: Grant::Into(span),
        }
    }

    /// The end of `operator`'s leave to import keys of `source`.
    #[must_use]
    pub const fn withdrawn(operator: Principal, source: SpaceId) -> Self {
        Self {
            operator,
            source,
            grant: Grant::Withdrawn,
        }
    }

    /// Who imports.
    #[must_use]
    pub const fn operator(&self) -> Principal {
        self.operator
    }

    /// The space the keys come from.
    #[must_use]
    pub const fn source(&self) -> SpaceId {
        self.source
    }

    /// What it grants.
    #[must_use]
    pub const fn grant(&self) -> &Grant {
        &self.grant
    }

    /// Writes the operator with its length, the space, `u32`, then
    /// the grant: 1 and the span, or 0 for a withdrawal.
    ///
    /// # Errors
    ///
    /// When `out` fails, or a part is too long for its prefix.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        put_principal(out, self.operator)?;
        out.write_all(&self.source.get().to_le_bytes())?;
        match &self.grant {
            Grant::Into(span) => {
                out.write_all(&[INTO])?;
                span.encode(out)
            }
            Grant::Withdrawn => out.write_all(&[WITHDRAWN]),
        }
    }

    /// Reads what [`Feed::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When the bytes end early, or the operator, grant or span does not
    /// parse.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let operator = read_principal(reader)?;
        let source = SpaceId::new(reader.read()?);
        match reader.read::<u8>()? {
            INTO => Ok(Self::new(operator, source, Span::decode(reader)?)),
            WITHDRAWN => Ok(Self::withdrawn(operator, source)),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// Shows `<operator> from <space> into <span>`, or `<operator> from
/// <space> withdrawn`.
impl fmt::Display for Feed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} from {} ", self.operator, self.source)?;
        match &self.grant {
            Grant::Into(span) => write!(f, "into {span}"),
            Grant::Withdrawn => f.write_str("withdrawn"),
        }
    }
}

/// The feeds of a shard, one span for each operator and space.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Feeds {
    spans: BTreeMap<(Principal, SpaceId), Span>,
}

impl Feeds {
    /// None.
    #[must_use]
    pub const fn none() -> Self {
        Self {
            spans: BTreeMap::new(),
        }
    }

    /// The same feeds, and `feed` in place of the one its operator had
    /// from its space, or without that one if `feed` withdraws it.
    #[must_use]
    pub fn with(mut self, feed: Feed) -> Self {
        self.set(feed);
        self
    }

    /// Takes `feed` in place of the one its operator had from its
    /// space, or takes that one away if `feed` withdraws it.
    pub(crate) fn set(&mut self, feed: Feed) {
        let at = (feed.operator, feed.source);
        drop(match feed.grant {
            Grant::Into(span) => self.spans.insert(at, span),
            Grant::Withdrawn => self.spans.remove(&at),
        });
    }

    /// The space from which `operator` may import every key of
    /// `span`, if any: the first it feeds from.
    pub(crate) fn source(&self, operator: Principal, span: &Span) -> Option<SpaceId> {
        let (start, end) = span.clip(Bound::Unbounded, Bound::Unbounded);
        self.spans
            .range((operator, SpaceId::new(0))..)
            .take_while(|((fed, _), _)| *fed == operator)
            .find(|(_, fed)| fed.holds(start, end))
            .map(|((_, source), _)| *source)
    }

    /// Each feed, by operator and space.
    pub fn iter(&self) -> impl Iterator<Item = Feed> + '_ {
        self.spans
            .iter()
            .map(|((operator, source), span)| Feed::new(*operator, *source, span.clone()))
    }

    /// Writes the count of feeds, `u32`, then each, by operator and
    /// space.
    pub(crate) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        put_count(out, self.spans.len())?;
        self.iter().try_for_each(|feed| feed.encode(out))
    }

    /// Reads what [`Feeds::encode`] wrote: the feeds must come in order,
    /// each operator and space once, and grant a span.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut spans = BTreeMap::new();
        for _ in 0..read_count(reader)? {
            let feed = Feed::decode(reader)?;
            let at = (feed.operator, feed.source);
            let Grant::Into(span) = feed.grant else {
                return Err(DecodeError::Invalid);
            };
            if spans.last_key_value().is_some_and(|(last, _)| *last >= at) {
                return Err(DecodeError::Invalid);
            }
            drop(spans.insert(at, span));
        }
        Ok(Self { spans })
    }
}

impl FromIterator<Feed> for Feeds {
    fn from_iter<I: IntoIterator<Item = Feed>>(iter: I) -> Self {
        iter.into_iter().fold(Self::none(), Self::with)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader};
    use oleaph_consensus::NodeId;
    use oleaph_shard::{Shard, ShardId, ShardState, Split};
    use std::collections::BTreeSet;

    use oleaph_crypto::Principal;
    use oleaph_storage::{Deadline, End, SpaceId, Span, Version};
    use proptest::prelude::*;

    use super::{
        Amendment, AmendmentCertificate, Following, Granted, Heir, Peers, Proving, Setting, Taking,
        Terms,
    };
    use crate::committee::{Domain, Vouchers};
    use crate::fixture::{DOMAIN, Tick, committee, key, vouchers};
    use crate::order::Conveyance;
    use crate::order::Order;
    use crate::rejection::Rejection;
    use crate::replica::Annals;
    use crate::replica::ledger::{Ledger, Settled};
    use crate::replica::terms::{Feed, Feeds};
    use crate::view::Epoch;

    /// `amendment`, signed by `signers` in `domain`.
    fn signed(amendment: &Amendment, domain: Domain, signers: &[u64]) -> AmendmentCertificate {
        let signatures: Vec<_> = signers
            .iter()
            .map(|node| amendment.endorse(&key(*node), domain, NodeId::new(*node)))
            .collect();
        AmendmentCertificate::new(amendment.clone(), signatures)
    }

    fn encoded(terms: &Terms) -> Vec<u8> {
        let mut out = Vec::new();
        terms.encode(&mut out).unwrap();
        out
    }

    fn decoded(bytes: &[u8]) -> Result<Terms, DecodeError> {
        let mut reader = Reader::new(bytes);
        let terms = Terms::decode(&mut reader)?;
        reader.finish()?;
        Ok(terms)
    }

    fn operator() -> Principal {
        Principal::of(&key(1).verifying_key())
    }

    fn peer(shard: u64) -> Setting {
        Setting::Peer(
            ShardId::new(shard),
            SpaceId::DEFAULT,
            Vouchers::new(Epoch::FIRST, committee(), Domain::new([2; 32])),
        )
    }

    #[test]
    fn terms_show_how_the_shard_decides_and_on_whose_word() {
        assert_eq!(Terms::first().to_string(), "0: on word", "first");
        let mut terms = Terms::first()
            .with(Setting::Prove)
            .with(Setting::Peer(
                ShardId::new(41),
                SpaceId::DEFAULT,
                vouchers(),
            ))
            .with(Setting::Mix(SpaceId::DEFAULT));
        terms.serial = 3;
        assert_eq!(
            terms.to_string(),
            "3: proven, peer s41 of sp0, mix sp0",
            "amended"
        );
        let believed: Vec<_> = terms.peers().collect();
        assert_eq!(believed, [(ShardId::new(41), &vouchers())]);
    }

    #[test]
    fn terms_show_who_feeds_the_shard() {
        let feed = Feed::new(operator(), SpaceId::new(3), Span::FULL);
        let terms = Terms::first().with(Setting::Feed(feed.clone()));
        assert_eq!(terms.to_string(), format!("0: on word, feed {feed}"));
        assert_eq!(
            terms.feeds().source(operator(), &Span::FULL),
            Some(SpaceId::new(3)),
            "fed"
        );
    }

    #[test]
    fn a_followed_registry_s_feeds_take_the_place_of_the_terms() {
        let fed = |source| Setting::Feed(Feed::new(operator(), SpaceId::new(source), Span::FULL));
        let mut terms = Terms::first()
            .with(fed(3))
            .with(Setting::Follow(ShardId::new(1)));
        let listed = Feeds::none().with(Feed::new(operator(), SpaceId::new(4), Span::FULL));
        terms.follow(
            2,
            Peers::none(),
            Granted::new(BTreeSet::new(), listed.clone()),
        );
        assert_eq!(terms.feeds(), &listed, "the registry's");
        let mut unfollowed = Terms::first().with(fed(3));
        let before = unfollowed.clone();
        unfollowed.follow(2, Peers::none(), Granted::new(BTreeSet::new(), listed));
        assert_eq!(unfollowed, before, "none followed");
    }

    #[test]
    fn a_shard_proves_only_once_its_terms_say_so_and_not_for_mixed_spaces() {
        let mixed = SpaceId::new(3);
        let on_word = Terms::first().with(Setting::Mix(mixed)).with(peer(2));
        assert_eq!(on_word.taking(SpaceId::DEFAULT), Taking::OnWord, "first");
        let proving = on_word.with(Setting::Prove);
        let Taking::Proven(peers) = proving.taking(SpaceId::DEFAULT) else {
            panic!("proving");
        };
        assert!(peers.of(ShardId::new(2)).is_some(), "its peer");
        assert!(peers.of(ShardId::new(3)).is_none(), "no other");
        assert_eq!(proving.taking(mixed), Taking::OnWord, "mixed");
        assert_eq!(proving.serial(), 0, "a charter amends nothing");
    }

    #[test]
    fn a_peer_takes_the_place_of_the_one_before() {
        let replaced = Terms::first().with(peer(2)).with(Setting::Peer(
            ShardId::new(2),
            SpaceId::DEFAULT,
            Vouchers::new(Epoch::FIRST, committee(), Domain::new([4; 32])),
        ));
        assert_eq!(
            replaced.peers.of(ShardId::new(2)).map(Vouchers::domain),
            Some(Domain::new([4; 32])),
            "the newer"
        );
        assert_eq!(
            replaced.peers,
            Peers::none()
                .with(
                    ShardId::new(2),
                    Vouchers::new(Epoch::FIRST, committee(), Domain::new([4; 32]))
                )
                .keeping(ShardId::new(2), SpaceId::DEFAULT)
        );
    }

    #[test]
    fn an_amendment_needs_a_quorum_that_signed_it_in_the_domain() {
        let amendment = Amendment::new(0, Setting::Prove);
        let other = Domain::new([7; 32]);
        let cases = [
            (
                signed(&amendment, DOMAIN, &[1, 2]),
                Rejection::Short { have: 2, need: 3 },
            ),
            (
                signed(&amendment, other, &[1, 2, 3]),
                Rejection::Forged(NodeId::new(1)),
            ),
            (
                signed(&amendment, DOMAIN, &[1, 2, 5]),
                Rejection::Stranger(NodeId::new(5)),
            ),
        ];
        for (certificate, rejection) in cases {
            let mut terms = Terms::first();
            assert_eq!(
                terms.amend(&certificate, &vouchers()),
                Err(rejection),
                "{rejection}"
            );
            assert_eq!(terms, Terms::first(), "unchanged");
        }
        let mut terms = Terms::first();
        let certificate = signed(&amendment, DOMAIN, &[1, 2, 3, 4]);
        assert_eq!(terms.amend(&certificate, &vouchers()), Ok(1), "all four");
        assert_eq!(terms.proving, Proving::Proven, "made");
        assert_eq!(
            certificate.verify(&vouchers()),
            Ok(&amendment),
            "its amendment"
        );
    }

    #[test]
    fn amendments_come_in_turn_up_to_the_last_serial() {
        let mut terms = Terms::first();
        let later = signed(&Amendment::new(1, Setting::Prove), DOMAIN, &[1, 2, 3]);
        assert_eq!(
            terms.amend(&later, &vouchers()),
            Err(Rejection::OutOfTurn(0)),
            "not yet"
        );
        terms.serial = u64::MAX;
        let last = signed(
            &Amendment::new(u64::MAX, Setting::Prove),
            DOMAIN,
            &[1, 2, 3],
        );
        assert_eq!(
            terms.amend(&last, &vouchers()),
            Err(Rejection::OutOfTurn(u64::MAX)),
            "none past the last"
        );
        assert_eq!(terms.proving, Proving::OnWord, "unchanged");
    }

    #[test]
    fn terms_decode_only_in_order() {
        let terms = Terms::first()
            .with(Setting::Mix(SpaceId::new(1)))
            .with(Setting::Mix(SpaceId::new(2)))
            .with(peer(1))
            .with(peer(2));
        let bytes = encoded(&terms);
        assert_eq!(decoded(&bytes), Ok(terms), "round trip");
        // The heading at the end.
        let on = {
            let mut heading = Vec::new();
            Terms::first().heading().encode(&mut heading);
            heading.len()
        };
        // The spaces, then one byte, following none, four each, no
        // feeds and no controllers, one, no conveyance, and four, no heirs.
        let mixed_at = bytes.len().checked_sub(on + 22).unwrap();
        let mixed_end = bytes.len().checked_sub(on + 14).unwrap();
        let mut swapped = bytes.clone();
        swapped[mixed_at..mixed_end].copy_from_slice(&[2, 0, 0, 0, 1, 0, 0, 0]);
        assert_eq!(decoded(&swapped), Err(DecodeError::Invalid), "spaces");
        let mut twice = bytes;
        twice[mixed_at..mixed_end].copy_from_slice(&[1, 0, 0, 0, 1, 0, 0, 0]);
        assert_eq!(decoded(&twice), Err(DecodeError::Invalid), "a space twice");
        let mut unknown = encoded(&Terms::first());
        unknown[8] = 2;
        assert_eq!(decoded(&unknown), Err(DecodeError::Tag(2)), "proving");
        let mut out_of_order = encoded(&Terms::first().with(peer(1)).with(peer(2)));
        let at = 13;
        out_of_order[at] = 3;
        assert_eq!(decoded(&out_of_order), Err(DecodeError::Invalid), "peers");
        let mut following = encoded(&Terms::first());
        let flag = following.len().checked_sub(on + 14).unwrap();
        following[flag] = 2;
        assert_eq!(decoded(&following), Err(DecodeError::Tag(2)), "following");
        let one = encoded(&Terms::first().with(Setting::Control(operator())));
        // The count of controllers, then one byte, no conveyance, and four, no
        // heirs.
        let start = encoded(&Terms::first()).len().checked_sub(on + 9).unwrap();
        let (named, end) = one[start + 4..].split_at(one.len() - start - on - 9);
        let doubled = [&one[..start], &[2, 0, 0, 0], named, named, end].concat();
        assert_eq!(
            decoded(&doubled),
            Err(DecodeError::Invalid),
            "a controller twice"
        );
        let mut conveying = encoded(&Terms::first());
        let conveys = conveying.len().checked_sub(on + 5).unwrap();
        conveying[conveys] = 2;
        assert_eq!(decoded(&conveying), Err(DecodeError::Tag(2)), "conveying");
    }

    #[test]
    fn a_controller_controls_until_it_relinquishes() {
        let other = Principal::of(&key(2).verifying_key());
        let terms = Terms::first();
        assert!(!terms.controls(operator()), "no one at first");
        let named = terms.clone().with(Setting::Control(operator()));
        assert!(named.controls(operator()), "named");
        assert!(!named.controls(other), "no other");
        assert_ne!(named.digest(), terms.digest(), "attested");
        assert_eq!(
            named.to_string(),
            format!("0: on word, controller {}", operator())
        );
        let mut listed = named.clone().with(Setting::Follow(ShardId::new(1)));
        listed.follow(2, Peers::none(), Granted::default());
        assert!(listed.controls(operator()), "whatever a registry lists");
        assert_eq!(named.with(Setting::Relinquish(operator())), terms);
    }

    #[test]
    fn terms_round_trip_with_the_conveyance_the_registry_holds_open() {
        let whole = Shard::whole(SpaceId::DEFAULT, ShardId::new(1));
        let halves = whole.split(&Split::new("m", ShardId::new(2), whole.epoch()));
        let halves = halves.unwrap();
        let span = Span::new("a", End::Before(b"c".to_vec())).unwrap();
        let until = Deadline::from_millis(9);
        let conveyance = Conveyance::new(span, halves.left(), halves.right(), until).unwrap();
        let granted = Granted::new(BTreeSet::new(), Feeds::none());
        let mut terms = Terms::first().with(Setting::Follow(ShardId::new(4)));
        terms.follow(
            1,
            Peers::none(),
            granted.clone().conveying(conveyance.clone()),
        );
        assert!(terms.is_conveying());
        assert_eq!(terms.giving(conveyance.giver()), Some(&conveyance));
        assert_eq!(terms.giving(conveyance.taker()), None, "it takes them");
        assert_eq!(decoded(&encoded(&terms)), Ok(terms.clone()));
        assert!(terms.to_string().contains("convey"), "{terms}");
        terms.follow(2, Peers::none(), granted);
        assert_eq!(terms.giving(conveyance.giver()), None, "settled");
        assert!(!terms.is_conveying());
    }

    #[test]
    fn every_setting_round_trips_in_an_amendment() {
        let feed = Feed::new(operator(), SpaceId::new(3), Span::FULL);
        let settings = [
            Setting::Prove,
            peer(2),
            Setting::Mix(SpaceId::new(3)),
            Setting::Follow(ShardId::new(4)),
            Setting::Feed(feed),
            Setting::Control(operator()),
            Setting::Relinquish(operator()),
            Setting::Replace(ShardId::new(5), Heir::new(ShardId::new(6), DOMAIN)),
        ];
        for setting in settings {
            let certificate = signed(&Amendment::new(5, setting), DOMAIN, &[1]);
            let mut bytes = Vec::new();
            certificate.encode(&mut bytes).unwrap();
            let mut reader = Reader::new(&bytes);
            let decoded = AmendmentCertificate::decode(&mut reader);
            assert_eq!(decoded, Ok(certificate));
            assert_eq!(reader.finish(), Ok(()));
        }
    }

    #[test]
    fn terms_name_the_last_heir_of_each_shard() {
        let [first, second] = [5, 6].map(|id| Heir::new(ShardId::new(id), DOMAIN));
        let replaced = |shard, heir| Setting::Replace(ShardId::new(shard), heir);
        let terms = Terms::first()
            .with(replaced(3, first))
            .with(replaced(4, first))
            .with(replaced(3, second));
        assert_eq!(terms.heir(ShardId::new(3)), Some(second));
        assert_eq!(terms.heir(ShardId::new(5)), None);
        let all = [(ShardId::new(3), second), (ShardId::new(4), first)];
        assert_eq!(terms.heirs().collect::<Vec<_>>(), all);
        let shown =
            format!("0: on word, replace s3 by s6 of {DOMAIN}, replace s4 by s5 of {DOMAIN}");
        assert_eq!(terms.to_string(), shown);

        // They are held in the order of their ids, each once.
        let mut bytes = encoded(&terms);
        let one_held = 8 + 8 + 32;
        let before = bytes.len() - 2 * one_held;
        let (_, heirs) = bytes.split_at_mut(before);
        let (one, other) = heirs.split_at_mut(one_held);
        one.swap_with_slice(other);
        assert_eq!(decoded(&bytes), Err(DecodeError::Invalid));
    }

    #[test]
    fn signatures_decode_only_in_order() {
        let amendment = Amendment::new(0, Setting::Prove);
        let certificate = signed(&amendment, DOMAIN, &[1, 2]);
        let mut whole = Vec::new();
        certificate.encode(&mut whole).unwrap();
        let decode = |bytes: &[u8]| {
            let mut reader = Reader::new(bytes);
            AmendmentCertificate::decode(&mut reader)
        };
        assert_eq!(decode(&whole), Ok(certificate), "round trip");
        // The amendment is a serial and a tag, then a count: the first
        // signer follows.
        let second = signed(&amendment, DOMAIN, &[2]);
        let mut one = Vec::new();
        second.encode(&mut one).unwrap();
        let entry = &one[13..];
        let doubled = [&one[..9], &[2, 0, 0, 0], entry, entry].concat();
        assert_eq!(
            decode(&doubled),
            Err(DecodeError::Invalid),
            "a signer twice"
        );
        assert_eq!(decode(&[0; 8]), Err(DecodeError::Truncated), "short");
        let unknown = [&[0; 8][..], &[9]].concat();
        assert_eq!(decode(&unknown), Err(DecodeError::Tag(9)), "a setting");
    }

    /// `setting`, amending the terms of `serial`, signed by `signers`.
    fn amendment(serial: u64, setting: Setting, signers: &[u64]) -> Vec<u8> {
        signed(&Amendment::new(serial, setting), DOMAIN, signers)
            .order()
            .unwrap()
            .encode()
    }

    #[test]
    fn an_amendment_changes_the_terms_once_and_in_turn() {
        let mut ledger = Ledger::new(ShardState::default());
        let before = ledger.attested();
        let first = amendment(0, Setting::Prove, &[1, 2, 3]);
        let block = Tick::untimed(vec![first.clone()]);
        assert_eq!(
            ledger.apply(&block, &vouchers()),
            vec![Settled::Amended(1)],
            "amended"
        );
        assert_eq!(ledger.terms().serial(), 1, "the next serial");
        assert_eq!(
            ledger.terms().taking(SpaceId::DEFAULT),
            Taking::Proven(&Peers::none()),
            "proving"
        );
        assert_eq!(ledger.kv().version(), Version::new(0), "no version taken");
        assert_ne!(ledger.attested(), before, "the attested root covers them");
        assert_eq!(ledger.attested(), ledger.afresh(), "as a fresh tree");
        let again = Tick::untimed(vec![first]);
        assert_eq!(
            ledger.apply(&again, &vouchers()),
            vec![Settled::Refused(Rejection::OutOfTurn(1))],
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
        let block = Tick::untimed(commands);
        assert_eq!(
            ledger.apply(&block, &vouchers()),
            vec![
                Settled::Refused(Rejection::Short { have: 2, need: 3 }),
                Settled::Refused(Rejection::Stranger(NodeId::new(5))),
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
        let mix = amendment(0, Setting::Mix(SpaceId::new(3)), &[1, 2, 3]);
        let first = Tick::untimed(vec![mix]);
        let _first = ledger.apply(&first, &vouchers());
        let snapshot = ledger.checkpoint_from(&Annals::default(), &[]).unwrap();
        let mut fresh = Ledger::new(ShardState::default());
        let encoded = ledger.encoded();
        let _taken = fresh.leap(snapshot.milestone(), &encoded).unwrap();
        assert_eq!(fresh.terms(), ledger.terms(), "the same terms");
        assert_eq!(fresh.attested(), ledger.attested(), "the same root");
    }

    proptest! {
        #[test]
        fn terms_round_trip(
            mixed in proptest::collection::btree_set(any::<u32>(), 0..4),
            peers in proptest::collection::btree_set(any::<u64>(), 0..3),
            prove in any::<bool>(),
            serial in any::<u64>(),
            following in proptest::option::of((any::<u64>(), any::<u64>())),
            fed in proptest::option::of(any::<u32>()),
            controllers in proptest::collection::btree_set(1_u64..9, 0..4),
            heirs in proptest::collection::btree_map(any::<u64>(), any::<(u64, [u8; 32])>(), 0..4),
        ) {
            let mut terms = mixed
                .into_iter()
                .fold(Terms::first(), |terms, space| terms.with(Setting::Mix(SpaceId::new(space))));
            terms = peers.into_iter().fold(terms, |terms, shard| terms.with(peer(shard)));
            if prove {
                terms = terms.with(Setting::Prove);
            }
            if let Some(source) = fed {
                let feed = Feed::new(operator(), SpaceId::new(source), Span::FULL);
                terms = terms.with(Setting::Feed(feed));
            }
            terms = controllers.into_iter().fold(terms, |terms, seed| {
                terms.with(Setting::Control(Principal::of(&key(seed).verifying_key())))
            });
            terms = heirs.into_iter().fold(terms, |terms, (shard, (heir, domain))| {
                let heir = Heir::new(ShardId::new(heir), Domain::new(domain));
                terms.with(Setting::Replace(ShardId::new(shard), heir))
            });
            terms.serial = serial;
            terms.following = following.map(|(registry, version)| Following {
                registry: ShardId::new(registry),
                version,
            });
            prop_assert_eq!(decoded(&encoded(&terms)), Ok(terms.clone()));
            let other = terms.clone().with(Setting::Mix(SpaceId::new(u32::MAX)));
            prop_assert_eq!(terms.digest() == other.digest(), terms == other);
        }

        #[test]
        fn decoding_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..128)) {
            let _terms = decoded(&bytes);
            let _certificate = AmendmentCertificate::decode(&mut Reader::new(&bytes));
        }
    }
}

#[cfg(test)]
mod fed {
    use oleaph_codec::{DecodeError, Reader};
    use oleaph_crypto::Principal;
    use oleaph_storage::{End, SpaceId, Span};
    use proptest::prelude::*;

    use super::{Feed, Feeds};
    use crate::fixture::key;

    fn operator(seed: u64) -> Principal {
        Principal::of(&key(seed).verifying_key())
    }

    fn span(start: &str, end: &str) -> Span {
        Span::new(start, End::Before(end.as_bytes().to_vec())).unwrap()
    }

    fn encoded(feeds: &Feeds) -> Vec<u8> {
        let mut out = Vec::new();
        feeds.encode(&mut out).unwrap();
        out
    }

    fn decoded(bytes: &[u8]) -> Result<Feeds, DecodeError> {
        let mut reader = Reader::new(bytes);
        let feeds = Feeds::decode(&mut reader)?;
        reader.finish()?;
        Ok(feeds)
    }

    #[test]
    fn an_operator_imports_only_inside_a_span_it_feeds() {
        let (one, two) = (operator(1), operator(2));
        let feeds = Feeds::none()
            .with(Feed::new(one, SpaceId::new(3), span("c", "f")))
            .with(Feed::new(one, SpaceId::new(5), span("m", "p")))
            .with(Feed::new(two, SpaceId::new(4), span("a", "z")));
        let source = |operator, start, end| feeds.source(operator, &span(start, end));
        assert_eq!(source(one, "c", "f"), Some(SpaceId::new(3)), "all");
        assert_eq!(source(one, "d", "e"), Some(SpaceId::new(3)), "within");
        assert_eq!(source(one, "n", "o"), Some(SpaceId::new(5)), "another");
        assert_eq!(source(one, "b", "e"), None, "before");
        assert_eq!(source(one, "d", "g"), None, "past");
        assert_eq!(source(one, "d", "n"), None, "across two");
        assert_eq!(source(two, "d", "e"), Some(SpaceId::new(4)), "theirs");
        assert_eq!(source(operator(3), "d", "e"), None, "a stranger");
        let everything = Span::new("", End::Unbounded).unwrap();
        assert_eq!(feeds.source(two, &everything), None, "unbounded");
    }

    #[test]
    fn feeds_are_collected_as_they_would_be_set() {
        let feed =
            |space, start, end| Feed::new(operator(1), SpaceId::new(space), span(start, end));
        let all = [feed(3, "c", "f"), feed(5, "m", "p"), feed(3, "x", "y")];
        let feeds: Feeds = all.iter().cloned().collect();
        let [first, second, third] = all;
        assert_eq!(
            feeds,
            Feeds::none()
                .with(first)
                .with(second.clone())
                .with(third.clone())
        );
        assert!(feeds.iter().eq([third, second]));
    }

    #[test]
    fn a_later_feed_takes_the_place_of_the_one_before() {
        let one = operator(1);
        let feeds = Feeds::none()
            .with(Feed::new(one, SpaceId::new(3), span("c", "f")))
            .with(Feed::new(one, SpaceId::new(3), span("x", "y")));
        assert_eq!(feeds.source(one, &span("c", "f")), None, "gone");
        assert_eq!(
            feeds.source(one, &span("x", "y")),
            Some(SpaceId::new(3)),
            "in its place"
        );
        assert_eq!(feeds.iter().count(), 1, "one");
        let gone = feeds.with(Feed::withdrawn(one, SpaceId::new(3)));
        assert_eq!(gone.source(one, &span("x", "y")), None, "withdrawn");
        assert_eq!(gone, Feeds::none(), "none left");
    }

    #[test]
    fn feeds_decode_only_in_order() {
        let first = Feed::new(operator(1), SpaceId::new(3), span("c", "f"));
        let second = Feed::new(operator(1), SpaceId::new(4), span("c", "f"));
        let feeds: Feeds = [first.clone(), second.clone()].into_iter().collect();
        assert_eq!(decoded(&encoded(&feeds)), Ok(feeds), "round trip");
        let mut swapped = 2_u32.to_le_bytes().to_vec();
        second.encode(&mut swapped).unwrap();
        first.encode(&mut swapped).unwrap();
        assert_eq!(decoded(&swapped), Err(DecodeError::Invalid), "swapped");
        let mut twice = 2_u32.to_le_bytes().to_vec();
        first.encode(&mut twice).unwrap();
        first.encode(&mut twice).unwrap();
        assert_eq!(decoded(&twice), Err(DecodeError::Invalid), "twice");
        let mut withdrawn = 1_u32.to_le_bytes().to_vec();
        Feed::withdrawn(operator(1), SpaceId::new(3))
            .encode(&mut withdrawn)
            .unwrap();
        assert_eq!(
            decoded(&withdrawn),
            Err(DecodeError::Invalid),
            "a withdrawal is no feed to keep"
        );
        let mut stranger = 1_u32.to_le_bytes().to_vec();
        stranger.extend_from_slice(&30_u32.to_le_bytes());
        stranger.extend_from_slice(&[1; 30]);
        assert_eq!(
            decoded(&stranger),
            Err(DecodeError::Invalid),
            "too long a principal"
        );
    }

    #[test]
    fn a_feed_shows_who_imports_from_where_into_what() {
        let feed = Feed::new(operator(1), SpaceId::new(3), span("c", "f"));
        assert_eq!(
            feed.to_string(),
            format!("{} from sp3 into {}", operator(1), span("c", "f"))
        );
        let withdrawn = Feed::withdrawn(operator(1), SpaceId::new(3));
        assert_eq!(
            withdrawn.to_string(),
            format!("{} from sp3 withdrawn", operator(1))
        );
    }

    proptest! {
        #[test]
        fn feeds_round_trip(
            feeds in proptest::collection::vec(
                (1_u64..4, any::<u32>(), proptest::collection::vec(any::<u8>(), 0..3)),
                0..5,
            ),
        ) {
            let feeds: Feeds = feeds
                .into_iter()
                .map(|(seed, source, start)| {
                    let span = Span::new(start, End::Unbounded).unwrap();
                    Feed::new(operator(seed), SpaceId::new(source), span)
                })
                .collect();
            prop_assert_eq!(decoded(&encoded(&feeds)), Ok(feeds));
        }

        #[test]
        fn a_feed_round_trips(seed in 1_u64..4, source in any::<u32>(), into in any::<bool>()) {
            let (operator, source) = (operator(seed), SpaceId::new(source));
            let feed = if into {
                Feed::new(operator, source, span("c", "f"))
            } else {
                Feed::withdrawn(operator, source)
            };
            let mut bytes = Vec::new();
            feed.encode(&mut bytes).unwrap();
            let mut reader = Reader::new(&bytes);
            prop_assert_eq!(Feed::decode(&mut reader), Ok(feed));
            prop_assert_eq!(reader.finish(), Ok(()));
        }

        #[test]
        fn decoding_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..128)) {
            let _feeds = decoded(&bytes);
        }
    }
}
