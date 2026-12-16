//! Attestations: each member's word for the state the shard's blocks
//! made, and the certificate enough of them make.
//!
//! After the first block it applies in each [`Attesting::WINDOW`] of block
//! time, after any block once its view is idle, and again each time a
//! view stalls, a member signs an
//! [`Attestation`]: at this time by its clock, it had applied the blocks
//! up to this [`Height`], and its state's attested root (see
//! [`Proof`](crate::Proof)) is this. A committee that decides nothing
//! makes no blocks, so the stalls keep the attestations fresh.
//!
//! Signing and checking an attestation costs as much as a write: a
//! committee that decides a block every few milliseconds would spend a
//! good share of its time attesting each. The blocks' times are the
//! committee's, so every member attests the same heights, and `f + 1`
//! still attest each alike.
//!
//! Every honest member that reached a height holds the same state there,
//! so `f + 1` members that attest the same root at the same height are a
//! [`StateCertificate`]: one of them at least is honest, and the shard's
//! state at that height has that root. The certificate is as fresh as the
//! oldest attestation in it, since that one may be the honest one's.
//!
//! `specs/attest/attest.qnt` models this, faulty members included.
//!
//! The members of a DAG sign no attestation apart: the header of each
//! block says which ledger its author has applied, and the headers of
//! more than `f` members that say the same are a [`Certificate`]. A
//! header is as long whatever its block refers to and carries, so a
//! certificate brings neither references nor commands along.

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::time::Duration;

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::NodeId;
use oleaph_crypto::merkle::Digest;
use oleaph_crypto::{Signature, SigningKey};

use crate::chain::vertex::{Applied, Block, BlockHeader};
use crate::checkpoint::Height;
use crate::committee::{Committee, Domain};
use crate::rejection::Rejection;
use crate::view::Time;
use crate::wire::{put_count, put_node, put_signature, read_count, read_node, read_signature};

/// The headers of blocks, one of each author, that say their authors
/// have applied one ledger.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Certificate {
    applied: Applied,
    /// Each author's header and signature.
    vouched: BTreeMap<NodeId, (BlockHeader, Signature)>,
}

impl Certificate {
    /// The certificate of `applied` that `blocks` make: of each author
    /// the first block that says it has applied that ledger.
    /// [`Certificate::verify`] checks that enough members made them.
    #[must_use]
    pub fn of<'a>(applied: Applied, blocks: impl IntoIterator<Item = &'a Block>) -> Self {
        let mut vouched = BTreeMap::new();
        for block in blocks {
            let header = block.header();
            if attests(header, applied) {
                let _first = vouched
                    .entry(header.author())
                    .or_insert_with(|| (*header, block.signature().clone()));
            }
        }
        Self { applied, vouched }
    }

    /// The ledger it certifies: its height, and the root of its state.
    #[must_use]
    pub const fn applied(&self) -> Applied {
        self.applied
    }

    /// How many members' word it holds.
    #[must_use]
    pub fn weight(&self) -> usize {
        self.vouched.len()
    }

    /// How fresh it is: the time of its oldest block.
    #[must_use]
    pub fn time(&self) -> Time {
        self.vouched
            .values()
            .map(|(header, _)| header.proposed_at())
            .min()
            .unwrap_or(Time::ZERO)
    }

    /// Checks that more than `f` members of `committee` signed its
    /// headers in `domain`.
    ///
    /// # Errors
    ///
    /// When it has `f` headers or fewer, or one is not its author's.
    pub fn verify(&self, committee: &Committee, domain: Domain) -> Result<(), Rejection> {
        let need = committee.tolerance().one_honest();
        let have = self.vouched.len();
        if have < need {
            return Err(Rejection::Short { have, need });
        }
        self.vouched
            .values()
            .try_for_each(|(header, signature)| header.check(committee, domain, signature))
    }

    /// Writes the ledger, a height and a root, then the count of the
    /// headers, `u32`, and each header with its signature, in the order
    /// of their authors.
    ///
    /// # Errors
    ///
    /// When `out` fails.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.applied.height().get().to_le_bytes())?;
        out.write_all(self.applied.root().as_bytes())?;
        put_count(out, self.vouched.len())?;
        self.vouched.values().try_for_each(|(header, signature)| {
            out.write_all(&header.encode())?;
            put_signature(out, signature)
        })
    }

    /// Reads a certificate written by [`Certificate::encode`].
    ///
    /// # Errors
    ///
    /// When the bytes end early, a header or a signature is none, a
    /// header does not say its author applied the ledger, or the headers
    /// are not in the order of their authors, each once.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let height = Height::new(reader.read()?);
        let root = Digest::new(reader.read()?);
        let applied = Applied::new(height, root);
        let count = read_count(reader)?;
        let mut vouched = BTreeMap::new();
        let mut last = None;
        for _ in 0..count {
            let header = BlockHeader::decode(reader)?;
            let signature = read_signature(reader)?;
            let author = header.author();
            if !attests(&header, applied) || last.is_some_and(|last| last >= author) {
                return Err(DecodeError::Invalid);
            }
            last = Some(author);
            let _new = vouched.insert(author, (header, signature));
        }
        Ok(Self { applied, vouched })
    }
}

