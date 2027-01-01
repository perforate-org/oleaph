//! The letters that go out at one moment, as they go to the node that passes
//! them on, and the answers as they come back.

use std::io;
use std::sync::Arc;

use oleaph_codec::{DecodeError, Reader, put_bytes, put_count};
use oleaph_crypto::{Principal, VerifyingKey};

use crate::letter::{Cover, Unread};

/// The most letters in one bag.
pub(crate) const LETTERS: usize = 64;

/// The most bytes that a node holds as it passes on the letters of one bag,
/// which a request to many members counts for once each.
const PASSED: usize = 128 << 20;

/// Letters that one client signed together.
#[derive(Debug)]
pub struct Bag {
    cover: Cover,
    /// The same, as every letter begins with it.
    covering: Arc<[u8]>,
    requests: Vec<Arc<[u8]>>,
    /// For whom each letter is, and the place of what it asks.
    letters: Vec<(Principal, usize)>,
}

/// One letter of a bag.
#[derive(Debug, Clone)]
pub struct Delivery {
    place: u32,
    to: Principal,
    covering: Arc<[u8]>,
    request: Arc<[u8]>,
}

impl Delivery {
    /// For whom it is: the principal of a member's transport key.
    #[must_use]
    pub const fn to(&self) -> &Principal {
        &self.to
    }

    /// Its place in the bag, by which its answer is known.
    #[must_use]
    pub const fn place(&self) -> u32 {
        self.place
    }

    /// Its bytes, which a [`Desk`](crate::Desk) opens.
    #[must_use]
    pub fn letter(&self) -> Vec<u8> {
        [&self.covering[..], &self.request].concat()
    }
}

/// Why a bag does not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum BadBag {
    /// It is of a release that does not go together with this one.
    #[error("the client is of another release than the node")]
    Release,
    /// It is none, or holds too much.
    #[error("the letters do not read")]
    Malformed,
}

impl From<DecodeError> for BadBag {
    fn from(_: DecodeError) -> Self {
        Self::Malformed
    }
}

impl From<Unread> for BadBag {
    fn from(unread: Unread) -> Self {
        match unread {
            Unread::Release => Self::Release,
            Unread::Malformed => Self::Malformed,
        }
    }
}

/// The bytes of a bag of `letters` under `cover`, each of which asks for one of
/// `requests`.
pub(crate) fn packed(
    cover: &Cover,
    requests: &[Vec<u8>],
    letters: &[(Principal, usize)],
) -> io::Result<Vec<u8>> {
    let mut covering = Vec::new();
    cover.encode(&mut covering)?;
    let mut out = Vec::new();
    put_bytes(&mut out, &covering)?;
    put_count(&mut out, requests.len())?;
    for request in requests {
        put_bytes(&mut out, request)?;
    }
    put_count(&mut out, letters.len())?;
    for (to, place) in letters {
        put_bytes(&mut out, to.as_bytes())?;
        put_count(&mut out, *place)?;
    }
    Ok(out)
}

fn count(reader: &mut Reader<'_>) -> Result<usize, DecodeError> {
    let count = reader.read::<u32>()?;
    usize::try_from(count).map_err(|_| DecodeError::Invalid)
}

impl Bag {
    /// Reads what a client sent.
    ///
    /// # Errors
    ///
    /// When it is no bag, or one of another release.
    pub fn decode(bytes: &[u8]) -> Result<Self, BadBag> {
        let mut reader = Reader::new(bytes);
        let covering = reader.bytes()?;
        let mut covered = Reader::new(covering);
        let cover = Cover::decode(&mut covered)?;
        covered.finish()?;
        let (mut requests, mut letters) = (Vec::new(), Vec::new());
        for _ in 0..count(&mut reader)? {
            requests.push(Arc::from(reader.bytes()?));
        }
        let mut passed = 0_usize;
        for _ in 0..count(&mut reader)? {
            let to = Principal::from_bytes(reader.bytes()?).ok_or(DecodeError::Invalid)?;
            let place = count(&mut reader)?;
            let request: &Arc<[u8]> = requests.get(place).ok_or(DecodeError::Invalid)?;
            passed = passed.saturating_add(covering.len().saturating_add(request.len()));
            letters.push((to, place));
            if letters.len() > LETTERS || passed > PASSED {
                return Err(BadBag::Malformed);
            }
        }
        reader.finish()?;
        Ok(Self {
            cover,
            covering: covering.into(),
            requests,
            letters,
        })
    }

    /// The key of the client, if it signed them: each member looks for itself.
    #[must_use]
    pub fn signer(&self) -> Option<&VerifyingKey> {
        self.cover.signer()
    }

    /// The letters.
    pub fn deliveries(&self) -> impl Iterator<Item = Delivery> {
        let letters = (0_u32..).zip(&self.letters);
        letters.filter_map(|(place, (to, request))| {
            Some(Delivery {
                place,
                to: *to,
                covering: Arc::clone(&self.covering),
                request: Arc::clone(self.requests.get(*request)?),
            })
        })
    }
}

/// What became of a letter, as the node that passes it on says: nobody signed
/// that.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Carried {
    /// This was answered.
    Answered(Vec<u8>),
    /// The node knows nobody of that principal.
    Unknown,
    /// Nobody answered.
    Lost,
}

impl Carried {
    const ANSWERED: u8 = 0;
    const UNKNOWN: u8 = 1;
    const LOST: u8 = 2;

