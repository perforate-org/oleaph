//! More than `f` members' word that the shard's ledger at a height has a
//! state root: the headers of their blocks that say so, each with its
//! author's signature.
//!
//! A header is as long whatever its block refers to and carries, so a
//! certificate brings neither references nor commands along. One of more
//! than `f` members holds an honest member's word, and honest members
//! apply the same commands to the same state.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::{NodeId, Tolerance};
use oleaph_crypto::Signature;
use oleaph_crypto::merkle::Digest;

use super::{Applied, Block, BlockHeader};
use crate::checkpoint::{Height, Milestone};
use crate::committee::{Committee, Domain, Vouchers};
use crate::dag::BlockId;
use crate::rejection::Rejection;
use crate::replica::Outline;
use crate::view::Time;
use crate::wire::{put_count, put_signature, read_count, read_signature};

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

/// The committee's word for a ledger, with what that ledger says of the
/// shard: together they show which state the shard kept last before it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stated {
    certificate: Certificate,
    outline: Outline,
}

impl Stated {
    /// `certificate` with `outline`, what the ledger it certifies says.
    #[must_use]
    pub const fn new(certificate: Certificate, outline: Outline) -> Self {
        Self {
            certificate,
            outline,
        }
    }

    /// The state it says the shard kept last, if that is after
    /// `after`, the outline is of the ledger the certificate names, and
    /// the certificate is the word of the committee of `vouchers`
    /// ([`Certificate::verify`]): the signatures are checked last.
    #[must_use]
    pub fn kept(&self, vouchers: &Vouchers, after: Height) -> Option<Milestone> {
        let kept = self.claimed().filter(|kept| kept.height() > after)?;
        let vouched = self
            .certificate
            .verify(vouchers.committee(), vouchers.domain());
        vouched.is_ok().then_some(kept)
    }

    /// The state it says the shard kept last, if the outline is of the
    /// ledger the certificate names: nothing checked the certificate.
    fn claimed(&self) -> Option<Milestone> {
        let root = self.certificate.applied().root();
        Some(self.outline.state(root).ok()?.kept())
    }

    /// Writes the certificate, then the outline.
    ///
    /// # Errors
    ///
    /// When `out` fails.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.certificate.encode(out)?;
        self.outline.encode(out)
    }

    /// Reads what [`Stated::encode`] wrote.
    ///
    /// # Errors
    ///
    /// As [`Certificate::decode`] and [`Outline::decode`].
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let certificate = Certificate::decode(reader)?;
        let outline = Outline::decode(reader)?;
        Ok(Self {
            certificate,
            outline,
        })
    }
}

/// Whether the author of `header` says it has applied the ledger
/// `applied`, as its latest or as the one all members say: no header says
/// its author applied none.
fn attests(header: &BlockHeader, applied: Applied) -> bool {
    applied != Applied::NONE
        && [header.latest_applied(), header.pinned_applied()].contains(&applied)
}

/// Who said it has applied which ledger, among the blocks a member
/// holds: what it needs to make the certificate of the highest ledger
/// that more than `f` members say they applied.
#[derive(Debug, Clone)]
pub(in crate::dag) struct Witnesses {
    /// For each ledger above the last certified, the first block of each
    /// author that says so.
    said: BTreeMap<(Height, [u8; 32]), BTreeMap<NodeId, BlockId>>,
    /// The height of the last ledger given out as certified.
    certified: Height,
    /// How many members are more than may be faulty.
    need: usize,
}

impl Witnesses {
    /// No block seen yet, in a committee of whose members as many may be
    /// faulty as `tolerance` says.
    pub(in crate::dag) const fn new(tolerance: Tolerance) -> Self {
        Self {
            said: BTreeMap::new(),
            certified: Height::ZERO,
            need: tolerance.one_honest(),
        }
    }

    /// Notes what the block `id` of `header` says its author applied.
    pub(in crate::dag) fn note(&mut self, id: BlockId, header: &BlockHeader) {
        for applied in [header.latest_applied(), header.pinned_applied()] {
            if applied.height() > self.certified {
                let _first = self
                    .said
                    .entry((applied.height(), *applied.root().as_bytes()))
                    .or_default()
                    .entry(header.author())
                    .or_insert(id);
            }
        }
    }

    /// Forgets what `blocks` say, which their holder lets go: a
    /// certificate is made of blocks it holds. A later block of the
    /// author says what it has applied by then.
    pub(in crate::dag) fn forget(&mut self, blocks: &BTreeSet<BlockId>) {
        for authors in self.said.values_mut() {
            authors.retain(|_, id| !blocks.contains(id));
        }
        self.said.retain(|_, authors| !authors.is_empty());
    }

