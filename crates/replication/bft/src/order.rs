//! The commands a committee orders: what each asks, and a client's
//! signature on it.

use std::hash::{BuildHasher as _, RandomState};
use std::slice;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_crypto::{Broken, Chain, Derived, Principal, Signature, SigningKey, Trust};

use crate::committee::{Change, ChangeCertificate, Endorsement, NextKey};
use crate::view::Time;
use crate::wire::{put_count, put_signature, read_count, read_signature};

mod addressee;
pub(crate) mod callers;
pub(crate) mod chances;
mod conveyance;
mod division;
mod docket;
mod drawing;
mod founding;
mod reshaping;
mod word;

pub use addressee::{Addressee, LINGER};
pub use conveyance::Conveyance;
pub(crate) use conveyance::Passing;
pub use division::Division;
pub use docket::Docket;
pub(crate) use docket::{Asked, Gist, Illegible, Legend};
pub(crate) use drawing::{Drawing, Drew};
pub use founding::Founding;
pub use reshaping::{Consented, Reshaping};
pub(crate) use word::{Place, Word};

/// What one command of a block asks: a command for the shard, alone or
/// with the grounds for it, the change of committee that ends the epoch,
/// or an amendment to the shard's terms.
///
/// It encodes as a tag byte, then the [`SignedIngress`]; the change
/// certificate; the grounds, `u32` length prefixed, and the signed
/// ingress; or the amendment's bytes, to the end. A block may carry the
/// first and a batch with a number in place of the keys, one the ledger
/// gave them when it heard from the caller before.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Order {
    /// A command for the shard above, which decides what it means, as a
    /// client submitted and signed it.
    Command(SignedIngress),
    /// A committee change, which ends the epoch at the block that holds
    /// it once the committee admits it.
    Change(ChangeCertificate),
    /// A command for the shard, with the bytes of the
    /// [`Grounds`](crate::Grounds) its decision needs: proofs from other
    /// shards, which anyone may attach, so the client's signature does
    /// not cover them. The ledger reads them as it applies the command.
    Grounded(SignedIngress, Vec<u8>),
    /// The bytes of an [`AmendmentCertificate`](crate::AmendmentCertificate)
    /// to the shard's [`Terms`](crate::Terms), which the ledger reads and
    /// makes once it finds a quorum of the committee of the block's epoch
    /// signed it.
    Amend(Vec<u8>),
    /// The bytes of a [`Listed`](crate::Listed): proofs of what the
    /// registry the shard's terms follow lists for it, which the ledger
    /// takes once they check against the registry's committee.
    List(Vec<u8>),
    /// The bytes of a [`Succession`](crate::Succession) of the registry the
    /// shard's terms follow, or of any peer if they follow none: how the epoch
    /// of the committee they believe of it ended. The ledger takes it once that committee's closings check,
    /// and believes the next from then on.
    Succeed(Vec<u8>),
    /// One member's endorsement of a committee change. The core gathers
    /// the endorsements of the decided blocks, each member's last few, and
    /// once a quorum endorsed one change, offers the change, with their
    /// signatures, as a [`Order::Change`].
    Endorse(Change, Endorsement),
    /// One member's endorsement of a split of the shard's span, or of a
    /// handover of its keys. The core gathers them as it gathers
    /// endorsements of a change, each member's last few of either, for
    /// whoever records it in the registry.
    Reshape(Reshaping, Endorsement),
    /// One step of an import of keys into the shard, as its sender
    /// submitted and signed it: the ingress's command is the
    /// [`ImportStep`](crate::ImportStep) as it encodes. The bytes are the
    /// [`Grounds`](crate::Grounds) a settle needs, which anyone may attach
    /// as to [`Order::Grounded`]; any other step needs none.
    Import(SignedIngress, Vec<u8>),
    /// Commands for the shard, as one client submitted and signed them
    /// together; each applies as a [`Order::Command`] does.
    Batch(SignedBatch),
    /// What came back to one member of the committee for a request an app
    /// of the shard made of the web, an
    /// [`Outcalled`](oleaph_storage::Outcalled) as it encodes, which the
    /// member signed. The ledger hands the app what enough members say
    /// alike.
    Answer(Vec<u8>, Endorsement),
    /// What one member of the committee found of a new version of an app that
    /// some people get first, a [`Report`](crate::Report) as it encodes,
    /// which the member signed. The ledger acts on what enough members say.
    Report(Vec<u8>, Endorsement),
    /// The bytes of a proof from another shard that an app there sent a
    /// message for keys of this one, or of what a message an app here sent
    /// came to there, which anyone may bring. The ledger takes it once it
    /// checks against that shard's committee.
    Carry(Vec<u8>),
    /// A [`Sighting`](crate::Sighting) as it encodes: a key that one member of
    /// the committee saw on the list of a CI service, which the member
    /// signed. A key that a quorum saw checks the tokens of that service.
    Seen(Vec<u8>, Endorsement),
    /// A [`Delivery`](crate::Delivery) as it encodes: a step in putting a
    /// version of an app of the shard, by the token of a job that may, which
    /// anyone may bring.
    Deliver(Vec<u8>),
    /// Nothing but a height, whose time the committee then signs: so that a
    /// record of a shard nobody writes to shows that nothing is missing. A
    /// member asks for it; it changes nothing, and nobody need sign it.
    Tick,
    /// Has the height that holds it have a random value that nobody knew
    /// before: a member gives it where the shard itself has an app do something
    /// that draws some, and puts it before an order that has one do so. Nobody
    /// need sign it.
    Ask,
    /// What one member says of the secrets that such values are made of: that
    /// it dealt some, or holds its shares of some. The member signed it.
    Deal(Vec<u8>, Endorsement),
    /// The key a member votes with in the next epoch, or in the shard a
    /// split makes. The core gathers them, each member's first for either,
    /// for the change or the split to name; one member's post has every
    /// other post its own.
    Next(NextKey),
}

const COMMAND: u8 = 0;
const CHANGE: u8 = 1;
const GROUNDED: u8 = 2;
const AMEND: u8 = 3;
const LIST: u8 = 4;
const ENDORSE: u8 = 5;
const RESHAPE: u8 = 6;
const IMPORT: u8 = 7;
const NEXT: u8 = 8;
const BATCH: u8 = 10;
const ANSWER: u8 = 11;
const CARRY: u8 = 12;
// 14 is an abridged order's (`callers`).
const TICK: u8 = 13;
const SUCCEED: u8 = 15;
const SEEN: u8 = 16;
const DELIVER: u8 = 17;
const REPORT: u8 = 18;
const ASK: u8 = 19;
const DEAL: u8 = 20;

impl Order {
    /// Whether `bytes`, a command as a block holds it, may be a change of
    /// the committee: no other command begins as one does.
    pub(crate) fn names_change(bytes: &[u8]) -> bool {
        bytes.first() == Some(&CHANGE)
    }

