//! One letter, and the answer to it.

use std::io;
use std::time::Duration;

use oleaph_client::{Introduction, Reply, Request};
use oleaph_codec::{DecodeError, Reader, put_bytes, put_count};
use oleaph_crypto::{
    Chain, KeyPurpose, NodeSecret, Principal, Signature, SigningKey, VerifyingKey,
};
use oleaph_release::Speech;
use oleaph_storage::Deadline;
use sha2::{Digest as _, Sha256};

/// What a client signs begins with, so that its key signs nothing else by it.
const LETTERS: &[u8] = b"oleaph 2027-01 letters";

/// What a member signs begins with.
const ANSWER: &[u8] = b"oleaph 2027-01 answer to a letter";

/// How long a letter may be under way.
const GOOD: Duration = Duration::from_secs(120);

/// How far the clock of a client may be ahead of a member's.
const AHEAD: Duration = Duration::from_secs(60);

/// What tells a letter from all others, by what it asks and of whom.
pub(crate) type Name = [u8; 32];

/// What the letters that are signed together share.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Cover {
    /// What the letters are written in, by its name.
    spoken: &'static str,
    key: VerifyingKey,
    /// Drawn for them, so that no answer to others is one to these.
    drawn: [u8; 16],
    until: Deadline,
    /// The client's word on whom it speaks for, if it gives it.
    introduction: Vec<u8>,
    /// The names of them all.
    names: Vec<Name>,
    signature: Signature,
}

/// What a name is made of, but for the letter.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Stamp {
    drawn: [u8; 16],
    until: Deadline,
}

impl Stamp {
    /// One for letters that are sent at `now`.
    ///
    /// # Errors
    ///
    /// When the system has no randomness.
    pub(crate) fn draw(now: Deadline) -> io::Result<Self> {
        let mut drawn = [0; 16];
        getrandom::fill(&mut drawn).map_err(io::Error::other)?;
        let until = now.after(GOOD);
        Ok(Self { drawn, until })
    }

    /// The name of the letter that asks `request` of the holder of the key of
    /// `to`.
    pub(crate) fn names(&self, to: &Principal, request: &[u8]) -> Name {
        let mut name = Sha256::new();
        name.update(self.drawn);
        name.update(self.until.nanos().to_le_bytes());
        name.update([u8::try_from(to.as_bytes().len()).unwrap_or(u8::MAX)]);
        name.update(to.as_bytes());
        name.update(request);
        name.finalize().into()
    }
}

/// What a client signs: that it wrote the letters `names` in what is `spoken`,
/// and the word `introduction` with them.
fn statement(spoken: &str, introduction: &[u8], names: &[Name]) -> Vec<u8> {
    let word: [u8; 32] = Sha256::digest(introduction).into();
    [LETTERS, spoken.as_bytes(), &word, names.as_flattened()].concat()
}

/// What a member signs: that it answers `told` to the letter `name`.
fn answering(name: &Name, told: &[u8]) -> Vec<u8> {
    [ANSWER, name, told].concat()
}

impl Cover {
    /// That of the letters `names`, stamped with `stamp`, which `key` signs.
    pub(crate) fn sign(
        key: &SigningKey,
        stamp: Stamp,
        (names, introduction): (Vec<Name>, Vec<u8>),
    ) -> Self {
        let spoken = Speech::Clients.best();
        let signature = key.sign(&statement(spoken, &introduction, &names));
        Self {
            spoken,
            key: key.verifying_key(),
            drawn: stamp.drawn,
            until: stamp.until,
            introduction,
            names,
            signature,
        }
    }

    /// The key that signed it, if the one that it names did.
    pub(crate) fn signer(&self) -> Option<&VerifyingKey> {
        let signed = statement(self.spoken, &self.introduction, &self.names);
        let is_signed = self.key.verify(&signed, &self.signature);
        is_signed.then_some(&self.key)
    }