    /// The highest ledger above the last given out that enough members
    /// say they applied, with their blocks: once, and no lower one after
    /// it.
    pub(in crate::dag) fn ripe(&mut self) -> Option<(Applied, Vec<BlockId>)> {
        let (height, root, blocks) = self
            .said
            .iter()
            .rfind(|(_, authors)| authors.len() >= self.need)
            .map(|((height, root), authors)| {
                (*height, *root, authors.values().copied().collect())
            })?;
        self.certified = height;
        // What is said of the ledgers above it stays.
        self.said = height
            .next()
            .map_or_else(BTreeMap::new, |next| self.said.split_off(&(next, [0; 32])));
        Some((Applied::new(height, Digest::new(root)), blocks))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use oleaph_codec::{DecodeError, Reader};
    use oleaph_consensus::NodeId;
    use oleaph_crypto::merkle::Digest;

    use super::{Certificate, Witnesses};
    use crate::checkpoint::Height;
    use crate::dag::{Applied, Attested, Block, BlockHeader, Claims, Origin, Payload, Round};
    use crate::fixture::{DOMAIN, committee, key};
    use crate::rejection::Rejection;
    use crate::view::{Epoch, Time};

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

    #[test]
    fn the_highest_ledger_that_two_members_say_is_given_out_once() {
        let mut witnesses = Witnesses::new(committee().tolerance());
        let note = |tally: &mut Witnesses, block: &Block| {
            let id = block.header().id();
            tally.note(id, block.header());
            id
        };
        let one = note(&mut witnesses, &block(1, 1, applied(9), applied(8)));
        assert_eq!(witnesses.ripe(), None, "one member's word");
        let again = block(1, 2, applied(9), applied(8));
        let _twice = note(&mut witnesses, &again);
        assert_eq!(witnesses.ripe(), None, "the same member's again");
        let two = note(&mut witnesses, &block(2, 3, applied(10), applied(9)));
        assert_eq!(witnesses.ripe(), Some((applied(9), vec![one, two])));
        assert_eq!(witnesses.ripe(), None, "once");
        // Nothing at or below it after: what members say of 8 and 9 now
        // is not noted. What was said of 10 before counts.
        let _late = note(&mut witnesses, &block(3, 4, applied(9), applied(8)));
        let _later = note(&mut witnesses, &block(4, 5, applied(9), applied(8)));
        assert_eq!(witnesses.ripe(), None, "certified already");
        let three = note(&mut witnesses, &block(3, 6, applied(10), applied(9)));
        assert_eq!(witnesses.ripe(), Some((applied(10), vec![two, three])));
        // Of two ledgers with enough, the higher: the lower is passed.
        let low = [
            block(1, 7, applied(11), applied(11)),
            block(2, 7, applied(11), applied(11)),
        ];
        let high = [
            block(3, 6, applied(12), applied(11)),
            block(4, 6, applied(12), applied(11)),
        ];
        for block in &low {
            let _id = note(&mut witnesses, block);
        }
        let ids: Vec<_> = high
            .iter()
            .map(|block| note(&mut witnesses, block))
            .collect();
        assert_eq!(witnesses.ripe(), Some((applied(12), ids)));
        assert_eq!(witnesses.ripe(), None);
        // Another root at a height is another ledger.
        let other = Applied::new(Height::new(13), Digest::new([8; 32]));
        let _one = note(&mut witnesses, &block(1, 7, applied(13), applied(12)));
        let _two = note(&mut witnesses, &block(2, 7, other, applied(12)));
        assert_eq!(witnesses.ripe(), None);
    }

    #[test]
    fn what_a_block_let_go_says_counts_no_more() {
        let mut witnesses = Witnesses::new(committee().tolerance());
        let note = |tally: &mut Witnesses, block: &Block| {
            let id = block.header().id();
            tally.note(id, block.header());
            id
        };
        let old = note(&mut witnesses, &block(1, 1, applied(9), applied(8)));
        witnesses.forget(&BTreeSet::from([old]));
        let two = note(&mut witnesses, &block(2, 3, applied(9), applied(8)));
        assert_eq!(witnesses.ripe(), None, "one member's word is left");
        // Its author says so again with a block its holder keeps.
        let again = note(&mut witnesses, &block(1, 4, applied(9), applied(8)));
        witnesses.forget(&BTreeSet::new());
        assert_eq!(witnesses.ripe(), Some((applied(9), vec![again, two])));
    }
}