/// Whether the author of `header` says it has applied the ledger
/// `applied`, as its latest or as the one all members say: no header says
/// its author applied none.
fn attests(header: &BlockHeader, applied: Applied) -> bool {
    applied != Applied::NONE
        && [header.latest_applied(), header.pinned_applied()].contains(&applied)
}

/// A committee's word that its shard's state at a height has a root.
///
/// Either consensus gives it its own way: the attestations of more
/// than `f` members, or the headers of blocks of more than `f` members
/// of a DAG that say they applied that ledger.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Warrant {
    /// Attestations.
    Attested(StateCertificate),
    /// The headers of a DAG's blocks.
    Applied(Certificate),
}

/// The byte that says which a warrant is, before it.
mod tag {
    pub(super) const ATTESTED: u8 = 1;
    pub(super) const APPLIED: u8 = 2;
}

impl Warrant {
    /// The attested root of the state it certifies.
    #[must_use]
    pub const fn root(&self) -> Digest {
        match self {
            Self::Attested(certificate) => certificate.root(),
            Self::Applied(certificate) => certificate.applied().root(),
        }
    }

    /// How fresh it is: the time of the oldest word in it.
    #[must_use]
    pub fn time(&self) -> Time {
        match self {
            Self::Attested(certificate) => certificate.time(),
            Self::Applied(certificate) => certificate.time(),
        }
    }

    /// Checks that more than `f` members of `committee` signed it in
    /// `domain`.
    ///
    /// # Errors
    ///
    /// As [`StateCertificate::verify`] or [`Certificate::verify`].
    pub fn verify(&self, committee: &Committee, domain: Domain) -> Result<(), Rejection> {
        match self {
            Self::Attested(certificate) => certificate.verify(committee, domain),
            Self::Applied(certificate) => certificate.verify(committee, domain),
        }
    }

    /// Writes which it is, a byte, then the certificate.
    ///
    /// # Errors
    ///
    /// When `out` fails or the certificate does not encode.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        match self {
            Self::Attested(certificate) => {
                out.write_all(&[tag::ATTESTED])?;
                certificate.encode(out)
            }
            Self::Applied(certificate) => {
                out.write_all(&[tag::APPLIED])?;
                certificate.encode(out)
            }
        }
    }

    /// Reads what [`Warrant::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the byte names neither, or the certificate does not decode.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let [which] = reader.read()?;
        match which {
            tag::ATTESTED => StateCertificate::decode(reader).map(Self::Attested),
            tag::APPLIED => Certificate::decode(reader).map(Self::Applied),
            _ => Err(DecodeError::Invalid),
        }
    }
}

impl From<StateCertificate> for Warrant {
    fn from(certificate: StateCertificate) -> Self {
        Self::Attested(certificate)
    }
}

impl From<Certificate> for Warrant {
    fn from(certificate: Certificate) -> Self {
        Self::Applied(certificate)
    }
}

/// Whether a member attests the state a block made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Attesting {
    /// It does: the first block of its window.
    Now,
    /// It does not: a block before in the same window was attested.
    Later,
}