    /// The letter under it that asks `request` of `to`, if there is one, and
    /// whoever it is from signed it.
    fn open(self, to: &Principal, request: &[u8]) -> Option<Opened> {
        let stamp = Stamp {
            drawn: self.drawn,
            until: self.until,
        };
        let name = stamp.names(to, request);
        if !self.names.contains(&name) {
            return None;
        }
        let key = self.signer()?.clone();
        Some(Opened {
            name,
            key,
            until: self.until,
            introduction: self.introduction,
            request: request.to_vec(),
        })
    }

    /// Begins with what it is written in, which any release reads if it reads
    /// no more.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_bytes(out, self.spoken.as_bytes())?;
        self.key.encode(out)?;
        out.extend(self.drawn);
        out.extend(self.until.nanos().to_le_bytes());
        put_bytes(out, &self.introduction)?;
        put_count(out, self.names.len())?;
        out.extend(self.names.as_flattened());
        self.signature.encode(out)
    }

    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, Unread> {
        let spoken = Speech::Clients.known(reader.bytes()?);
        let spoken = spoken.ok_or(Unread::Release)?;
        let key = VerifyingKey::decode(reader)?;
        let drawn = reader.take(16)?;
        let drawn = drawn.try_into().map_err(|_| DecodeError::Invalid)?;
        let until = Deadline::from_nanos(reader.read()?);
        let introduction = reader.bytes()?.to_vec();
        let count = usize::try_from(reader.read::<u32>()?).map_err(|_| DecodeError::Invalid)?;
        let length = count.checked_mul(32).ok_or(DecodeError::Invalid)?;
        let (names, _none) = reader.take(length)?.as_chunks();
        let names = names.to_vec();
        Ok(Self {
            spoken,
            key,
            drawn,
            until,
            introduction,
            names,
            signature: Signature::decode(reader)?,
        })
    }
}

/// Why a cover does not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unread {
    /// It is written in what this release does not speak.
    Release,
    /// It is none.
    Malformed,
}

impl From<DecodeError> for Unread {
    fn from(_: DecodeError) -> Self {
        Self::Malformed
    }
}

/// Why a member answers nothing to a letter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Refused {
    /// They are of releases that do not talk to one another.
    #[error("the client is of another release than the node")]
    Release,
    /// It does not let the client's key in.
    #[error("the node does not know the client's key")]
    Stranger,
    /// It was under way for too long, or its time is wrong.
    #[error("the letter is too old, or from the future: is a clock wrong?")]
    Late,
    /// The member is to be told whom the client speaks for.
    #[error("the client does not say whom it speaks for")]
    Unintroduced,
}

impl Refused {
    const fn tag(self) -> u8 {
        match self {
            Self::Release => 1,
            Self::Stranger => 2,
            Self::Late => 3,
            Self::Unintroduced => 4,
        }
    }

    const fn of(tag: u8) -> Option<Self> {
        match tag {
            1 => Some(Self::Release),
            2 => Some(Self::Stranger),
            3 => Some(Self::Late),
            4 => Some(Self::Unintroduced),
            _ => None,
        }
    }
}

/// The tag of an answer that is a reply, in the place of a refusal's.
const REPLY: u8 = 0;

/// Opens the letters to one member, and signs its answers.
#[derive(Debug)]
pub struct Desk {
    key: SigningKey,
    principal: Principal,
}

/// A letter opened.
#[derive(Debug)]
pub struct Opened {
    name: Name,
    key: VerifyingKey,
    /// Until when it is good.
    until: Deadline,
    introduction: Vec<u8>,
    request: Vec<u8>,
}

impl Desk {
    /// That of the node that holds `secret`, which others know by its
    /// transport key.
    #[must_use]
    pub fn new(secret: &NodeSecret) -> Self {
        let key = secret.signing_key(KeyPurpose::Transport);
        let principal = Principal::of(&key.verifying_key());
        Self { key, principal }
    }