    /// Whether `bytes`, a command as a block holds it, asks for a random value
    /// of its height: alone, or with an order that may draw one
    /// ([`Docket::asking`]).
    fn names_ask(bytes: &[u8]) -> bool {
        bytes.first() == Some(&ASK)
    }

    /// The member's word of dealt secrets that `bytes`, a command as a block
    /// holds it, are, if they are one: no other command is read for that.
    fn as_deal(bytes: &[u8]) -> Option<(Vec<u8>, Endorsement)> {
        let [DEAL, ..] = bytes else {
            return None;
        };
        match Self::decode(bytes) {
            Ok(Self::Deal(word, by)) => Some((word, by)),
            Ok(_) | Err(_) => None,
        }
    }

    /// What of it a caller signed, if any.
    const fn signed(&self) -> Option<Signed<'_>> {
        match self {
            Self::Command(one) | Self::Grounded(one, _) | Self::Import(one, _) => {
                Some(Signed::One(one))
            }
            Self::Batch(batch) => Some(Signed::Many(batch)),
            Self::Change(_)
            | Self::Amend(_)
            | Self::List(_)
            | Self::Succeed(_)
            | Self::Endorse(..)
            | Self::Reshape(..)
            | Self::Answer(..)
            | Self::Seen(..)
            | Self::Deliver(_)
            | Self::Report(..)
            | Self::Carry(_)
            | Self::Next(_)
            | Self::Ask
            | Self::Deal(..)
            | Self::Tick => None,
        }
    }

    /// The ingresses it carries, signed or not, in order.
    pub(crate) fn ingresses(&self) -> slice::Iter<'_, Ingress> {
        self.signed().map_or_else(|| [].iter(), Signed::ingresses)
    }

    /// When the last of its ingresses expires, if it carries any.
    pub(crate) fn expiry(&self) -> Option<Time> {
        self.ingresses().map(Ingress::expiry).max()
    }

    /// The chain of keys its ingresses came with, as it encodes, if it
    /// carries any.
    pub(crate) fn keys(&self) -> Option<Vec<u8>> {
        self.signed().map(Signed::chain)
    }

    /// Checks what of its signature depends on when it is: that its chain, if
    /// it has one, lets its last key speak in a block made at `time`, as
    /// `trust` checks.
    fn stands(&self, time: Time, trust: &Trust) -> Result<(), Forgery> {
        self.signed()
            .map_or(Ok(()), |signed| signed.stands(time, trust))
    }

    /// Checks the rest: that the last key of its chain signed its ingresses,
    /// if it carries any, for `whom`, for the chain's caller.
    fn is_signed(&self, whom: &Addressee) -> Result<(), Forgery> {
        self.signed()
            .map_or(Ok(()), |signed| signed.is_signed(whom))
    }

    /// Its bytes, as a block holds them.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Self::Command(ingress) => {
                let mut out = vec![COMMAND];
                ingress.encode(&mut out);
                out
            }
            Self::Change(certificate) => {
                let mut out = vec![CHANGE];
                // Writing to a vector does not fail, and a committee
                // holds fewer members than a `u32` counts.
                let _written = certificate.encode(&mut out);
                out
            }
            Self::Grounded(ingress, grounds) => grounded(GROUNDED, ingress, grounds),
            Self::Import(ingress, grounds) => grounded(IMPORT, ingress, grounds),
            Self::Amend(certificate) => [&[AMEND], certificate.as_slice()].concat(),
            Self::List(listed) => [&[LIST], listed.as_slice()].concat(),
            Self::Succeed(succession) => [&[SUCCEED], succession.as_slice()].concat(),
            Self::Tick => vec![TICK],
            Self::Ask => vec![ASK],
            Self::Deal(word, by) => endorsed(DEAL, word, by),
            Self::Next(next) => {
                let mut out = vec![NEXT];
                // Writing to a vector does not fail.
                let _written = next.encode(&mut out);
                out
            }
            Self::Carry(carried) => [&[CARRY], carried.as_slice()].concat(),
            Self::Endorse(change, endorsement) => {
                let mut out = vec![ENDORSE];
                // Writing to a vector does not fail, and a committee
                // holds fewer members than a `u32` counts.
                let _change = change.encode(&mut out);
                let _endorsement = endorsement.encode(&mut out);
                out
            }
            Self::Reshape(reshaping, endorsement) => {
                let mut out = vec![RESHAPE];
                // Writing to a vector does not fail, and a key is shorter
                // than a `u32` counts.
                let _reshaping = reshaping.encode(&mut out);
                let _endorsement = endorsement.encode(&mut out);
                out
            }
            Self::Batch(batch) => {
                let mut out = vec![BATCH];
                batch.encode(&mut out);
                out
            }
            Self::Answer(answer, by) => endorsed(ANSWER, answer, by),
            Self::Seen(sighting, by) => endorsed(SEEN, sighting, by),
            Self::Deliver(delivery) => [&[DELIVER], delivery.as_slice()].concat(),
            Self::Report(report, by) => endorsed(REPORT, report, by),
        }
    }

    /// The order `bytes` encode.
    ///
    /// # Errors
    ///
    /// When they encode none: a faulty member put them in a block.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        match reader.read::<u8>()? {
            COMMAND => Ok(Self::Command(SignedIngress::decode(&mut reader)?)),
            CHANGE => {
                let certificate = ChangeCertificate::decode(&mut reader)?;
                reader.finish()?;
                Ok(Self::Change(certificate))
            }
            GROUNDED => {
                let grounds = reader.bytes()?.to_vec();
                Ok(Self::Grounded(SignedIngress::decode(&mut reader)?, grounds))
            }
            IMPORT => {
                let grounds = reader.bytes()?.to_vec();
                Ok(Self::Import(SignedIngress::decode(&mut reader)?, grounds))
            }
            AMEND => Ok(Self::Amend(bytes.get(1..).unwrap_or_default().to_vec())),
            LIST => Ok(Self::List(bytes.get(1..).unwrap_or_default().to_vec())),
            SUCCEED => Ok(Self::Succeed(bytes.get(1..).unwrap_or_default().to_vec())),
            CARRY => Ok(Self::Carry(bytes.get(1..).unwrap_or_default().to_vec())),
            TICK => {
                reader.finish()?;
                Ok(Self::Tick)
            }
            NEXT => {
                let next = NextKey::decode(&mut reader)?;
                reader.finish()?;
                Ok(Self::Next(next))
            }
            ENDORSE => {
                let change = Change::decode(&mut reader)?;
                let endorsement = Endorsement::decode(&mut reader)?;
                reader.finish()?;
                Ok(Self::Endorse(change, endorsement))
            }
            RESHAPE => {
                let reshaping = Reshaping::decode(&mut reader)?;
                let endorsement = Endorsement::decode(&mut reader)?;
                reader.finish()?;
                Ok(Self::Reshape(reshaping, endorsement))
            }
            ANSWER => {
                let by = Endorsement::decode(&mut reader)?;
                Ok(Self::Answer(reader.rest().to_vec(), by))
            }
            SEEN => {
                let by = Endorsement::decode(&mut reader)?;
                Ok(Self::Seen(reader.rest().to_vec(), by))
            }
            DELIVER => Ok(Self::Deliver(bytes.get(1..).unwrap_or_default().to_vec())),
            REPORT => {
                let by = Endorsement::decode(&mut reader)?;
                Ok(Self::Report(reader.rest().to_vec(), by))
            }
            ASK => reader.finish().map(|()| Self::Ask),
            DEAL => {
                let by = Endorsement::decode(&mut reader)?;
                Ok(Self::Deal(reader.rest().to_vec(), by))
            }
            BATCH => {
                let batch = SignedBatch::decode(&mut reader)?;
                reader.finish()?;
                Ok(Self::Batch(batch))
            }
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// The bytes of the order of `tag` that a member signed `bytes` for.
fn endorsed(tag: u8, bytes: &[u8], by: &Endorsement) -> Vec<u8> {
    let mut out = vec![tag];
    // Writing to a vector does not fail.
    let _by = by.encode(&mut out);
    out.extend_from_slice(bytes);
    out
}