impl Attesting {
    /// How long a window of block time is: a committee under load attests
    /// once each.
    pub const WINDOW: Duration = Duration::from_millis(50);

    /// Whether a member attests the state a block made at `time`, after
    /// the one before it made at `prior`, zero for none: when the two fall
    /// in different windows, or none came before.
    #[must_use]
    pub fn after(prior: Time, time: Time) -> Self {
        let window = u64::try_from(Self::WINDOW.as_nanos()).unwrap_or(u64::MAX);
        let alike = prior.get().checked_div(window) == time.get().checked_div(window);
        if alike && prior != Time::ZERO {
            Self::Later
        } else {
            Self::Now
        }
    }
}

/// What an attestation's signature is over, after the domain.
const ATTESTATION: &[u8] = b"oleaph-bft attestation";

/// How many heights past its own a replica keeps attestations for: a
/// faulty member cannot fill its memory with attestations of heights the
/// replica will not reach for long, and an honest one is rarely so far
/// ahead.
const AHEAD: u64 = 4;

/// What a member attests: the state at `height` has `root`, as it found
/// at `time`.
fn statement(domain: Domain, height: Height, root: Digest, time: Time) -> Vec<u8> {
    [
        domain.as_bytes().as_slice(),
        ATTESTATION,
        &height.get().to_le_bytes(),
        root.as_bytes(),
        &time.get().to_le_bytes(),
    ]
    .concat()
}

/// One member's word that the shard's state at a height has a root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attestation {
    height: Height,
    root: Digest,
    time: Time,
    signer: NodeId,
    signature: Signature,
}

impl Attestation {
    /// `signer`'s attestation, signed with `key` in `domain`, that at
    /// `time` its state at `height` had `root`.
    #[must_use]
    pub fn sign(
        key: &SigningKey,
        domain: Domain,
        signer: NodeId,
        (height, root): (Height, Digest),
        time: Time,
    ) -> Self {
        Self {
            height,
            root,
            time,
            signer,
            signature: key.sign(&statement(domain, height, root, time)),
        }
    }

    /// The height of the state it attests.
    #[must_use]
    pub const fn height(&self) -> Height {
        self.height
    }

    /// The attested root of that state.
    #[must_use]
    pub const fn root(&self) -> Digest {
        self.root
    }

    /// When its signer attested it, by its own clock.
    #[must_use]
    pub const fn time(&self) -> Time {
        self.time
    }

    /// Who signed it.
    #[must_use]
    pub const fn signer(&self) -> NodeId {
        self.signer
    }

    /// Checks that a member of `committee` signed it in `domain`.
    ///
    /// # Errors
    ///
    /// When the signer is not a member or the signature is not theirs.
    pub fn verify(&self, committee: &Committee, domain: Domain) -> Result<(), Rejection> {
        let statement = statement(domain, self.height, self.root, self.time);
        committee.check(self.signer, &statement, &self.signature)
    }

    pub(crate) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.height.get().to_le_bytes())?;
        out.write_all(self.root.as_bytes())?;
        out.write_all(&self.time.get().to_le_bytes())?;
        put_node(out, self.signer)?;
        put_signature(out, &self.signature)
    }

    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            height: Height::new(reader.read()?),
            root: Digest::new(reader.read()?),
            time: Time::new(reader.read()?),
            signer: read_node(reader)?,
            signature: read_signature(reader)?,
        })
    }
}

/// `f + 1` members' word that the shard's state at a height has a root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateCertificate {
    height: Height,
    root: Digest,
    /// Each signer's time and signature.
    signed: BTreeMap<NodeId, (Time, Signature)>,
}

impl StateCertificate {
    /// The certificate `attestations` make, if they all attest one root
    /// at one height. [`StateCertificate::verify`] checks that enough
    /// members signed them.
    pub fn of(attestations: impl IntoIterator<Item = Attestation>) -> Option<Self> {
        let mut attestations = attestations.into_iter().peekable();
        let (height, root) = attestations
            .peek()
            .map(|first| (first.height, first.root))?;
        let mut signed = BTreeMap::new();
        for attestation in attestations {
            if (attestation.height, attestation.root) != (height, root) {
                return None;
            }
            let _older = signed.insert(
                attestation.signer,
                (attestation.time, attestation.signature),
            );
        }
        Some(Self {
            height,
            root,
            signed,
        })
    }

