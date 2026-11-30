//! The terms a shard decides its parts of transactions across shards on,
//! which its committee amends.
//!
//! A shard's [`Terms`] say whether it decides a part it holds prepared
//! only on proven grounds or on the coordinator's word, whose proofs it
//! believes as grounds ([`Peers`]: the committees of other shards), and
//! which namespaces it takes the coordinator's word for even so: those a
//! transaction mixes it with, whose shards prove nothing, so that a
//! transaction decided there is taken on word, as its operators agreed
//! to when they let the namespaces mix.
//!
//! Terms change while the shard runs, as other shards are chartered and
//! namespaces are let mix, and every replica must decide alike, so they
//! are part of the shard's state, changed only by an [`Amendment`] that a
//! quorum of the committee signs ([`AmendmentCertificate`]), in the log.
//! Each amendment names the serial of the terms it amends, so none
//! applies twice or out of turn.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::NodeId;
use oleaph_crypto::Signature;
#[cfg(test)]
use oleaph_crypto::SigningKey;
use oleaph_crypto::merkle::Digest;
use oleaph_shard::ShardId;
use oleaph_storage::NamespaceId;

use crate::block::Order;
use crate::committee::{Domain, Vouchers};
use crate::rejection::Rejection;
use crate::wire::{put_count, put_node, put_signature, read_count, read_node, read_signature};

/// The key derivation context of the digest of terms. Fixed forever.
const TERMS_CONTEXT: &str = "oleaph 2026-11 bft terms";

/// What a signature on an amendment is over, after the domain.
const AMENDMENT: &[u8] = b"oleaph-bft amendment";

const ON_WORD: u8 = 0;
const PROVEN: u8 = 1;

const PROVE: u8 = 1;
const PEER: u8 = 2;
const MIX: u8 = 3;

/// The committees of the other shards whose proofs a shard believes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Peers {
    committees: BTreeMap<ShardId, Vouchers>,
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
    /// `vouchers`, in place of whichever it had.
    #[must_use]
    pub fn with(mut self, shard: ShardId, vouchers: Vouchers) -> Self {
        drop(self.committees.insert(shard, vouchers));
        self
    }

    /// The committee and domain of `shard`, if it is a peer.
    pub(crate) fn of(&self, shard: ShardId) -> Option<&Vouchers> {
        self.committees.get(&shard)
    }

    /// Writes the count of peers, `u32`, then each shard's id, `u64`, and
    /// vouchers, in id order.
    fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        put_count(out, self.committees.len())?;
        self.committees.iter().try_for_each(|(shard, vouchers)| {
            out.write_all(&shard.get().to_le_bytes())?;
            vouchers.encode(out)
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
            drop(committees.insert(shard, Vouchers::decode(reader)?));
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
    /// On grounds alone, but for the namespaces it mixes with.
    Proven,
}

/// What a shard decides its parts of transactions across shards on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Terms {
    /// How many amendments made them.
    serial: u64,
    proving: Proving,
    peers: Peers,
    mixed: BTreeSet<NamespaceId>,
}

/// How a shard takes a decision on a transaction decided in a namespace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Taking<'terms> {
    /// On the coordinator's word.
    OnWord,
    /// On proofs that these peers certified.
    Proven(&'terms Peers),
}

impl Terms {
    /// The terms a shard starts with: on word, with no peers, mixed with
    /// no namespace.
    #[must_use]
    pub const fn first() -> Self {
        Self {
            serial: 0,
            proving: Proving::OnWord,
            peers: Peers::none(),
            mixed: BTreeSet::new(),
        }
    }

    /// How many amendments made them: the serial the next one names.
    #[must_use]
    pub const fn serial(&self) -> u64 {
        self.serial
    }