    /// Its bytes, for the letter at `place`.
    #[must_use]
    pub fn encode(&self, place: u32) -> Vec<u8> {
        let (tag, answer) = match self {
            Self::Answered(answer) => (Self::ANSWERED, answer.as_slice()),
            Self::Unknown => (Self::UNKNOWN, &[][..]),
            Self::Lost => (Self::LOST, &[][..]),
        };
        [&place.to_le_bytes(), &[tag][..], answer].concat()
    }

    /// Reads what [`Self::encode`] wrote, and for the letter at which place.
    ///
    /// # Errors
    ///
    /// When it is something else.
    pub fn decode(bytes: &[u8]) -> Result<(u32, Self), DecodeError> {
        let mut reader = Reader::new(bytes);
        let place = reader.read()?;
        let carried = match reader.read::<u8>()? {
            Self::ANSWERED => Self::Answered(reader.rest().to_vec()),
            Self::UNKNOWN => Self::Unknown,
            Self::LOST => Self::Lost,
            other => return Err(DecodeError::Tag(other)),
        };
        Ok((place, carried))
    }
}

#[cfg(test)]
mod tests {
    use oleaph_crypto::{KeyPurpose, NodeSecret, Principal};
    use oleaph_storage::Deadline;

    use super::{BadBag, Bag, Carried, LETTERS, packed};
    use crate::letter::{Cover, Desk, Stamp};

    const NOW: Deadline = Deadline::from_millis(1_800_000_000_000);

    fn secret(seed: u8) -> NodeSecret {
        NodeSecret::from_seed([seed; 32])
    }

    fn principal(seed: u8) -> Principal {
        Principal::of(&secret(seed).public_key(KeyPurpose::Transport))
    }

    /// The bytes of a bag of `letters` that ask for some of `requests`.
    fn bag(requests: &[&[u8]], letters: &[(u8, usize)]) -> Vec<u8> {
        let stamp = Stamp::draw(NOW).unwrap();
        let letters: Vec<_> = letters
            .iter()
            .map(|(to, of)| (principal(*to), *of))
            .collect();
        let names = letters
            .iter()
            .map(|(to, of)| stamp.names(to, requests.get(*of).copied().unwrap_or_default()));
        let key = secret(1).signing_key(KeyPurpose::Transport);
        let cover = Cover::sign(&key, stamp, (names.collect(), Vec::new()));
        let requests: Vec<_> = requests.iter().map(|request| request.to_vec()).collect();
        packed(&cover, &requests, &letters).unwrap()
    }

    #[test]
    fn each_member_opens_the_letter_that_is_for_it() {
        let bytes = bag(&[b"both", b"one"], &[(2, 0), (3, 0), (3, 1)]);
        let bag = Bag::decode(&bytes).unwrap();
        let own = secret(1).public_key(KeyPurpose::Transport);
        assert_eq!(bag.signer(), Some(&own));
        let asked: Vec<_> = bag
            .deliveries()
            .map(|letter| {
                let of = [2, 3]
                    .into_iter()
                    .find(|seed| principal(*seed) == *letter.to());
                let opened = Desk::new(&secret(of.unwrap())).open(&letter.letter(), NOW);
                (letter.place(), of, opened.unwrap().request().to_vec())
            })
            .collect();
        assert_eq!(
            asked,
            [
                (0, Some(2), b"both".to_vec()),
                (1, Some(3), b"both".to_vec()),
                (2, Some(3), b"one".to_vec()),
            ]
        );
    }

    #[test]
    fn a_bag_holds_so_much_and_what_it_says() {
        let most = vec![(2, 0); LETTERS];
        assert!(Bag::decode(&bag(&[b"a"], &most)).is_ok());
        let bad = |bytes: &[u8]| Bag::decode(bytes).unwrap_err();
        let more = [&most[..], &[(2, 0)]].concat();
        assert_eq!(bad(&bag(&[b"a"], &more)), BadBag::Malformed, "letters");
        assert_eq!(
            bad(&bag(&[b"a"], &[(2, 1)])),
            BadBag::Malformed,
            "no request"
        );
        let long = vec![0; 3 << 20];
        assert!(Bag::decode(&bag(&[&long], &most[..42])).is_ok());
        assert_eq!(bad(&bag(&[&long], &most[..43])), BadBag::Malformed, "bytes");

        let mut bytes = bag(&[b"a"], &[(2, 0)]);
        bytes.push(0);
        assert_eq!(bad(&bytes), BadBag::Malformed, "more behind it");
        // The first byte of the name of the release, after two lengths.
        bytes[8] ^= 1;
        assert_eq!(bad(&bytes), BadBag::Release);
    }

    #[test]
    fn a_bag_that_was_changed_is_nobodys() {
        let mut bytes = bag(&[b"a"], &[(2, 0)]);
        let covered = usize::try_from(u32::from_le_bytes(bytes[..4].try_into().unwrap())).unwrap();
        bytes[covered] ^= 1;
        assert_eq!(Bag::decode(&bytes).unwrap().signer(), None);
    }

    #[test]
    fn what_became_of_a_letter_roundtrips() {
        let all = [
            Carried::Answered(vec![1, 2]),
            Carried::Unknown,
            Carried::Lost,
        ];
        for (place, carried) in (0..).zip(all) {
            assert_eq!(
                Carried::decode(&carried.encode(place)),
                Ok((place, carried))
            );
        }
        assert!(Carried::decode(&[0, 0, 0, 0, 9]).is_err());
    }
}