/// What of an order one caller signed: an ingress alone, or several.
#[derive(Clone, Copy)]
enum Signed<'order> {
    One(&'order SignedIngress),
    Many(&'order SignedBatch),
}

impl<'order> Signed<'order> {
    /// The ingresses, in order.
    fn ingresses(self) -> slice::Iter<'order, Ingress> {
        match self {
            Self::One(one) => one.each(),
            Self::Many(many) => many.each(),
        }
    }

    /// The chain of keys they came with, as it encodes.
    fn chain(self) -> Vec<u8> {
        match self {
            Self::One(one) => one.chain(),
            Self::Many(many) => many.chain(),
        }
    }

    /// As [`Order::stands`].
    fn stands(self, time: Time, trust: &Trust) -> Result<(), Forgery> {
        match self {
            Self::One(one) => one.stands(time, trust),
            Self::Many(many) => many.stands(time, trust),
        }
    }

    /// As [`Order::is_signed`].
    fn is_signed(self, whom: &Addressee) -> Result<(), Forgery> {
        match self {
            Self::One(one) => one.is_signed(whom),
            Self::Many(many) => many.is_signed(whom),
        }
    }
}

/// The bytes of an order of `tag` that carries `ingress` and `grounds`:
/// `tag | grounds, with its length | ingress`.
fn grounded(tag: u8, ingress: &SignedIngress, grounds: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    // Grounds longer than a `u32` counts, which no block holds, would
    // not decode.
    let len = u32::try_from(grounds.len()).unwrap_or(u32::MAX);
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(grounds);
    ingress.encode(&mut out);
    out
}

/// The key derivation context of ingress ids. Fixed forever.
const INGRESS_CONTEXT: &str = "oleaph 2026-11 bft ingress id";

/// The key [`INGRESS_CONTEXT`] derives, worked out once.
static INGRESS_KEY: LazyLock<Derived> = LazyLock::new(|| Derived::from_context(INGRESS_CONTEXT));

/// The length of `sender`, which a principal keeps under 30.
fn sender_len(sender: Principal) -> u32 {
    u32::try_from(sender.as_bytes().len()).unwrap_or(u32::MAX)
}

/// What makes two submissions of the same command differ.
///
/// It needs to be unique, not secret: two submissions of one command
/// under one nonce and expiry apply once, as one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Nonce([u8; 16]);

impl Nonce {
    /// The nonce `bytes`.
    #[must_use]
    pub const fn new(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    /// A nonce that no other call returns, in this process or, with
    /// overwhelming likelihood, any other: the standard library's random
    /// hasher keys over a count of the calls.
    #[must_use]
    pub fn fresh() -> Self {
        static CALLS: AtomicU64 = AtomicU64::new(0);
        let call = CALLS.fetch_add(1, Ordering::Relaxed);
        let keys = RandomState::new();
        let high = keys.hash_one(call).to_le_bytes();
        let low = call.to_le_bytes();
        let mut bytes = [0; 16];
        let (first, last) = bytes.split_at_mut(8);
        first.copy_from_slice(&high);
        last.copy_from_slice(&low);
        Self(bytes)
    }

    /// Its bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }
}

/// The id of an [`Ingress`]: a hash over its encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct IngressId([u8; 32]);

impl IngressId {
    /// The id whose bytes are `bytes`.
    #[must_use]
    pub const fn new(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// Its bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// The first 16 of its bytes.
    pub(crate) fn start(&self) -> [u8; 16] {
        self.0.first_chunk().copied().unwrap_or_default()
    }

    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self(reader.read()?))
    }
}

/// A command for the shard, as a client submits it: the shard's command
/// with a nonce, the time past which it may no longer apply, and the
/// principal it applies as.
///
/// A client may hand the same ingress to several replicas, since it
/// cannot tell which of them lie, and a faulty member may put one in a
/// block that was decided before; the [`Ledger`](crate::Ledger) applies it once. The
/// nonce tells apart two submissions of the same command.
///
/// It encodes as its expiry, its nonce, its sender's length, `u32`, and
/// bytes, and the command's bytes as they are, to the end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ingress {
    expiry: Time,
    nonce: Nonce,
    sender: Principal,
    command: Vec<u8>,
    /// Its id, as the rest makes it: worked out once, since a member asks
    /// for it several times a write.
    id: IngressId,
}

impl Ingress {
    /// `command` from `sender`, which may apply in no block whose time is
    /// past `expiry`.
    #[must_use]
    pub fn new(expiry: Time, nonce: Nonce, sender: Principal, command: Vec<u8>) -> Self {
        let id = Self::id_of(expiry, nonce, sender, &command);
        Self {
            expiry,
            nonce,
            sender,
            command,
            id,
        }
    }

    /// Who sent it: the principal it applies as.
    #[must_use]
    pub const fn sender(&self) -> Principal {
        self.sender
    }

    /// The last block time at which it may apply.
    #[must_use]
    pub const fn expiry(&self) -> Time {
        self.expiry
    }

    /// The shard's command, as it encodes.
    #[must_use]
    pub fn command(&self) -> &[u8] {
        &self.command
    }

    /// The shard's command, as it encodes, taken out.
    #[must_use]
    pub fn into_command(self) -> Vec<u8> {
        self.command
    }

    /// Its id.
    #[must_use]
    pub const fn id(&self) -> IngressId {
        self.id
    }

    /// The id of the ingress these make: the hash, in the ingress id's
    /// context, of the ingress as it encodes.
    fn id_of(expiry: Time, nonce: Nonce, sender: Principal, command: &[u8]) -> IngressId {
        IngressId(INGRESS_KEY.hash([
            &expiry.get().to_le_bytes(),
            nonce.as_bytes(),
            &sender_len(sender).to_le_bytes(),
            sender.as_bytes(),
            command,
        ]))
    }