    /// How it takes a decision on a transaction decided in `namespace`.
    pub(crate) fn taking(&self, namespace: NamespaceId) -> Taking<'_> {
        match self.proving {
            Proving::Proven if !self.mixed.contains(&namespace) => Taking::Proven(&self.peers),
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
            Setting::Peer(shard, vouchers) => {
                drop(self.peers.committees.insert(shard, vouchers));
            }
            Setting::Mix(namespace) => {
                let _new = self.mixed.insert(namespace);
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

    /// Writes `serial u64 | proving u8 | peers | mixed u32 | namespace
    /// u32*`: proving 0 on word, 1 proven; peers as [`Peers`] encodes
    /// them; the namespaces in order.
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
            .try_for_each(|namespace| out.write_all(&namespace.get().to_le_bytes()))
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
            let namespace = NamespaceId::new(reader.read()?);
            if mixed.last().is_some_and(|last| *last >= namespace) {
                return Err(DecodeError::Invalid);
            }
            let _new = mixed.insert(namespace);
        }
        Ok(Self {
            serial,
            proving,
            peers,
            mixed,
        })
    }
}

/// Shows the serial, how the shard decides, and whom it believes and takes
/// the word of: `2: proven, peer s41, mix ns0`.
impl fmt::Display for Terms {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let proving = match self.proving {
            Proving::OnWord => "on word",
            Proving::Proven => "proven",
        };
        write!(f, "{}: {proving}", self.serial)?;
        self.peers
            .committees
            .keys()
            .try_for_each(|shard| write!(f, ", peer {shard}"))?;
        self.mixed
            .iter()
            .try_for_each(|namespace| write!(f, ", mix {namespace}"))
    }
}

/// One change to a shard's terms.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Setting {
    /// Decide on proven grounds from now on.
    Prove,
    /// Believe the proofs of this shard, whose committee and domain these
    /// are, in place of any it believed of it.
    Peer(ShardId, Vouchers),
    /// Take the coordinator's word for transactions decided in this
    /// namespace, which the shard's namespace is let mix with.
    Mix(NamespaceId),
}