    /// The height of the state it certifies.
    #[must_use]
    pub const fn height(&self) -> Height {
        self.height
    }

    /// The attested root of that state.
    #[must_use]
    pub const fn root(&self) -> Digest {
        self.root
    }

    /// How fresh it is: the time of its oldest attestation.
    #[must_use]
    pub fn time(&self) -> Time {
        self.signed
            .values()
            .map(|(time, _)| *time)
            .min()
            .unwrap_or(Time::ZERO)
    }

    /// Checks that more than `f` members of `committee` signed it in
    /// `domain`.
    ///
    /// # Errors
    ///
    /// When it has `f` signatures or fewer, or one is not its signer's.
    pub fn verify(&self, committee: &Committee, domain: Domain) -> Result<(), Rejection> {
        let need = committee.tolerance().one_honest();
        let have = self.signed.len();
        if have < need {
            return Err(Rejection::Short { have, need });
        }
        self.signed
            .iter()
            .try_for_each(|(signer, (time, signature))| {
                let statement = statement(domain, self.height, self.root, *time);
                committee.check(*signer, &statement, signature)
            })
    }

    /// Whether it says more than `older`: of a later height, or of the
    /// same one and fresher.
    #[must_use]
    pub fn supersedes(&self, older: &Self) -> bool {
        (self.height, self.time()) > (older.height, older.time())
    }

    /// Writes the certificate.
    ///
    /// # Errors
    ///
    /// When `out` fails or it has too many signatures for its prefix.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.height.get().to_le_bytes())?;
        out.write_all(self.root.as_bytes())?;
        put_count(out, self.signed.len())?;
        self.signed
            .iter()
            .try_for_each(|(signer, (time, signature))| {
                put_node(out, *signer)?;
                out.write_all(&time.get().to_le_bytes())?;
                put_signature(out, signature)
            })
    }

    /// Reads a certificate [`StateCertificate::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early, or name a signer twice.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let height = Height::new(reader.read()?);
        let root = Digest::new(reader.read()?);
        let count = read_count(reader)?;
        let mut signatures = BTreeMap::new();
        for _ in 0..count {
            let member = read_node(reader)?;
            let time = Time::new(reader.read()?);
            if signatures
                .insert(member, (time, read_signature(reader)?))
                .is_some()
            {
                return Err(DecodeError::Invalid);
            }
        }
        Ok(Self {
            height,
            root,
            signed: signatures,
        })
    }
}

/// The valid attestations a replica collects, the newest of each member
/// for each height from its own on, and the state it is at itself.
#[derive(Debug, Clone, Default)]
pub(crate) struct Attestations {
    /// The domain they were signed in: those of another epoch's do not
    /// mix with them.
    domain: Option<Domain>,
    by_height: BTreeMap<Height, BTreeMap<NodeId, Attestation>>,
    /// The height its state is at, and that state's attested root.
    stated: Option<(Height, Digest)>,
    /// The last state it attested itself.
    vouched: Option<(Height, Digest)>,
}

impl Attestations {
    /// Its state is now at `height`, with attested root `root`.
    pub(crate) const fn state(&mut self, height: Height, root: Digest) {
        self.stated = Some((height, root));
    }

    /// Whether it is at a state it has not attested yet.
    pub(crate) fn owed(&self) -> bool {
        self.stated.is_some() && self.stated != self.vouched
    }

    /// Its own attestation, as `signer`, of the state it is at, by its
    /// clock `time`: if it is at one.
    pub(crate) fn sign(
        &mut self,
        (key, domain): (&SigningKey, Domain),
        signer: NodeId,
        time: Time,
    ) -> Option<Attestation> {
        let stated = self.stated?;
        self.vouched = Some(stated);
        Some(Attestation::sign(key, domain, signer, stated, time))
    }