    /// The length of its sender, which a principal keeps under 30.
    fn sender_len(&self) -> u32 {
        sender_len(self.sender)
    }

    pub(crate) fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.expiry.get().to_le_bytes());
        out.extend_from_slice(self.nonce.as_bytes());
        out.extend_from_slice(&self.sender_len().to_le_bytes());
        out.extend_from_slice(self.sender.as_bytes());
        out.extend_from_slice(&self.command);
    }

    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let expiry = Time::new(reader.read()?);
        let nonce = Nonce(reader.read()?);
        let sender = Principal::from_bytes(reader.bytes()?).ok_or(DecodeError::Invalid)?;
        Ok(Self::new(expiry, nonce, sender, reader.rest().to_vec()))
    }

    /// As [`Ingress::encode`], without the sender, which whoever reads it
    /// knows otherwise.
    fn encode_unsent(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.expiry.get().to_le_bytes());
        out.extend_from_slice(self.nonce.as_bytes());
        out.extend_from_slice(&self.command);
    }

    /// What [`Ingress::encode_unsent`] wrote, from `sender`.
    fn decode_unsent(reader: &mut Reader<'_>, sender: Principal) -> Result<Self, DecodeError> {
        let expiry = Time::new(reader.read()?);
        let nonce = Nonce(reader.read()?);
        Ok(Self::new(expiry, nonce, sender, reader.rest().to_vec()))
    }
}

/// What an ingress signature is over, before whom it is for and the id.
const INGRESS_SIGNATURE: &[u8] = b"oleaph-bft ingress";

/// An [`Ingress`], signed for one shard by a key that speaks for its
/// sender: the sender's own, or the last of a [`Chain`] of delegations
/// from it, as Internet Identity's session keys are.
///
/// The signature is over its [`Addressee`], the shard and who keeps it, and
/// the ingress's id, so that it counts in no other shard, nor in the shard
/// of the same id in another cluster. The sender is the principal
/// the chain's root authenticates ([`Chain::sender`]), and every
/// delegation must last until the block that holds the ingress.
///
/// It encodes as the chain (its root, a key or a canister's, then the
/// count of the other delegations and each one's key, its end as a `u64`
/// and its signature), the signature, then the ingress.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedIngress {
    chain: Chain,
    signature: Signature,
    ingress: Ingress,
}

/// Why a signed ingress does not speak for its sender.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Forgery {
    /// The key does not authenticate the sender.
    #[error("the key is not the sender's")]
    Sender,
    /// The signature is not the key's, for this shard and who keeps it.
    #[error("the signature is not the key's, for this shard and who keeps it")]
    Signature,
    /// The delegations let no key speak for the sender when the block was
    /// made.
    #[error("the delegations let no key speak: {0}")]
    Delegation(Broken),
    /// A member put a number in place of the keys, and the ledger keeps
    /// none by it.
    #[error("the number stands for no keys")]
    Unknown,
}

impl SignedIngress {
    /// `ingress`, for `whom`, signed by `key`, whose principal must be
    /// its sender.
    #[must_use]
    pub fn sign(key: &SigningKey, whom: &Addressee, ingress: Ingress) -> Self {
        Self::delegated(Chain::direct(key.verifying_key()), key, whom, ingress)
    }

    /// `ingress`, for `whom`, signed by `session`, the key the last of
    /// `chain`'s delegations lets speak for its root, whose principal must
    /// be its sender.
    #[must_use]
    pub fn delegated(
        chain: Chain,
        session: &SigningKey,
        whom: &Addressee,
        ingress: Ingress,
    ) -> Self {
        let signature = session.sign(&signed(whom, &ingress));
        Self {
            chain,
            signature,
            ingress,
        }
    }

    /// The ingress, once it shows it speaks for its sender to `whom`, in
    /// a block made at `time`, with `trust` to check a chain from a
    /// canister.
    ///
    /// # Errors
    ///
    /// The [`Forgery`] it is.
    pub fn verify(&self, whom: &Addressee, time: Time, trust: &Trust) -> Result<&Ingress, Forgery> {
        self.stands(time, trust)?;
        self.is_signed(whom)?;
        Ok(&self.ingress)
    }

    /// Checks that its chain lets its last key speak in a block made at
    /// `time`, as `trust` checks.
    fn stands(&self, time: Time, trust: &Trust) -> Result<(), Forgery> {
        stands(&self.chain, time, trust)
    }

    /// Checks that the last key of its chain signed the ingress for `whom`,
    /// and that the ingress is the chain's caller's.
    fn is_signed(&self, whom: &Addressee) -> Result<(), Forgery> {
        if self.ingress.sender() != self.chain.sender() {
            return Err(Forgery::Sender);
        }
        let message = signed(whom, &self.ingress);
        let good = self.chain.last().verify(&message, &self.signature);
        good.then_some(()).ok_or(Forgery::Signature)
    }

    /// The chain of keys it came with, as it encodes.
    pub(crate) fn chain(&self) -> Vec<u8> {
        encoded(&self.chain)
    }

    /// When it expires.
    const fn expiry(&self) -> Time {
        self.ingress.expiry()
    }

    /// The ingress, whether or not it is signed.
    #[must_use]
    pub const fn ingress(&self) -> &Ingress {
        &self.ingress
    }

    /// The ingress, as [`SignedBatch::each`] gives several.
    fn each(&self) -> slice::Iter<'_, Ingress> {
        slice::from_ref(&self.ingress).iter()
    }

    /// The ingress, taken out.
    #[must_use]
    pub fn into_ingress(self) -> Ingress {
        self.ingress
    }

    pub(crate) fn encode(&self, out: &mut Vec<u8>) {
        // Writing to a vector does not fail, keys and signatures are
        // shorter than a `u32` counts, and a decoded chain's root is of a
        // kind this build encodes.
        let _chain = self.chain.encode(out);
        let _signature = put_signature(out, &self.signature);
        self.ingress.encode(out);
    }

    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let chain = Chain::decode(reader)?;
        let signature = read_signature(reader)?;
        let ingress = Ingress::decode(reader)?;
        Ok(Self {
            chain,
            signature,
            ingress,
        })
    }
}

/// Checks that `chain` lets its last key speak in a block made at `time`, as
/// `trust` checks.
fn stands(chain: &Chain, time: Time, trust: &Trust) -> Result<(), Forgery> {
    let session = chain.session(time.get(), trust);
    session.map(|_| ()).map_err(Forgery::Delegation)
}

/// `chain` as it encodes.
fn encoded(chain: &Chain) -> Vec<u8> {
    let mut out = Vec::new();
    // As in [`SignedIngress::encode`].
    let _chain = chain.encode(&mut out);
    out
}

/// What the signature of `ingress` for `whom` is over.
fn signed(whom: &Addressee, ingress: &Ingress) -> Vec<u8> {
    let mut message = whom.heads(INGRESS_SIGNATURE);
    message.extend_from_slice(ingress.id().as_bytes());
    message
}

