//! The committee's word for the state its commands made: the headers of
//! its members' blocks.
//!
//! The header of each block says which ledger its author has applied:
//! the last, and the one all pin alike, the first of each
//! [window](crate::Attesting::WINDOW) of the ledger's time. Every honest
//! member that reached a height holds the same state there, so the headers
//! of more than `f` members that say the same are a [`Certificate`]: one
//! of them at least is honest, and the shard's state at that height has
//! that root (see [`Proof`](crate::Proof)). The certificate is as fresh
//! as the oldest header in it, since that one may be the honest one's.
//!
//! That one of `f + 1` is honest holds while the committee sits. Once its
//! epoch ended and its members went on, whoever gathers the keys they left
//! behind may have more than `f` of them, but never those of a quorum
//! (`specs/tenure/tenure.qnt`). So whoever cannot tell whether the
//! committee sits still, as a shard's ledger, asks for the word of a quorum
//! ([`Weight::Quorum`]).
//!
//! A header is as long whatever its block refers to and carries, so a
//! certificate brings neither references nor commands along.

use std::collections::BTreeMap;
use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::{NodeId, Tolerance};
use oleaph_crypto::Signature;
use oleaph_crypto::merkle::Digest;

use crate::committee::Vouchers;
use crate::rejection::Rejection;
use crate::vertex::{Applied, Block, BlockHeader};
use crate::view::{Height, Time};
use crate::wire::{put_count, put_signature, read_count, read_signature};

/// How many members a [`Certificate`] is to be the word of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Weight {
    /// More than may be faulty, so that one of them is honest: enough for
    /// whoever knows that the committee sits.
    OneHonest,
    /// A quorum: enough for anyone, and for good.
    Quorum,
}

impl Weight {
    /// How many members that is of a committee of `tolerance`.
    #[must_use]
    pub const fn of(self, tolerance: Tolerance) -> usize {
        match self {
            Self::OneHonest => tolerance.one_honest(),
            Self::Quorum => tolerance.quorum(),
        }
    }
}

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

    /// How fresh it is: the time of its oldest block.
    #[must_use]
    pub fn time(&self) -> Time {
        self.vouched
            .values()
            .map(|(header, _)| header.proposed_at())
            .min()
            .unwrap_or(Time::ZERO)
    }

    /// Checks that as many members of the committee of `vouchers` as
    /// `weight` asks for signed its headers.
    ///
    /// # Errors
    ///
    /// When it has fewer headers, or one is not its author's.
    pub fn verify(&self, vouchers: &Vouchers, weight: Weight) -> Result<(), Rejection> {
        let (committee, domain) = (vouchers.committee(), vouchers.domain());
        let need = weight.of(committee.tolerance());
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

/// The committee's word for the ledgers its members applied last: of the
/// highest that more than `f` of them say, and of the highest that a quorum
/// does.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Words {
    vouched: Option<Certificate>,
    settled: Option<Certificate>,
}

impl Words {
    /// Those of `vouched`, more than `f` members, and of `settled`, a
    /// quorum, where there are such.
    #[must_use]
    pub const fn new(vouched: Option<Certificate>, settled: Option<Certificate>) -> Self {
        Self { vouched, settled }
    }

    /// The one of as many members as `weight` asks for.
    #[must_use]
    pub const fn of(&self, weight: Weight) -> Option<&Certificate> {
        match weight {
            Weight::OneHonest => self.vouched.as_ref(),
            Weight::Quorum => self.settled.as_ref(),
        }
    }

    /// Goes by those of `later`, where it has any.
    pub(crate) fn learn(&mut self, later: &Self) {
        if let Some(vouched) = &later.vouched {
            self.vouched = Some(vouched.clone());
        }
        if let Some(settled) = &later.settled {
            self.settled = Some(settled.clone());
        }
    }

    /// The ledgers they are of.
    pub(crate) fn applied(&self) -> [Option<Applied>; 2] {
        [&self.vouched, &self.settled].map(|word| word.as_ref().map(Certificate::applied))
    }
}

/// Whether the author of `header` says it has applied the ledger
/// `applied`, as its latest or as the one all members say: no header says
/// its author applied none.
fn attests(header: &BlockHeader, applied: Applied) -> bool {
    let mut said = header.attested().into_iter();
    applied != Applied::NONE && said.any(|said| said == applied)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use oleaph_codec::{DecodeError, Reader};
    use oleaph_consensus::NodeId;
    use oleaph_crypto::merkle::Digest;

    use super::{Certificate, Weight};
    use crate::committee::{Domain, Vouchers};
    use crate::fixture::{DOMAIN, key, vouchers};
    use crate::header::Round;
    use crate::rejection::Rejection;
    use crate::vertex::{Applied, Attested, Block, BlockHeader, Claims, Origin, Payload};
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
        assert_eq!(nine.vouched.len(), 2, "as its latest, or as the pinned one");
        assert_eq!(nine.time(), Time::new(30), "its oldest block's");
        assert_eq!(nine.verify(&vouchers(), Weight::OneHonest), Ok(()));
        assert_eq!(
            nine.verify(&vouchers(), Weight::Quorum),
            Err(Rejection::Short { have: 2, need: 3 }),
            "no quorum"
        );
        assert_eq!(rewritten(&nine).as_ref(), Ok(&nine), "round trip");

        let ten = Certificate::of(applied(10), &blocks);
        assert_eq!((ten.vouched.len(), ten.time()), (2, Time::new(30)));
        // Another root at the height is another ledger.
        let other = Applied::new(Height::new(9), Digest::new([8; 32]));
        assert_eq!(Certificate::of(other, &blocks).vouched.len(), 0);
    }

    #[test]
    fn one_members_word_or_anothers_hand_certifies_nothing() {
        let alone = [block(1, 50, applied(9), applied(8))];
        let short = Certificate::of(applied(9), &alone);
        assert_eq!(
            short.verify(&vouchers(), Weight::OneHonest),
            Err(Rejection::Short { have: 1, need: 2 })
        );
        assert_eq!(short.time(), Time::new(50));
        let none = Certificate::of(Applied::NONE, &alone);
        assert_eq!(none.vouched.len(), 0, "no block says it applied no ledger");
        assert_eq!(none.time(), Time::ZERO);

        let pair = [
            block(1, 50, applied(9), applied(8)),
            block(2, 30, applied(9), applied(8)),
        ];
        let sound = Certificate::of(applied(9), &pair);
        let elsewhere = Domain::new([9; 32]);
        let elsewhere = Vouchers::new(vouchers().committee().clone(), elsewhere);
        assert_eq!(
            sound.verify(&elsewhere, Weight::OneHonest),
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