    /// Counts `attestation` against the state it is at, as
    /// [`Attestations::count`] does.
    pub(crate) fn take(
        &mut self,
        attestation: Attestation,
        needed: (Domain, usize),
    ) -> Option<StateCertificate> {
        let own = self.stated?;
        self.count(attestation, own, needed)
    }

    /// Counts `attestation`, one a member signed in `domain`, while the
    /// replica's own state is at `own`, and gives the certificate of
    /// `own`'s state it completes or freshens, if `need` members now
    /// attest that state's root.
    pub(crate) fn count(
        &mut self,
        attestation: Attestation,
        own: (Height, Digest),
        (domain, need): (Domain, usize),
    ) -> Option<StateCertificate> {
        if self.domain != Some(domain) {
            self.by_height.clear();
            self.domain = Some(domain);
        }
        let (height, root) = own;
        self.by_height = self.by_height.split_off(&height);
        let ahead = attestation.height.get().saturating_sub(height.get());
        if attestation.height < height || ahead > AHEAD {
            return None;
        }
        let attested = attestation.height;
        let members = self.by_height.entry(attested).or_default();
        let newer = members
            .get(&attestation.signer)
            .is_none_or(|kept| kept.time < attestation.time);
        if newer {
            let _older = members.insert(attestation.signer, attestation);
        }
        if attested != height || !newer {
            return None;
        }
        let signed: BTreeMap<NodeId, (Time, Signature)> = members
            .values()
            .filter(|kept| kept.root == root)
            .map(|kept| (kept.signer, (kept.time, kept.signature.clone())))
            .collect();
        (signed.len() >= need).then_some(StateCertificate {
            height,
            root,
            signed,
        })
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader};
    use oleaph_consensus::NodeId;
    use oleaph_crypto::merkle::Digest;

    use super::Height;
    use super::{Attestation, Attestations, Attesting, StateCertificate, Warrant};
    use crate::committee::Domain;
    use crate::fixture::{committee, key};
    use crate::rejection::Rejection;
    use crate::view::Time;

    const DOMAIN: Domain = Domain::new([1; 32]);

    fn root(byte: u8) -> Digest {
        Digest::new([byte; 32])
    }

    #[test]
    fn a_warrant_says_which_certificate_it_is() {
        let certificate = StateCertificate::of([attest(1, 3, 5, 9), attest(2, 3, 5, 8)]).unwrap();
        let warrant = Warrant::from(certificate.clone());
        assert_eq!(warrant.root(), root(5));
        assert_eq!(warrant.time(), Time::new(8));
        assert_eq!(warrant.verify(&committee(), DOMAIN), Ok(()));
        let mut bytes = Vec::new();
        warrant.encode(&mut bytes).unwrap();
        let mut reader = Reader::new(&bytes);
        assert_eq!(Warrant::decode(&mut reader), Ok(warrant));
        reader.finish().unwrap();
        let mut bare = Vec::new();
        certificate.encode(&mut bare).unwrap();
        assert_eq!(bytes.get(1..), Some(bare.as_slice()), "after a byte");
        for other in [0, 3] {
            let mut unknown = bytes.clone();
            unknown[0] = other;
            let read = Warrant::decode(&mut Reader::new(&unknown));
            assert_eq!(read, Err(DecodeError::Invalid), "{other}");
        }
        // The headers of a DAG's blocks are not read as attestations.
        let mut swapped = bytes;
        swapped[0] = 2;
        assert!(Warrant::decode(&mut Reader::new(&swapped)).is_err());
    }

    fn attest(node: u64, height: u64, byte: u8, time: u64) -> Attestation {
        Attestation::sign(
            &key(node),
            DOMAIN,
            NodeId::new(node),
            (Height::new(height), root(byte)),
            Time::new(time),
        )
    }

    fn round_trip(certificate: &StateCertificate) -> StateCertificate {
        let mut out = Vec::new();
        certificate.encode(&mut out).unwrap();
        let mut reader = Reader::new(&out);
        let read = StateCertificate::decode(&mut reader).unwrap();
        reader.finish().unwrap();
        read
    }