/// What a batch signature is over, before whom it is for and the ids.
const BATCH_SIGNATURE: &[u8] = b"oleaph-bft ingress batch";

/// [`Ingress`]es from one sender for one shard, signed together by a key
/// that speaks for the sender, as a [`SignedIngress`]
/// is signed alone.
///
/// The signature is over its [`Addressee`], the count of the ingresses and
/// each one's id, in order: it counts in no other shard of any cluster, and
/// for no other set of ingresses. Each ingress is its own, with its
/// own expiry and nonce: the [`Ledger`](crate::Ledger) applies each once,
/// keeps a receipt for each, and refuses one that expired or applied
/// before without refusing the rest.
///
/// It encodes as the chain, the signature, the count of the ingresses,
/// and each one with its length, without its sender: the chain's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedBatch {
    chain: Chain,
    signature: Signature,
    ingresses: Vec<Ingress>,
}

impl SignedBatch {
    /// The most ingresses a batch holds.
    pub const MAX: usize = 256;

    /// The most bytes that go together in a batch, of commands and what
    /// comes with each: 122 KiB, for a block to have room for two, each with
    /// its signature and the key of its sender. A longer command goes alone.
    pub const ROOM: usize = 122 * 1024;

    /// How many bytes come with each command: its length, its expiry and its
    /// nonce.
    const FRAME: usize = 28;

    /// How many of the first of the commands that take `lengths` as they
    /// travel go in one batch: as many as fit, and the first however long.
    #[must_use]
    pub fn share(lengths: impl IntoIterator<Item = usize>) -> usize {
        let within = lengths.into_iter().scan(0_usize, |taken, length| {
            *taken = taken.saturating_add(length).saturating_add(Self::FRAME);
            Some(*taken)
        });
        within
            .take(Self::MAX)
            .enumerate()
            .take_while(|&(before, taken)| before == 0 || taken <= Self::ROOM)
            .count()
    }

    /// `ingresses`, for `whom`, signed by `key`, whose principal must be
    /// each one's sender. `None` as of [`SignedBatch::delegated`].
    #[must_use]
    pub fn sign(key: &SigningKey, whom: &Addressee, ingresses: Vec<Ingress>) -> Option<Self> {
        Self::delegated(Chain::direct(key.verifying_key()), key, whom, ingresses)
    }

    /// `ingresses`, for `whom`, signed by `session`, the key the last of
    /// `chain`'s delegations lets speak for its root, whose principal must
    /// be each one's sender. `None` when there are none, more than
    /// [`SignedBatch::MAX`], or one of another sender.
    #[must_use]
    pub fn delegated(
        chain: Chain,
        session: &SigningKey,
        whom: &Addressee,
        ingresses: Vec<Ingress>,
    ) -> Option<Self> {
        if ingresses.is_empty() || ingresses.len() > Self::MAX {
            return None;
        }
        let sender = chain.sender();
        if ingresses.iter().any(|ingress| ingress.sender() != sender) {
            return None;
        }
        let signature = session.sign(&batch_signed(whom, &ingresses));
        Some(Self {
            chain,
            signature,
            ingresses,
        })
    }

    /// The ingresses, once they show they speak for their sender to
    /// `whom`, in a block made at `time`, with `trust` to check a chain
    /// from a canister.
    ///
    /// # Errors
    ///
    /// The [`Forgery`] it is: one ingress changed forges them all, as the
    /// signature covers them all.
    pub fn verified(
        self,
        whom: &Addressee,
        time: Time,
        trust: &Trust,
    ) -> Result<Vec<Ingress>, Forgery> {
        self.verify(whom, time, trust)?;
        Ok(self.ingresses)
    }

    /// Checks that the ingresses speak for their sender, as
    /// [`SignedBatch::verified`] does.
    pub(crate) fn verify(
        &self,
        whom: &Addressee,
        time: Time,
        trust: &Trust,
    ) -> Result<(), Forgery> {
        self.stands(time, trust)?;
        self.is_signed(whom)
    }

    /// The ingresses, in order.
    fn each(&self) -> slice::Iter<'_, Ingress> {
        self.ingresses.iter()
    }

    /// Checks that its chain lets its last key speak in a block made at
    /// `time`, as `trust` checks.
    fn stands(&self, time: Time, trust: &Trust) -> Result<(), Forgery> {
        stands(&self.chain, time, trust)
    }

    /// Checks that the last key of its chain signed the ingresses for
    /// `whom`.
    fn is_signed(&self, whom: &Addressee) -> Result<(), Forgery> {
        // Every ingress is the chain's sender's: the batch was made so,
        // or read so.
        let message = batch_signed(whom, &self.ingresses);
        let good = self.chain.last().verify(&message, &self.signature);
        good.then_some(()).ok_or(Forgery::Signature)
    }

    /// The chain of keys it came with, as it encodes.
    pub(crate) fn chain(&self) -> Vec<u8> {
        encoded(&self.chain)
    }

    /// When the last of its ingresses expires.
    fn expiry(&self) -> Option<Time> {
        self.ingresses.iter().map(Ingress::expiry).max()
    }

    /// The ingresses, whether or not they are signed.
    #[must_use]
    pub fn ingresses(&self) -> &[Ingress] {
        &self.ingresses
    }

    fn encode(&self, out: &mut Vec<u8>) {
        // Writing to a vector does not fail, keys and signatures are
        // shorter than a `u32` counts, a decoded chain's root is of a kind
        // this build encodes, and a batch holds at most `MAX` ingresses.
        let _chain = self.chain.encode(out);
        let _signature = put_signature(out, &self.signature);
        let _count = put_count(out, self.ingresses.len());
        for ingress in &self.ingresses {
            let mut encoded = Vec::new();
            ingress.encode_unsent(&mut encoded);
            let _ingress = put_bytes(out, &encoded);
        }
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let chain = Chain::decode(reader)?;
        let signature = read_signature(reader)?;
        let count = usize::try_from(read_count(reader)?).map_err(|_| DecodeError::Invalid)?;
        if count == 0 || count > Self::MAX {
            return Err(DecodeError::Invalid);
        }
        let sender = chain.sender();
        let ingresses = (0..count)
            .map(|_| Ingress::decode_unsent(&mut Reader::new(reader.bytes()?), sender))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            chain,
            signature,
            ingresses,
        })
    }
}

/// What the signature of `ingresses` for `whom` is over.
fn batch_signed(whom: &Addressee, ingresses: &[Ingress]) -> Vec<u8> {
    let count = u32::try_from(ingresses.len()).unwrap_or(u32::MAX);
    let mut message = whom.heads(BATCH_SIGNATURE);
    message.extend_from_slice(&count.to_le_bytes());
    for ingress in ingresses {
        message.extend_from_slice(ingress.id().as_bytes());
    }
    message
}