impl Setting {
    /// Writes a tag, then what it sets: 1 prove; 2 peer, the shard's id
    /// `u64` and its vouchers; 3 mix, the namespace `u32`.
    fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        match self {
            Self::Prove => out.write_all(&[PROVE]),
            Self::Peer(shard, vouchers) => {
                out.write_all(&[PEER])?;
                out.write_all(&shard.get().to_le_bytes())?;
                vouchers.encode(out)
            }
            Self::Mix(namespace) => {
                out.write_all(&[MIX])?;
                out.write_all(&namespace.get().to_le_bytes())
            }
        }
    }

    /// Reads what [`Setting::encode`] wrote.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            PROVE => Ok(Self::Prove),
            PEER => {
                let shard = ShardId::new(reader.read()?);
                Ok(Self::Peer(shard, Vouchers::decode(reader)?))
            }
            MIX => Ok(Self::Mix(NamespaceId::new(reader.read()?))),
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
    signatures: BTreeMap<NodeId, Signature>,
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
            signatures: signatures.into_iter().collect(),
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
        let committee = vouchers.committee();
        let need = committee.quorum();
        let have = self.signatures.len();
        if have < need {
            return Err(Rejection::Short { have, need });
        }
        let signed = self.amendment.statement(vouchers.domain());
        self.signatures
            .iter()
            .try_for_each(|(signer, signature)| committee.check(*signer, &signed, signature))?;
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
        put_count(out, self.signatures.len())?;
        self.signatures.iter().try_for_each(|(signer, signature)| {
            put_node(out, *signer)?;
            put_signature(out, signature)
        })
    }

    /// Reads what [`AmendmentCertificate::encode`] wrote.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let amendment = Amendment::decode(reader)?;
        let mut signatures = BTreeMap::new();
        for _ in 0..read_count(reader)? {
            let signer = read_node(reader)?;
            if signatures
                .last_key_value()
                .is_some_and(|(last, _): (&NodeId, _)| *last >= signer)
            {
                return Err(DecodeError::Invalid);
            }
            drop(signatures.insert(signer, read_signature(reader)?));
        }
        Ok(Self {
            amendment,
            signatures,
        })
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader};
    use oleaph_consensus::NodeId;
    use oleaph_shard::ShardId;
    use oleaph_storage::NamespaceId;
    use proptest::prelude::*;

    use super::{Amendment, AmendmentCertificate, Peers, Proving, Setting, Taking, Terms};
    use crate::committee::{Domain, Vouchers};
    use crate::fixture::{DOMAIN, committee, key, vouchers};
    use crate::rejection::Rejection;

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

    fn peer(shard: u64) -> Setting {
        Setting::Peer(
            ShardId::new(shard),
            Vouchers::new(committee(), Domain::new([2; 32])),
        )
    }

    #[test]
    fn terms_show_how_the_shard_decides_and_on_whose_word() {
        assert_eq!(Terms::first().to_string(), "0: on word", "first");
        let mut terms = Terms::first()
            .with(Setting::Prove)
            .with(Setting::Peer(ShardId::new(41), vouchers()))
            .with(Setting::Mix(NamespaceId::DEFAULT));
        terms.serial = 3;
        assert_eq!(terms.to_string(), "3: proven, peer s41, mix ns0", "amended");
    }

    #[test]
    fn a_shard_proves_only_once_its_terms_say_so_and_not_for_mixed_namespaces() {
        let mixed = NamespaceId::new(3);
        let on_word = Terms::first().with(Setting::Mix(mixed)).with(peer(2));
        assert_eq!(
            on_word.taking(NamespaceId::DEFAULT),
            Taking::OnWord,
            "first"
        );
        let proving = on_word.with(Setting::Prove);
        let Taking::Proven(peers) = proving.taking(NamespaceId::DEFAULT) else {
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
            Vouchers::new(committee(), Domain::new([4; 32])),
        ));
        assert_eq!(
            replaced.peers.of(ShardId::new(2)).map(Vouchers::domain),
            Some(Domain::new([4; 32])),
            "the newer"
        );
        assert_eq!(
            replaced.peers,
            Peers::none().with(
                ShardId::new(2),
                Vouchers::new(committee(), Domain::new([4; 32]))
            )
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
            .with(Setting::Mix(NamespaceId::new(1)))
            .with(Setting::Mix(NamespaceId::new(2)))
            .with(peer(1))
            .with(peer(2));
        let bytes = encoded(&terms);
        assert_eq!(decoded(&bytes), Ok(terms), "round trip");
        let mixed_at = bytes.len().checked_sub(8).unwrap();
        let mut swapped = bytes.clone();
        swapped[mixed_at..].copy_from_slice(&[2, 0, 0, 0, 1, 0, 0, 0]);
        assert_eq!(decoded(&swapped), Err(DecodeError::Invalid), "namespaces");
        let mut twice = bytes;
        twice[mixed_at..].copy_from_slice(&[1, 0, 0, 0, 1, 0, 0, 0]);
        assert_eq!(
            decoded(&twice),
            Err(DecodeError::Invalid),
            "a namespace twice"
        );
        let mut unknown = encoded(&Terms::first());
        unknown[8] = 2;
        assert_eq!(decoded(&unknown), Err(DecodeError::Tag(2)), "proving");
        let mut out_of_order = encoded(&Terms::first().with(peer(1)).with(peer(2)));
        let at = 13;
        out_of_order[at] = 3;
        assert_eq!(decoded(&out_of_order), Err(DecodeError::Invalid), "peers");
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

    proptest! {
        #[test]
        fn terms_round_trip(
            mixed in proptest::collection::btree_set(any::<u32>(), 0..4),
            peers in proptest::collection::btree_set(any::<u64>(), 0..3),
            prove in any::<bool>(),
            serial in any::<u64>(),
        ) {
            let mut terms = mixed
                .into_iter()
                .fold(Terms::first(), |terms, namespace| terms.with(Setting::Mix(NamespaceId::new(namespace))));
            terms = peers.into_iter().fold(terms, |terms, shard| terms.with(peer(shard)));
            if prove {
                terms = terms.with(Setting::Prove);
            }
            terms.serial = serial;
            prop_assert_eq!(decoded(&encoded(&terms)), Ok(terms.clone()));
            let other = terms.clone().with(Setting::Mix(NamespaceId::new(u32::MAX)));
            prop_assert_eq!(terms.digest() == other.digest(), terms == other);
        }

        #[test]
        fn decoding_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..128)) {
            let _terms = decoded(&bytes);
            let _certificate = AmendmentCertificate::decode(&mut Reader::new(&bytes));
        }
    }
}
