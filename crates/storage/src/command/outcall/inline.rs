//! HTTP requests that a call sends and awaits itself.
//!
//! A call that asks for one whose answer it does not carry stops: it did
//! nothing yet, and says what it [wants](Wanted). Whoever made the call sends
//! that, adds the answer to the call ([`Heard`]), and makes it again. It runs
//! from its beginning, draws the same and reads the same clock, so that it
//! asks for the same, and finds the answer there.

use oleaph_codec::{DecodeError, Reader};

use super::{Fetched, Request, put_fetched, read_fetched};
use crate::across::Deadline;
use crate::error::{Error, Result};

/// What begins the reply of a call that wants requests sent.
const WANTS: &[u8] = b"\0oleaph wants\0";

/// What tells apart the requests of a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Want {
    digest: [u8; 32],
    nth: u32,
}

impl Want {
    /// That of `request`, before which the call asked `nth` times for the same.
    ///
    /// # Errors
    ///
    /// When it is too large to write down.
    pub fn of(request: &Request, nth: u32) -> Result<Self> {
        let mut bytes = Vec::new();
        request.encode(&mut bytes)?;
        let digest = blake3::hash(&bytes).into();
        Ok(Self { digest, nth })
    }

    /// What the request is called by when it is sent, for a call that
    /// `draws` this: the same however often it is sent.
    #[must_use]
    pub fn name(&self, draws: [u8; 32]) -> String {
        let mut hasher = blake3::Hasher::new_keyed(&draws);
        let _hashed = hasher.update(&self.digest).update(&self.nth.to_le_bytes());
        hasher.finalize().to_hex().as_str()[..32].to_owned()
    }
}

/// The requests a call stopped at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wanted(Vec<(Want, Request)>);

impl Wanted {
    /// `requests`, in the order the call asked for them.
    #[must_use]
    pub const fn new(requests: Vec<(Want, Request)>) -> Self {
        Self(requests)
    }

    /// The requests, and what tells each apart.
    #[must_use]
    pub fn into_requests(self) -> Vec<(Want, Request)> {
        self.0
    }

    /// The reply of the call that wants them.
    ///
    /// # Errors
    ///
    /// When a part is too long.
    pub fn reply(&self) -> Result<Vec<u8>> {
        let mut out = WANTS.to_vec();
        let count = u32::try_from(self.0.len()).map_err(|_| Error::BatchTooLarge)?;
        out.extend_from_slice(&count.to_le_bytes());
        for (want, request) in &self.0 {
            out.extend_from_slice(&want.nth.to_le_bytes());
            request.encode(&mut out)?;
        }
        Ok(out)
    }

    /// What the call that replied `reply` wants, if that is why it stopped.
    #[must_use]
    pub fn of(reply: &[u8]) -> Option<Self> {
        let rest = reply.strip_prefix(WANTS)?;
        let mut reader = Reader::new(rest);
        let mut wanted = Vec::new();
        for _ in 0..reader.read::<u32>().ok()? {
            let nth = reader.read().ok()?;
            let request = Request::decode(&mut reader).ok()?;
            wanted.push((Want::of(&request, nth).ok()?, request));
        }
        Some(Self(wanted))
    }
}

/// The answers a call carries, and when it was first made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heard {
    since: Deadline,
    answers: Vec<(Want, Deadline, Fetched)>,
}

impl Heard {
    /// Nothing yet, of a call first made at `since`.
    #[must_use]
    pub const fn since(since: Deadline) -> Self {
        Self {
            since,
            answers: Vec::new(),
        }
    }

    /// The moment the call was first made at, which it draws by and its clock
    /// begins at.
    #[must_use]
    pub const fn began(&self) -> Deadline {
        self.since
    }

    /// Adds `fetched`, the answer to `want`, which came at `at`.
    pub fn hear(&mut self, want: Want, at: Deadline, fetched: Fetched) {
        self.answers.push((want, at, fetched));
    }

    /// The answer to `want`, and when it came.
    #[must_use]
    pub fn answer(&self, want: Want) -> Option<(Deadline, &Fetched)> {
        let found = self.answers.iter().find(|(heard, _, _)| *heard == want);
        found.map(|(_, at, fetched)| (*at, fetched))
    }

    /// How many answers it holds.
    #[must_use]
    pub fn count(&self) -> usize {
        self.answers.len()
    }

    /// Appends `0`, or `1 | since | count u32 | (digest | nth u32 | at |
    /// fetched)*`.
    pub(crate) fn put(heard: Option<&Self>, out: &mut Vec<u8>) -> Result<()> {
        let Some(heard) = heard else {
            out.push(0);
            return Ok(());
        };
        out.push(1);
        heard.since.encode(out);
        let count = u32::try_from(heard.answers.len()).map_err(|_| Error::BatchTooLarge)?;
        out.extend_from_slice(&count.to_le_bytes());
        for (want, at, fetched) in &heard.answers {
            out.extend_from_slice(&want.digest);
            out.extend_from_slice(&want.nth.to_le_bytes());
            at.encode(out);
            put_fetched(out, fetched.as_ref().map_err(|unanswered| *unanswered))?;
        }
        Ok(())
    }

    /// Reads what [`Heard::put`] wrote off the front of `reader`.
    pub(crate) fn read(reader: &mut Reader<'_>) -> Result<Option<Self>, DecodeError> {
        match reader.read::<u8>()? {
            0 => return Ok(None),
            1 => {}
            other => return Err(DecodeError::Tag(other)),
        }
        let mut heard = Self::since(Deadline::decode(reader)?);
        for _ in 0..reader.read::<u32>()? {
            let want = Want {
                digest: reader.read()?,
                nth: reader.read()?,
            };
            let at = Deadline::decode(reader)?;
            let tag = reader.read()?;
            heard.answers.push((want, at, read_fetched(tag, reader)?));
        }
        Ok(Some(heard))
    }
}