#[cfg(test)]
mod orders {
    use oleaph_codec::DecodeError;
    use proptest::prelude::*;

    use std::collections::BTreeSet;

    use oleaph_codec::Reader;

    use oleaph_crypto::ic::{CanisterKey, Rejection, RootKey};
    use oleaph_crypto::{
        Algorithm, Broken, CanisterRoot, Chain, Delegation, Principal, SignedDelegation,
        SigningKey, Trust,
    };
    use oleaph_shard::{Shard, ShardId, SpaceId};

    use super::{Forgery, Ingress, Nonce, Order, SignedIngress};
    use crate::committee::{Endorsement, NextKey, Tenure};
    use crate::fixture::{self, DOMAIN, change_to, key};
    use crate::view::Time;

    use oleaph_consensus::NodeId;

    /// When the tests' blocks are made: before every delegation ends.
    const NOW: Time = Time::ZERO;

    /// Trust in keys alone.
    const KEYS: Trust = Trust::keys_only();

    #[test]
    fn fresh_nonces_differ() {
        let nonces: BTreeSet<Nonce> = (0..100).map(|_| Nonce::fresh()).collect();
        assert_eq!(nonces.len(), 100, "all different");
    }

    #[test]
    fn every_field_counts_in_the_id() {
        let one = Principal::from_bytes(&[4]).unwrap();
        let two = Principal::from_bytes(&[5]).unwrap();
        let ingress = Ingress::new(Time::new(5), Nonce::new([1; 16]), one, b"put".to_vec());
        let others = [
            Ingress::new(Time::new(6), Nonce::new([1; 16]), one, b"put".to_vec()),
            Ingress::new(Time::new(5), Nonce::new([2; 16]), one, b"put".to_vec()),
            Ingress::new(Time::new(5), Nonce::new([1; 16]), two, b"put".to_vec()),
            Ingress::new(Time::new(5), Nonce::new([1; 16]), one, b"pot".to_vec()),
        ];
        for other in others {
            assert_ne!(ingress.id(), other.id(), "{other:?}");
        }
        let again = Ingress::new(Time::new(5), Nonce::new([1; 16]), one, b"put".to_vec());
        assert_eq!(ingress.id(), again.id(), "the same");
        let mut encoded = Vec::new();
        ingress.encode(&mut encoded);
        assert_eq!(
            ingress.id().as_bytes(),
            &blake3::derive_key(super::INGRESS_CONTEXT, &encoded),
            "the ingress as it encodes, hashed in the id's context"
        );
        assert_eq!(ingress.expiry(), Time::new(5), "expiry");
        assert_eq!(ingress.sender(), one, "sender");
        assert_eq!(ingress.command(), b"put", "command");
    }

    proptest! {
        #[test]
        fn ingress_round_trips(
            expiry in any::<u64>(),
            nonce in any::<[u8; 16]>(),
            sender in proptest::collection::vec(any::<u8>(), 0..=29),
            command in proptest::collection::vec(any::<u8>(), 0..32),
        ) {
            let sender = Principal::from_bytes(&sender).unwrap();
            let ingress = Ingress::new(Time::new(expiry), Nonce::new(nonce), sender, command);
            let mut out = Vec::new();
            ingress.encode(&mut out);
            let mut reader = Reader::new(&out);
            prop_assert_eq!(Ingress::decode(&mut reader), Ok(ingress));
            prop_assert!(reader.finish().is_ok(), "all of it");
        }
    }

    #[test]
    fn an_ingress_speaks_for_its_sender_in_its_shard_alone() {
        let whom = fixture::whom();
        let ingress = fixture::ingress(5, 1, b"put".to_vec());
        let signed = SignedIngress::sign(&fixture::caller(), &whom, ingress.clone());
        assert_eq!(signed.verify(&whom, NOW, &KEYS), Ok(&ingress), "signed");
        assert_eq!(signed.ingress(), &ingress, "its ingress");
        let elsewhere = fixture::kept(&Shard::whole(SpaceId::new(1), whom.shard()));
        assert_eq!(
            signed.verify(&elsewhere, NOW, &KEYS),
            Err(Forgery::Signature),
            "another space"
        );
        let other = fixture::kept(&Shard::whole(fixture::shard().space(), ShardId::new(7)));
        assert_eq!(
            signed.verify(&other, NOW, &KEYS),
            Err(Forgery::Signature),
            "another shard"
        );
        let impostor = SignedIngress::sign(&key(1), &whom, ingress);
        assert_eq!(
            impostor.verify(&whom, NOW, &KEYS),
            Err(Forgery::Sender),
            "another's key"
        );
        let mut bytes = Order::Command(signed).encode();
        if let Some(last) = bytes.last_mut() {
            *last ^= 1;
        }
        let Ok(Order::Command(tampered)) = Order::decode(&bytes) else {
            panic!("still an order");
        };
        assert_eq!(
            tampered.verify(&whom, NOW, &KEYS),
            Err(Forgery::Signature),
            "tampered"
        );
        assert_eq!(tampered.into_ingress().command(), b"puu", "its command");
    }

    #[test]
    fn a_session_key_speaks_for_its_sender_while_its_delegation_lasts() {
        let whom = fixture::whom();
        let ingress = fixture::ingress(5, 1, b"put".to_vec());
        let session = SigningKey::from_seed(Algorithm::MlDsa65, [3; 32]);
        let delegation = Delegation::new(session.verifying_key(), 10);
        let chain = Chain::new(
            fixture::caller().verifying_key(),
            vec![SignedDelegation::sign(&fixture::caller(), delegation)],
        );
        let signed = SignedIngress::delegated(chain.clone(), &session, &whom, ingress.clone());
        assert_eq!(
            signed.verify(&whom, Time::new(10), &KEYS),
            Ok(&ingress),
            "until it ends"
        );
        assert_eq!(
            signed.verify(&whom, Time::new(11), &KEYS),
            Err(Forgery::Delegation(Broken::Expired(0))),
            "after"
        );
        let order = Order::Command(signed);
        assert_eq!(Order::decode(&order.encode()), Ok(order), "round trip");
        let by_root = SignedIngress::delegated(chain, &fixture::caller(), &whom, ingress.clone());
        assert_eq!(
            by_root.verify(&whom, Time::new(10), &KEYS),
            Err(Forgery::Signature),
            "the root's own signature, past its delegation"
        );
        let unchained = Chain::new(
            fixture::caller().verifying_key(),
            vec![SignedDelegation::sign(
                &key(1),
                Delegation::new(session.verifying_key(), 10),
            )],
        );
        let stolen = SignedIngress::delegated(unchained, &session, &whom, ingress);
        assert_eq!(
            stolen.verify(&whom, Time::new(10), &KEYS),
            Err(Forgery::Delegation(Broken::Signature(0))),
            "a delegation from another key"
        );
    }