    /// Opens `letter` at `now`.
    ///
    /// # Errors
    ///
    /// What is answered to one that is not for this member to read, or nothing,
    /// if nobody signed it.
    pub fn open(&self, letter: &[u8], now: Deadline) -> Result<Opened, Vec<u8>> {
        let mut reader = Reader::new(letter);
        let cover = Cover::decode(&mut reader);
        let request = reader.rest();
        let cover = match cover {
            Ok(cover) => cover,
            // No name is read of another release's.
            Err(Unread::Release) => return Err(self.answer(&[0; 32], &[Refused::Release.tag()])),
            Err(Unread::Malformed) => return Err(Vec::new()),
        };
        let opened = cover.open(&self.principal, request).ok_or_else(Vec::new)?;
        if opened.is_timely(now) {
            Ok(opened)
        } else {
            Err(self.refuse(&opened, Refused::Late))
        }
    }

    /// The answer `reply`, as [`Reply::encode`] has it, to `letter`.
    #[must_use]
    pub fn reply(&self, letter: &Opened, reply: &[u8]) -> Vec<u8> {
        self.answer(&letter.name, &[&[REPLY], reply].concat())
    }

    /// The answer that `letter` is `refused`.
    #[must_use]
    pub fn refuse(&self, letter: &Opened, refused: Refused) -> Vec<u8> {
        self.answer(&letter.name, &[refused.tag()])
    }

    fn answer(&self, name: &Name, told: &[u8]) -> Vec<u8> {
        let signature = self.key.sign(&answering(name, told));
        let mut answer = Vec::new();
        // Written to memory, which does not fail.
        let _written = signature.encode(&mut answer);
        answer.extend(told);
        answer
    }
}

impl Opened {
    /// Whether it is good at `now`.
    fn is_timely(&self, now: Deadline) -> bool {
        self.until > now && self.until <= now.after(GOOD).after(AHEAD)
    }

    /// The key of whoever wrote it.
    #[must_use]
    pub const fn key(&self) -> &VerifyingKey {
        &self.key
    }

    /// Whom they showed they speak for, if they did.
    #[must_use]
    pub fn chain(&self) -> Option<Chain> {
        let mut reader = Reader::new(&self.introduction);
        Introduction::decode(&mut reader).ok()?.of(&self.key)
    }

    /// What they ask, as [`Request::encode`] has it.
    #[must_use]
    pub fn request(&self) -> &[u8] {
        &self.request
    }

    /// The same, read.
    ///
    /// # Errors
    ///
    /// When it is no request.
    pub fn asked(&self) -> Result<Request, DecodeError> {
        Request::decode(&self.request)
    }
}

/// What the holder of `key` answered to the letter `name` with `answer`:
/// `None` if that is not what they signed.
pub(crate) fn answered(
    key: &VerifyingKey,
    name: &Name,
    answer: &[u8],
) -> Option<Result<Reply, Refused>> {
    let mut reader = Reader::new(answer);
    let signature = Signature::decode(&mut reader).ok()?;
    let told = reader.rest();
    let (&tag, reply) = told.split_first()?;
    let refused = Refused::of(tag);
    // One of another release does not read names.
    let name = if refused == Some(Refused::Release) {
        &[0; 32]
    } else {
        name
    };
    if !key.verify(&answering(name, told), &signature) {
        return None;
    }
    match refused {
        Some(refused) => Some(Err(refused)),
        None if tag == REPLY => Some(Ok(Reply::decode(reply).ok()?)),
        None => None,
    }
}

#[cfg(test)]
mod tests {
    use oleaph_client::{Reply, Request};
    use oleaph_crypto::{KeyPurpose, NodeSecret, Principal};
    use oleaph_storage::Deadline;

    use super::{AHEAD, Cover, Desk, GOOD, Refused, Stamp, answered};

    const NOW: Deadline = Deadline::from_millis(1_800_000_000_000);

    fn secret(seed: u8) -> NodeSecret {
        NodeSecret::from_seed([seed; 32])
    }

    fn principal(seed: u8) -> Principal {
        Principal::of(&secret(seed).public_key(KeyPurpose::Transport))
    }

