//! HTTP requests that a call sends and awaits itself.
//!
//! A call that comes to one whose answer it does not carry stops: it did
//! nothing yet, and says what it [wants](Wanted). Whoever made the call sends
//! that, adds the answer to the call ([`Answers`]), and makes it again. It runs
//! from its beginning, draws the same and reads the same clock, so that it
//! asks for the same, and finds the answer there.
//!
//! Only whoever sends them gives a call [`Answers`], empty at first. A call
//! that has none fails where it would await one.

use oleaph_codec::{DecodeError, Reader};

use super::{Fetched, Request, put_fetched, read_fetched};
use crate::across::Deadline;
use crate::command::install::Destinations;
use crate::error::{Error, Result};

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
        let hex = hasher.finalize().to_hex();
        hex.chars().take(32).collect()
    }
}

/// The requests a call stopped at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wanted {
    requests: Vec<(Want, Request)>,
    draws: [u8; 32],
    at: Deadline,
    burned: u64,
    places: Destinations,
}

impl Wanted {
    /// The most requests a call sends and awaits.
    pub const MOST: usize = 16;

    /// `requests`, in the order the call asked for them.
    #[must_use]
    pub const fn new(requests: Vec<(Want, Request)>) -> Self {
        Self {
            requests,
            draws: [0; 32],
            at: Deadline::ZERO,
            burned: 0,
            places: Destinations::NONE,
        }
    }

    /// The same, of a call that ran at `at`, [draws](crate::Call::draws)
    /// `draws` and burned `burned`.
    pub(crate) fn of(self, (draws, at): ([u8; 32], Deadline), burned: u64) -> Self {
        Self {
            draws,
            at,
            burned,
            ..self
        }
    }

    /// The same, of an app that may call out to `places`.
    #[must_use]
    pub fn to(self, places: Destinations) -> Self {
        Self { places, ..self }
    }

    /// Where the app may call out to.
    #[must_use]
    pub const fn places(&self) -> &Destinations {
        &self.places
    }

    /// The fuel the call burned.
    #[must_use]
    pub const fn burned(&self) -> u64 {
        self.burned
    }

    /// The requests, each with what tells it apart and what it is called by.
    #[must_use]
    pub fn requests(&self) -> impl ExactSizeIterator<Item = (Want, String, &Request)> {
        let requests = self.requests.iter();
        requests.map(|(want, request)| (*want, want.name(self.draws), request))
    }

    /// When the call ran, which it is to be told again.
    #[must_use]
    pub const fn at(&self) -> Deadline {
        self.at
    }

    /// Whether none of them does more than read: those may be sent for
    /// nothing.
    #[must_use]
    pub fn only_reads(&self) -> bool {
        let mut requests = self.requests.iter();
        requests.all(|(_, request)| request.method().only_reads())
    }

    /// Appends `draws | at | burned u64 | places | count u32 | (nth u32 | request)*`.
    ///
    /// # Errors
    ///
    /// When a part is too long.
    pub fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        out.extend_from_slice(&self.draws);
        self.at.encode(out);
        out.extend_from_slice(&self.burned.to_le_bytes());
        self.places.encode(out)?;
        let count = u32::try_from(self.requests.len()).map_err(|_| Error::BatchTooLarge)?;
        out.extend_from_slice(&count.to_le_bytes());
        for (want, request) in &self.requests {
            out.extend_from_slice(&want.nth.to_le_bytes());
            request.encode(out)?;
        }
        Ok(())
    }

    /// Reads what [`Wanted::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it does not decode.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let draws = reader.read()?;
        let at = Deadline::decode(reader)?;
        let burned = reader.read()?;
        let places = Destinations::decode(reader)?;
        let mut requests = Vec::new();
        for _ in 0..reader.read::<u32>()? {
            let nth = reader.read()?;
            let request = Request::decode(reader)?;
            let want = Want::of(&request, nth).map_err(|_| DecodeError::Invalid)?;
            requests.push((want, request));
        }
        Ok(Self::new(requests).of((draws, at), burned).to(places))
    }
}

/// The answers a call carries to the requests it sent, and when it was first
/// run, once it sent any.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Answers {
    began: Option<Deadline>,
    /// The fuel that the runs before this one burned.
    burned: u64,
    heard: Vec<(Want, Deadline, Fetched)>,
}

impl Answers {
    /// The moment the call was first run at, which it draws by and its clock
    /// begins at, if it ran before.
    #[must_use]
    pub const fn began(&self) -> Option<Deadline> {
        self.began
    }

    /// The fuel that the runs before this one burned: all together burn no
    /// more than one may.
    #[must_use]
    pub const fn burned(&self) -> u64 {
        self.burned
    }

    /// The same, of a call that ran and wants `wanted`.
    #[must_use]
    pub fn after(mut self, wanted: &Wanted) -> Self {
        let _began = self.began.get_or_insert(wanted.at);
        self.burned = self.burned.saturating_add(wanted.burned);
        self
    }

    /// Adds `fetched`, the answer to `want`, which came at `at`.
    pub fn hear(&mut self, want: Want, at: Deadline, fetched: Fetched) {
        self.heard.push((want, at, fetched));
    }

    /// The answer to `want`, and when it came.
    #[must_use]
    pub fn to(&self, want: Want) -> Option<(Deadline, &Fetched)> {
        let found = self.heard.iter().find(|(asked, _, _)| *asked == want);
        found.map(|(_, at, fetched)| (*at, fetched))
    }

    /// How many there are.
    #[must_use]
    pub const fn count(&self) -> usize {
        self.heard.len()
    }

    /// Appends `0` for a call that has none, or `1`, then `0` or `1 | began`,
    /// then `burned u64 | count u32 | (digest | nth u32 | at | fetched)*`.
    pub(crate) fn put(answers: Option<&Self>, out: &mut Vec<u8>) -> Result<()> {
        let Some(told) = answers else {
            out.push(0);
            return Ok(());
        };
        out.push(1);
        out.push(u8::from(told.began.is_some()));
        if let Some(began) = told.began {
            began.encode(out);
        }
        out.extend_from_slice(&told.burned.to_le_bytes());
        let count = u32::try_from(told.heard.len()).map_err(|_| Error::BatchTooLarge)?;
        out.extend_from_slice(&count.to_le_bytes());
        for (want, at, fetched) in &told.heard {
            out.extend_from_slice(&want.digest);
            out.extend_from_slice(&want.nth.to_le_bytes());
            at.encode(out);
            put_fetched(out, fetched.as_ref().map_err(|why| *why))?;
        }
        Ok(())
    }

    /// Reads what [`Answers::put`] wrote off the front of `reader`.
    pub(crate) fn read(reader: &mut Reader<'_>) -> Result<Option<Self>, DecodeError> {
        if !is_there(reader)? {
            return Ok(None);
        }
        let began = is_there(reader)?
            .then(|| Deadline::decode(reader))
            .transpose()?;
        let burned = reader.read()?;
        let mut heard = Vec::new();
        for _ in 0..reader.read::<u32>()? {
            let want = Want {
                digest: reader.read()?,
                nth: reader.read()?,
            };
            let at = Deadline::decode(reader)?;
            let tag = reader.read()?;
            heard.push((want, at, read_fetched(tag, reader)?));
        }
        Ok(Some(Self {
            began,
            burned,
            heard,
        }))
    }
}

/// Whether what may be next in `reader` is there.
fn is_there(reader: &mut Reader<'_>) -> Result<bool, DecodeError> {
    match reader.read::<u8>()? {
        0 => Ok(false),
        1 => Ok(true),
        other => Err(DecodeError::Tag(other)),
    }
}