    #[test]
    fn a_chain_from_a_canister_round_trips_and_needs_the_internet_computer() {
        let whom = fixture::whom();
        let session = SigningKey::from_seed(Algorithm::EcdsaP256, [3; 32]);
        let canister = "rdmx6-jaaaa-aaaaa-aaadq-cai".parse().unwrap();
        let key = CanisterKey::new(canister, vec![9; 32]).unwrap();
        let sender = Principal::self_authenticating(&key.to_der());
        let ingress = Ingress::new(Time::new(5), Nonce::new([1; 16]), sender, b"put".to_vec());
        // Not a canister signature: the crypto crate's tests check real
        // ones; this one checks that the shard asks for one.
        let root = CanisterRoot::new(
            key,
            Delegation::new(session.verifying_key(), 10),
            b"not a signature".to_vec(),
        );
        let onward = SignedDelegation::sign(&session, Delegation::new(session.verifying_key(), 10));
        let chain = Chain::from_canister(root, vec![onward]);
        let signed = SignedIngress::delegated(chain, &session, &whom, ingress);
        let order = Order::Command(signed.clone());
        assert_eq!(Order::decode(&order.encode()), Ok(order), "round trip");
        assert_eq!(
            signed.verify(&whom, NOW, &KEYS),
            Err(Forgery::Delegation(Broken::Untrusted)),
            "no Internet Computer trusted"
        );
        assert_eq!(
            signed.verify(&whom, NOW, &Trust::internet_computer(RootKey::mainnet())),
            Err(Forgery::Delegation(Broken::Canister(Rejection::Malformed))),
            "checked against it"
        );
        let mut garbled = Order::Command(signed).encode();
        // The chain's tag follows the order's.
        assert_eq!(garbled[1], 1, "a canister's root");
        garbled[1] = 4;
        assert_eq!(
            Order::decode(&garbled),
            Err(DecodeError::Tag(4)),
            "no root has the tag 4"
        );
    }

    #[test]
    fn a_chain_of_more_than_twenty_does_not_decode() {
        let whom = fixture::whom();
        let ingress = fixture::ingress(5, 1, b"put".to_vec());
        let caller = fixture::caller();
        let link = SignedDelegation::sign(&caller, Delegation::new(caller.verifying_key(), 10));
        let chained = |count: usize| {
            let chain = Chain::new(caller.verifying_key(), vec![link.clone(); count]);
            Order::Command(SignedIngress::delegated(
                chain,
                &caller,
                &whom,
                ingress.clone(),
            ))
        };
        let longest = chained(Chain::MAX_DELEGATIONS);
        assert_eq!(Order::decode(&longest.encode()), Ok(longest), "twenty");
        let longer = chained(Chain::MAX_DELEGATIONS.checked_add(1).unwrap());
        assert_eq!(
            Order::decode(&longer.encode()),
            Err(DecodeError::Invalid),
            "twenty-one"
        );
    }

    #[test]
    fn an_ingress_gives_up_the_command_it_was_made_of() {
        let ingress = fixture::ingress(5, 1, b"put".to_vec());
        assert_eq!(ingress.command(), b"put");
        assert_eq!(ingress.into_command(), b"put");
    }

    #[test]
    fn an_order_is_a_command_or_a_change() {
        let change = Order::Change(change_to(1, &[1, 2, 3]));
        assert_eq!(
            Order::decode(&change.encode()),
            Ok(change.clone()),
            "change"
        );
        assert!(Order::names_change(&change.encode()));
        assert!(!Order::names_change(&Order::Tick.encode()));
        assert!(!Order::names_change(&[]));
        let next = NextKey::sign(
            &key(1),
            DOMAIN,
            (NodeId::new(1), oleaph_levels::Release::OURS),
            (Tenure::Next, &key(5)),
        );
        let next = Order::Next(next);
        assert_eq!(Order::decode(&next.encode()), Ok(next.clone()), "next key");
        for order in [change, next] {
            let mut longer = order.encode();
            longer.push(0);
            assert_eq!(
                Order::decode(&longer),
                Err(DecodeError::Trailing),
                "trailing"
            );
        }
        assert_eq!(
            Order::decode(&[21, 1]),
            Err(DecodeError::Tag(21)),
            "unknown"
        );
        assert_eq!(
            Order::decode(&Order::Tick.encode()),
            Ok(Order::Tick),
            "tick"
        );
        assert!(Order::decode(&[13, 0]).is_err(), "a tick is no longer");
        let carry = Order::Carry(b"proof".to_vec());
        assert_eq!(Order::decode(&carry.encode()), Ok(carry), "carry");
        let deliver = Order::Deliver(b"token".to_vec());
        assert_eq!(Order::decode(&deliver.encode()), Ok(deliver), "deliver");
        let succeed = Order::Succeed(b"succession".to_vec());
        assert_eq!(Order::decode(&succeed.encode()), Ok(succeed), "succeed");
        assert!(Order::decode(&[]).is_err(), "empty");
        let certificate = change_to(1, &[1, 2, 3]);
        let endorsement = Endorsement::sign(&key(2), DOMAIN, NodeId::new(2), certificate.change());
        let endorse = Order::Endorse(certificate.change().clone(), endorsement);
        assert_eq!(
            Order::decode(&endorse.encode()),
            Ok(endorse.clone()),
            "endorsement"
        );
        let mut trailing = endorse.encode();
        trailing.push(0);
        assert_eq!(
            Order::decode(&trailing),
            Err(DecodeError::Trailing),
            "a trailing endorsement"
        );
    }

    proptest! {
        #[test]
        fn commands_round_trip(
            expiry in any::<u64>(),
            nonce in any::<u8>(),
            bytes in proptest::collection::vec(any::<u8>(), 0..64),
        ) {
            let ingress = fixture::ingress(expiry, nonce, bytes.clone());
            let signed = SignedIngress::sign(&fixture::caller(), &fixture::whom(), ingress);
            let import = Order::Import(signed.clone(), bytes);
            prop_assert_eq!(Order::decode(&import.encode()), Ok(import));
            let order = Order::Command(signed);
            prop_assert_eq!(Order::decode(&order.encode()), Ok(order));
        }

        #[test]
        fn grounded_commands_round_trip(
            nonce in any::<u8>(),
            bytes in proptest::collection::vec(any::<u8>(), 0..64),
            grounds in proptest::collection::vec(any::<u8>(), 0..64),
        ) {
            let ingress = fixture::ingress(1, nonce, bytes);
            let signed = SignedIngress::sign(&fixture::caller(), &fixture::whom(), ingress);
            let order = Order::Grounded(signed, grounds);
            prop_assert_eq!(Order::decode(&order.encode()), Ok(order));
        }

        #[test]
        fn answers_and_reports_round_trip(bytes in proptest::collection::vec(any::<u8>(), 0..64)) {
            let certificate = change_to(1, &[1, 2, 3]);
            let by = Endorsement::sign(&key(2), DOMAIN, NodeId::new(2), certificate.change());
            for order in [
                Order::Seen(bytes.clone(), by.clone()),
                Order::Answer(bytes.clone(), by.clone()),
                Order::Report(bytes.clone(), by.clone()),
                Order::Deal(bytes, by),
                Order::Ask,
            ] {
                prop_assert_eq!(Order::decode(&order.encode()), Ok(order));
            }
        }

        #[test]
        fn amendments_round_trip(bytes in proptest::collection::vec(any::<u8>(), 0..64)) {
            let order = Order::Amend(bytes);
            prop_assert_eq!(Order::decode(&order.encode()), Ok(order));
        }

        #[test]
        fn decoding_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..256)) {
            let _decoded = Order::decode(&bytes);
        }
    }
}