    #[test]
    fn the_first_block_of_each_window_is_attested() {
        let ms = |ms: u64| Time::new(ms * 1_000_000);
        assert_eq!(
            Attesting::after(ms(1), ms(49)),
            Attesting::Later,
            "the same window"
        );
        assert_eq!(
            Attesting::after(Time::ZERO, ms(1)),
            Attesting::Now,
            "the first"
        );
        assert_eq!(Attesting::after(ms(49), ms(50)), Attesting::Now, "the next");
        assert_eq!(
            Attesting::after(ms(10), ms(170)),
            Attesting::Now,
            "windows apart"
        );
        assert_eq!(
            Attesting::after(ms(100), ms(100)),
            Attesting::Later,
            "the same time"
        );
    }

    #[test]
    fn two_of_four_alike_certify_a_state() {
        let committee = committee();
        let need = committee.tolerance().one_honest();
        let own = (Height::new(5), root(7));
        let mut kept = Attestations::default();
        assert_eq!(
            kept.count(attest(1, 5, 7, 10), own, (DOMAIN, need)),
            None,
            "one alone"
        );
        assert_eq!(
            kept.count(attest(2, 5, 8, 11), own, (DOMAIN, need)),
            None,
            "another root"
        );
        let certificate = kept
            .count(attest(3, 5, 7, 12), own, (DOMAIN, need))
            .expect("two alike");
        assert_eq!(certificate.height(), Height::new(5), "its height");
        assert_eq!(certificate.root(), root(7), "its root");
        assert_eq!(certificate.time(), Time::new(10), "as fresh as the oldest");
        assert_eq!(certificate.verify(&committee, DOMAIN), Ok(()), "valid");
        assert_eq!(round_trip(&certificate), certificate, "round trip");
        let fresher = kept
            .count(attest(1, 5, 7, 20), own, (DOMAIN, need))
            .expect("freshened");
        assert_eq!(fresher.time(), Time::new(12), "the older one renewed");
        assert!(fresher.supersedes(&certificate), "fresher");
        assert!(!certificate.supersedes(&fresher), "staler");
        assert!(!fresher.supersedes(&fresher), "not itself");
        assert_eq!(
            kept.count(attest(1, 5, 7, 20), own, (DOMAIN, need)),
            None,
            "the same one again counts not"
        );
        assert_eq!(
            kept.count(attest(1, 5, 7, 15), own, (DOMAIN, need)),
            None,
            "an older one counts not"
        );
        assert!(
            certificate
                .verify(&committee, Domain::new([2; 32]))
                .is_err(),
            "another domain"
        );
    }

    #[test]
    fn attestations_alike_make_a_certificate() {
        let certificate =
            StateCertificate::of([attest(1, 5, 7, 10), attest(3, 5, 7, 12)]).expect("alike");
        assert_eq!(
            (certificate.height(), certificate.root(), certificate.time()),
            (Height::new(5), root(7), Time::new(10)),
            "theirs"
        );
        assert_eq!(certificate.verify(&committee(), DOMAIN), Ok(()), "valid");
        let one = StateCertificate::of([attest(1, 5, 7, 10)]).expect("one");
        assert!(
            one.verify(&committee(), DOMAIN).is_err(),
            "one is not enough"
        );
        assert_eq!(StateCertificate::of([]), None, "none");
        assert_eq!(
            StateCertificate::of([attest(1, 5, 7, 10), attest(2, 5, 8, 10)]),
            None,
            "another root"
        );
        assert_eq!(
            StateCertificate::of([attest(1, 5, 7, 10), attest(2, 6, 7, 10)]),
            None,
            "another height"
        );
    }

    #[test]
    fn attestations_of_another_epoch_do_not_mix() {
        let own = (Height::new(5), root(7));
        let mut kept = Attestations::default();
        assert_eq!(
            kept.count(attest(1, 5, 7, 10), own, (DOMAIN, 2)),
            None,
            "one alone"
        );
        let next = Domain::new([2; 32]);
        assert_eq!(
            kept.count(attest(2, 5, 7, 11), own, (next, 2)),
            None,
            "the first of the next epoch"
        );
        assert!(
            kept.count(attest(3, 5, 7, 12), own, (next, 2)).is_some(),
            "two of the next epoch"
        );
    }