    /// The letter in which the client 1 asks for the map of each of `to`, sent at
    /// `NOW`, its name for the first, and the bytes before the request.
    fn letter(to: &[u8]) -> (Vec<u8>, [u8; 32], usize) {
        let request = Request::Map.encode().unwrap();
        let stamp = Stamp::draw(NOW).unwrap();
        let names: Vec<_> = to
            .iter()
            .map(|to| stamp.names(&principal(*to), &request))
            .collect();
        let first = names[0];
        let key = secret(1).signing_key(KeyPurpose::Transport);
        let cover = Cover::sign(&key, stamp, (names, Vec::new()));
        let mut bytes = Vec::new();
        cover.encode(&mut bytes).unwrap();
        let covered = bytes.len();
        bytes.extend(request);
        (bytes, first, covered)
    }

    #[test]
    fn a_member_answers_what_it_was_asked_and_no_one_else_can() {
        let (letter, name, _) = letter(&[2, 3]);
        let desk = Desk::new(&secret(2));
        let opened = desk.open(&letter, NOW).unwrap();
        assert_eq!(opened.key(), &secret(1).public_key(KeyPurpose::Transport));
        assert!(matches!(opened.asked(), Ok(Request::Map)));
        assert!(opened.chain().is_none(), "nobody was named");
        assert!(Desk::new(&secret(3)).open(&letter, NOW).is_ok(), "both");
        assert_eq!(
            Desk::new(&secret(4)).open(&letter, NOW).unwrap_err(),
            Vec::<u8>::new()
        );

        let reply = Reply::NoReplica.encode().unwrap();
        let answer = desk.reply(&opened, &reply);
        let [two, three] = [2, 3].map(|seed| secret(seed).public_key(KeyPurpose::Transport));
        assert!(matches!(
            answered(&two, &name, &answer),
            Some(Ok(Reply::NoReplica))
        ));
        assert!(answered(&three, &name, &answer).is_none(), "another's");
        assert!(
            answered(&two, &[1; 32], &answer).is_none(),
            "another letter"
        );
        let mut changed = answer;
        *changed.last_mut().unwrap() ^= 1;
        assert!(answered(&two, &name, &changed).is_none(), "changed");
    }

    //= docs/bft.md#over-https
    //# The node in between can change neither what is asked nor what is answered.
    #[test]
    fn a_letter_that_was_changed_is_not_opened() {
        let (letter, _, covered) = letter(&[2]);
        let desk = Desk::new(&secret(2));
        for at in [covered.checked_sub(1).unwrap(), covered] {
            let mut changed = letter.clone();
            changed[at] ^= 1;
            assert_eq!(
                desk.open(&changed, NOW).unwrap_err(),
                Vec::<u8>::new(),
                "byte {at}"
            );
        }
    }

    #[test]
    fn a_letter_is_good_for_a_while() {
        let (letter, name, _) = letter(&[2]);
        let desk = Desk::new(&secret(2));
        let key = secret(2).public_key(KeyPurpose::Transport);
        assert!(desk.open(&letter, NOW).is_ok());
        let late = desk.open(&letter, NOW.after(GOOD)).unwrap_err();
        assert_eq!(
            answered(&key, &name, &late).unwrap().unwrap_err(),
            Refused::Late
        );
        let early = Deadline::from_nanos(
            NOW.nanos()
                .checked_sub(AHEAD.as_nanos().try_into().unwrap())
                .unwrap(),
        );
        assert!(desk.open(&letter, early).is_ok(), "a clock that is ahead");
        let early = Deadline::from_nanos(early.nanos().checked_sub(1).unwrap());
        assert!(desk.open(&letter, early).is_err());
    }

    #[test]
    fn one_of_another_release_is_told_so() {
        let (mut letter, name, _) = letter(&[2]);
        // The first byte after the length of the release's name.
        letter[4] ^= 1;
        let answer = Desk::new(&secret(2)).open(&letter, NOW).unwrap_err();
        let key = secret(2).public_key(KeyPurpose::Transport);
        let told = answered(&key, &name, &answer).unwrap();
        assert_eq!(told.unwrap_err(), Refused::Release);
    }

    #[test]
    fn refusals_are_told_apart() {
        let all = [
            Refused::Release,
            Refused::Stranger,
            Refused::Late,
            Refused::Unintroduced,
        ];
        for refused in all {
            assert_eq!(Refused::of(refused.tag()), Some(refused));
        }
        assert_eq!(Refused::of(super::REPLY), None);
    }
}