#[cfg(test)]
mod batches {
    use std::collections::VecDeque;

    use oleaph_codec::DecodeError;
    use oleaph_crypto::{Chain, Principal, Trust};
    use oleaph_shard::{Shard, ShardId};

    use super::{Addressee, SignedBatch};
    use crate::fixture::{self, key};
    use crate::order::{Forgery, Ingress, Nonce, Order};
    use crate::vertex::{Batch, Command};
    use crate::view::Time;

    const KEYS: Trust = Trust::keys_only();

    /// A batch of `ingresses` the tests' client signs for `whom`.
    fn batch(whom: &Addressee, ingresses: Vec<Ingress>) -> Option<SignedBatch> {
        let caller = fixture::caller();
        SignedBatch::delegated(
            Chain::new(caller.verifying_key(), Vec::new()),
            &caller,
            whom,
            ingresses,
        )
    }

    fn ingresses(count: usize) -> Vec<Ingress> {
        (0..=u8::MAX)
            .cycle()
            .take(count)
            .map(|nonce| fixture::ingress(5, nonce, vec![nonce]))
            .collect()
    }

    #[test]
    fn a_batch_speaks_for_its_sender_in_its_shard_alone() {
        let whom = fixture::whom();
        let signed = batch(&whom, ingresses(3)).unwrap();
        assert_eq!(signed.ingresses(), ingresses(3), "its ingresses");
        assert_eq!(
            signed.clone().verified(&whom, Time::ZERO, &KEYS),
            Ok(ingresses(3)),
            "signed"
        );
        let other = fixture::kept(&Shard::whole(fixture::shard().space(), ShardId::new(7)));
        assert_eq!(
            signed.clone().verified(&other, Time::ZERO, &KEYS),
            Err(Forgery::Signature),
            "another shard"
        );
        // One ingress of another sender forges them all.
        let mut mixed = ingresses(2);
        mixed.push(Ingress::new(
            Time::new(5),
            Nonce::new([9; 16]),
            Principal::of(&key(1).verifying_key()),
            b"x".to_vec(),
        ));
        assert_eq!(batch(&whom, mixed), None, "another sender's");
        // The signature covers which ingresses, in which order.
        let mut swapped = ingresses(3);
        swapped.swap(0, 1);
        let forged = SignedBatch {
            ingresses: swapped,
            ..signed.clone()
        };
        assert_eq!(
            forged.verified(&whom, Time::ZERO, &KEYS),
            Err(Forgery::Signature),
            "reordered"
        );
        let fewer = SignedBatch {
            ingresses: ingresses(2),
            ..signed
        };
        assert_eq!(
            fewer.verified(&whom, Time::ZERO, &KEYS),
            Err(Forgery::Signature),
            "one dropped"
        );
    }

    #[test]
    fn a_batch_holds_one_to_its_most() {
        let whom = fixture::whom();
        assert_eq!(batch(&whom, Vec::new()), None, "none");
        let most = SignedBatch::MAX;
        assert!(batch(&whom, ingresses(most)).is_some(), "the most");
        assert_eq!(
            batch(&whom, ingresses(most + 1)),
            None,
            "more than the most"
        );
    }

    #[test]
    fn a_batch_takes_the_first_commands_that_fit() {
        const ROOM: usize = SignedBatch::ROOM;
        let share = |lengths: &[usize]| SignedBatch::share(lengths.iter().copied());
        assert_eq!(share(&[]), 0, "none");
        assert_eq!(share(&[1; 300]), SignedBatch::MAX, "the most");
        assert_eq!(share(&[460; 300]), SignedBatch::MAX, "a full batch");
        let frame = SignedBatch::FRAME;
        assert_eq!(share(&[ROOM - 1 - 2 * frame, 1, 0]), 2, "the room, full");
        assert_eq!(share(&[ROOM - 2 * frame, 1]), 1, "no room for the next");
        assert_eq!(share(&[ROOM + 1, 0]), 1, "the first, however long");
    }

    #[test]
    fn a_block_has_room_for_two_full_batches() {
        let whom = fixture::whom();
        // Of commands of any length, as many as go together.
        for length in [0, 460, 4_400, SignedBatch::ROOM - SignedBatch::FRAME] {
            let count = SignedBatch::share([length; SignedBatch::MAX]);
            let sender = Principal::of(&key(1).verifying_key());
            let ingress = |_| Ingress::new(Time::new(9), Nonce::fresh(), sender, vec![7; length]);
            let ingresses: Vec<_> = (0..count).map(ingress).collect();
            let full = SignedBatch::sign(&key(1), &whom, ingresses).unwrap();
            let command = Command::new(Order::Batch(full).encode()).unwrap();
            let mut waiting = VecDeque::from([command.clone(), command]);
            assert_eq!(Batch::fill(&mut waiting).commands().count(), 2, "{length}");
        }
    }

    #[test]
    fn a_batch_round_trips_as_an_order() {
        let whom = fixture::whom();
        let most = SignedBatch::MAX;
        for count in [1, 2, most] {
            let order = Order::Batch(batch(&whom, ingresses(count)).unwrap());
            assert_eq!(Order::decode(&order.encode()), Ok(order.clone()), "{count}");
            let mut longer = order.encode();
            longer.push(0);
            assert_eq!(
                Order::decode(&longer),
                Err(DecodeError::Trailing),
                "trailing"
            );
        }
        // An ingress takes its length, expiry, nonce and command: its
        // sender is the chain's.
        let one = Order::Batch(batch(&whom, ingresses(1)).unwrap()).encode();
        let two = Order::Batch(batch(&whom, ingresses(2)).unwrap()).encode();
        assert_eq!(two.len() - one.len(), 4 + 8 + 16 + 1, "no sender");
        // A count of none, or past the most, does not decode.
        let signed = batch(&whom, ingresses(1)).unwrap();
        let mut head = vec![one[0]];
        signed.chain.encode(&mut head).unwrap();
        crate::wire::put_signature(&mut head, &signed.signature).unwrap();
        for count in [0, u32::try_from(SignedBatch::MAX).unwrap() + 1] {
            let mut bytes = head.clone();
            bytes.extend_from_slice(&count.to_le_bytes());
            assert_eq!(Order::decode(&bytes), Err(DecodeError::Invalid), "{count}");
        }
    }
}