    #[test]
    fn attestations_ahead_wait_and_behind_go() {
        let need = 2;
        let mut kept = Attestations::default();
        let at = |height| (Height::new(height), root(7));
        assert_eq!(
            kept.count(attest(1, 6, 7, 10), at(5), (DOMAIN, need)),
            None,
            "ahead, kept"
        );
        assert_eq!(
            kept.count(attest(2, 10, 7, 10), at(5), (DOMAIN, need)),
            None,
            "too far ahead"
        );
        assert_eq!(
            kept.count(attest(3, 4, 7, 10), at(5), (DOMAIN, need)),
            None,
            "behind"
        );
        let certificate = kept.count(attest(2, 6, 7, 11), at(6), (DOMAIN, need));
        assert!(
            certificate.is_some(),
            "the one kept counts once the replica is there"
        );
        assert_eq!(
            kept.count(attest(3, 10, 7, 12), at(6), (DOMAIN, need)),
            None,
            "within reach now, kept"
        );
        let far = kept
            .count(attest(4, 10, 7, 12), at(10), (DOMAIN, need))
            .expect("two alike");
        assert!(
            !far.signed.contains_key(&NodeId::new(2)),
            "the one too far ahead was not kept"
        );
    }

    #[test]
    fn a_certificate_needs_more_than_f_valid_signatures() {
        let committee = committee();
        let mut kept = Attestations::default();
        let own = (Height::new(1), root(7));
        let lone = kept
            .count(attest(1, 1, 7, 1), own, (DOMAIN, 1))
            .expect("need one");
        assert_eq!(
            lone.verify(&committee, DOMAIN),
            Err(Rejection::Short { have: 1, need: 2 }),
            "f signatures are not enough"
        );
        let mut forged = kept
            .count(attest(2, 1, 7, 2), own, (DOMAIN, 2))
            .expect("two");
        let _changed = forged.signed.insert(
            NodeId::new(9),
            (Time::new(3), forged.signed[&NodeId::new(1)].1.clone()),
        );
        assert_eq!(
            forged.verify(&committee, DOMAIN),
            Err(Rejection::Stranger(NodeId::new(9))),
            "a stranger"
        );
        let attestation = attest(1, 1, 7, 1);
        assert_eq!(attestation.verify(&committee, DOMAIN), Ok(()), "valid");
        assert_eq!(attestation.signer(), NodeId::new(1), "signer");
        assert_eq!(attestation.time(), Time::new(1), "time");
        assert_eq!(attestation.height(), Height::new(1), "height");
        assert_eq!(attestation.root(), root(7), "root");
        let mut encoded = Vec::new();
        lone.encode(&mut encoded).unwrap();
        let (head, entry) = encoded.split_at(44);
        let mut twice = head[..40].to_vec();
        twice.extend_from_slice(&2u32.to_le_bytes());
        twice.extend_from_slice(entry);
        twice.extend_from_slice(entry);
        assert!(
            StateCertificate::decode(&mut Reader::new(&twice)).is_err(),
            "a signer twice"
        );
        assert!(
            StateCertificate::decode(&mut Reader::new(&twice[..20])).is_err(),
            "truncated"
        );
    }
}

#[cfg(test)]
mod headers {
    use std::collections::BTreeSet;

    use oleaph_codec::{DecodeError, Reader};
    use oleaph_consensus::NodeId;
    use oleaph_crypto::merkle::Digest;

    use super::Certificate;
    use crate::chain::header::Round;
    use crate::chain::vertex::{Applied, Attested, Block, BlockHeader, Claims, Origin, Payload};
    use crate::fixture::{DOMAIN, committee, key};
    use crate::rejection::Rejection;
    use crate::view::{Epoch, Height, Time};

    fn applied(height: u64) -> Applied {
        Applied::new(Height::new(height), Digest::new([7; 32]))
    }

