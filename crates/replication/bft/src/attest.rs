//! The committee's word for the state its commands made: the headers of
//! its members' blocks.
//!
//! The header of each block says which ledger its author has applied:
//! the last, and the one all pin alike, the first of each
//! [`Attesting::WINDOW`] of the ledger's time. Every honest member that
//! reached a height holds the same state there, so the headers of more
//! than `f` members that say the same are a [`Certificate`]: one of
//! them at least is honest, and the shard's state at that height has
//! that root (see [`Proof`](crate::Proof)). The certificate is as fresh
//! as the oldest header in it, since that one may be the honest one's.
//!
//! A header is as long whatever its block refers to and carries, so a
//! certificate brings neither references nor commands along.

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::time::Duration;

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::NodeId;
use oleaph_crypto::Signature;
use oleaph_crypto::merkle::Digest;

use crate::committee::{Committee, Domain};
use crate::rejection::Rejection;
use crate::vertex::{Applied, Block, BlockHeader};
use crate::view::{Height, Time};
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

/// Whether the author of `header` says it has applied the ledger
/// `applied`, as its latest or as the one all members say: no header says
/// its author applied none.
fn attests(header: &BlockHeader, applied: Applied) -> bool {
    applied != Applied::NONE
        && [header.latest_applied(), header.pinned_applied()].contains(&applied)
}

/// Whether a member pins the state a height made: says in its headers,
/// until the next it pins, that it applied that ledger.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Attesting {
    /// It does: the first height of its window.
    Now,
    /// It does not: a height before in the same window was pinned.
    Later,
}

impl Attesting {
    /// How long a window of the ledger's time is: a committee under load
    /// pins one height in each.
    pub const WINDOW: Duration = Duration::from_millis(50);

    /// Whether a member pins the state a height made at `time`, after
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

#[cfg(test)]
mod tests {
    use super::Attesting;
    use crate::view::Time;

    #[test]
    fn the_first_height_of_each_window_is_pinned() {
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
}

#[cfg(test)]
mod headers {
    use std::collections::BTreeSet;

    use oleaph_codec::{DecodeError, Reader};
    use oleaph_consensus::NodeId;
    use oleaph_crypto::merkle::Digest;

    use super::Certificate;
    use crate::fixture::{DOMAIN, committee, key};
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