    /// A block of `author`, made at `at`, that says it applied `latest`
    /// last and `pinned` with the others.
    fn block(author: u64, at: u64, latest: Applied, pinned: Applied) -> Block {
        let refs = BTreeSet::new();
        let header = BlockHeader::new(
            Origin::new(
                NodeId::new(author),
                Epoch::FIRST,
                Round::new(3),
                Time::new(at),
            ),
            &refs,
            Claims::NONE,
            Payload::Empty,
            Attested::new(latest, pinned),
        );
        Block::sign(&key(author), DOMAIN, header, refs)
    }

    fn rewritten(certificate: &Certificate) -> Result<Certificate, DecodeError> {
        let mut bytes = Vec::new();
        certificate
            .encode(&mut bytes)
            .map_err(|_| DecodeError::Invalid)?;
        let mut reader = Reader::new(&bytes);
        let read = Certificate::decode(&mut reader)?;
        reader.finish()?;
        Ok(read)
    }

    #[test]
    fn two_of_four_members_certify_the_ledger_they_say_they_applied() {
        let blocks = [
            block(1, 50, applied(9), applied(8)),
            block(2, 30, applied(10), applied(9)),
            // Its second block that says so does not count again.
            block(2, 20, applied(9), applied(8)),
            block(3, 40, applied(10), applied(8)),
        ];
        let nine = Certificate::of(applied(9), &blocks);
        assert_eq!(nine.applied(), applied(9));
        assert_eq!(nine.weight(), 2, "as its latest, or as the pinned one");
        assert_eq!(nine.time(), Time::new(30), "its oldest block's");
        assert_eq!(nine.verify(&committee(), DOMAIN), Ok(()));
        assert_eq!(rewritten(&nine).as_ref(), Ok(&nine), "round trip");

        let ten = Certificate::of(applied(10), &blocks);
        assert_eq!((ten.weight(), ten.time()), (2, Time::new(30)));
        // Another root at the height is another ledger.
        let other = Applied::new(Height::new(9), Digest::new([8; 32]));
        assert_eq!(Certificate::of(other, &blocks).weight(), 0);
    }

    #[test]
    fn one_members_word_or_anothers_hand_certifies_nothing() {
        let alone = [block(1, 50, applied(9), applied(8))];
        let short = Certificate::of(applied(9), &alone);
        assert_eq!(
            short.verify(&committee(), DOMAIN),
            Err(Rejection::Short { have: 1, need: 2 })
        );
        assert_eq!(short.time(), Time::new(50));
        let none = Certificate::of(Applied::NONE, &alone);
        assert_eq!(none.weight(), 0, "no block says it applied no ledger");
        assert_eq!(none.time(), Time::ZERO);

        let pair = [
            block(1, 50, applied(9), applied(8)),
            block(2, 30, applied(9), applied(8)),
        ];
        let sound = Certificate::of(applied(9), &pair);
        assert_eq!(
            sound.verify(&committee(), crate::committee::Domain::new([9; 32])),
            Err(Rejection::Forged(NodeId::new(1))),
            "signed in another domain"
        );
    }

    #[test]
    fn bytes_that_are_no_certificate_are_refused() {
        let pair = [
            block(1, 50, applied(9), applied(8)),
            block(2, 30, applied(9), applied(8)),
        ];
        let sound = Certificate::of(applied(9), &pair);
        let mut bytes = Vec::new();
        sound.encode(&mut bytes).unwrap();
        let read = |written: &[u8]| Certificate::decode(&mut Reader::new(written));
        assert_eq!(read(&bytes).as_ref(), Ok(&sound));
        assert_eq!(
            read(&bytes[..bytes.len() - 1]),
            Err(DecodeError::Truncated),
            "cut short"
        );
        // Of another height, its headers do not say so.
        let mut higher = bytes.clone();
        higher[0] = 10;
        assert_eq!(read(&higher), Err(DecodeError::Invalid));
        // One author twice.
        let mut twice = Vec::new();
        Certificate::of(applied(9), &pair[..1])
            .encode(&mut twice)
            .unwrap();
        let one = twice.split_off(8 + 32 + 4);
        twice[8 + 32] = 2;
        twice.extend_from_slice(&one);
        twice.extend_from_slice(&one);
        assert_eq!(read(&twice), Err(DecodeError::Invalid));
    }
}
