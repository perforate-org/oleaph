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

use std::collections::BTreeMap;

use oleaph_codec::{DecodeError, Reader};

use super::addressee::Addressee;
use super::{Fetched, Outcalled, Request, put_fetched, read_fetched};
use crate::across::Deadline;
use crate::command::body::Chance;
use crate::error::{Error, Result};

/// What a call fails with that awaits the answer to an HTTP request where
/// nobody sends it.
pub const UNSENT: &[u8] = b"ERR an app cannot await the answer to an HTTP request here. In a \
    cft space it can only as it answers a request: call out with NewReply \
    instead, or db.callOut in JavaScript";

/// What tells apart the requests of a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Want {
    digest: [u8; 32],
    nth: u32,
}

impl Want {
    /// That of `request`, before which the call asked `nth` times for the same.
    pub(crate) fn of(request: &Request, nth: u32) -> Result<Self> {
        let mut bytes = Vec::new();
        request.encode(&mut bytes)?;
        let digest = blake3::hash(&bytes).into();
        Ok(Self { digest, nth })
    }

    /// What the request is called by when it is sent, for a call that
    /// `draws` this: the same however often it is sent.
    fn name(&self, draws: [u8; 32]) -> String {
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
    chance: Chance,
    at: Deadline,
    burned: u64,
}

impl Wanted {
    /// The most requests a call sends and awaits.
    pub const MOST: usize = 16;

    /// `requests`, in the order the call asked for them.
    pub(crate) const fn new(requests: Vec<(Want, Request)>) -> Self {
        Self {
            requests,
            draws: [0; 32],
            chance: Chance::Missing,
            at: Deadline::ZERO,
            burned: 0,
        }
    }

    /// The same, of a call that ran at `at`, [draws](crate::Call::draws)
    /// `draws`, and more of `chance`, and burned `burned`.
    pub(crate) fn of(self, (draws, chance, at): ([u8; 32], Chance, Deadline), burned: u64) -> Self {
        Self {
            draws,
            chance,
            at,
            burned,
            ..self
        }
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

    /// Whether none of them does more than read: those may be sent for
    /// nothing.
    #[must_use]
    pub fn only_reads(&self) -> bool {
        let mut requests = self.requests.iter();
        requests.all(|(_, request)| request.only_reads())
    }

    /// Whether one of them is for a model.
    #[must_use]
    pub fn asks_models(&self) -> bool {
        let mut requests = self.requests.iter();
        requests.any(|(_, request)| request.addressee() == Addressee::Model)
    }

    /// Appends `draws | chance | at | burned u64 | count u32 | (nth u32 | request)*`.
    ///
    /// # Errors
    ///
    /// When a part is too long.
    pub fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        out.extend_from_slice(&self.draws);
        self.chance.encode(out);
        self.at.encode(out);
        out.extend_from_slice(&self.burned.to_le_bytes());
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
        let chance = Chance::decode(reader)?;
        let at = Deadline::decode(reader)?;
        let burned = reader.read()?;
        let mut requests = Vec::new();
        for _ in 0..reader.read::<u32>()? {
            let nth = reader.read()?;
            let request = Request::decode(reader)?;
            let want = Want::of(&request, nth).map_err(|_| DecodeError::Invalid)?;
            requests.push((want, request));
        }
        Ok(Self::new(requests).of((draws, chance, at), burned))
    }
}

/// The answers a call carries to the requests it sent, when it was first
/// run, once it sent any, and what all its runs draw of.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Answers {
    began: Option<Deadline>,
    /// The fuel that the runs before this one burned.
    burned: u64,
    heard: Vec<(Want, Deadline, Fetched)>,
    chance: Option<Chance>,
}

impl Answers {
    /// What the runs of the call draw of, if that was chosen for them.
    pub(crate) const fn chance(&self) -> Option<Chance> {
        self.chance
    }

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

    /// The same, of a call that ran and wants `wanted`, unless that is more
    /// than [a call may have](Wanted::MOST). It draws of the same from then on.
    #[must_use]
    pub fn after(mut self, wanted: &Wanted) -> Option<Self> {
        let all = self.heard.len().saturating_add(wanted.requests().len());
        if all > Wanted::MOST {
            return None;
        }
        let _began = self.began.get_or_insert(wanted.at);
        // Where there was nothing to draw of, it drew nothing yet.
        if self.chance.is_none() && wanted.chance != Chance::Missing {
            self.chance = Some(wanted.chance);
        }
        self.burned = self.burned.saturating_add(wanted.burned);
        Some(self)
    }

    /// The answer to `want`, and when it came.
    pub(crate) fn to(&self, want: Want) -> Option<(Deadline, &Fetched)> {
        let found = self.heard.iter().find(|(asked, _, _)| *asked == want);
        found.map(|(_, at, fetched)| (*at, fetched))
    }

    /// Appends `0` for a call that has none, or `1`, then `0` or `1 | began`,
    /// then `burned u64`, then `0` or `1 | chance`,
    /// then `count u32 | (digest | nth u32 | at | fetched)*`.
    ///
    /// # Errors
    ///
    /// When one is too long for its prefix.
    pub fn put(answers: Option<&Self>, out: &mut Vec<u8>) -> Result<()> {
        let Some(told) = answers else {
            out.push(0);
            return Ok(());
        };
        out.push(1);
        put_any(told.began, Deadline::encode, out);
        out.extend_from_slice(&told.burned.to_le_bytes());
        put_any(told.chance, |chance, to| chance.encode(to), out);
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
    ///
    /// # Errors
    ///
    /// When the input is none.
    pub fn read(reader: &mut Reader<'_>) -> Result<Option<Self>, DecodeError> {
        if !is_there(reader)? {
            return Ok(None);
        }
        let began = is_there(reader)?
            .then(|| Deadline::decode(reader))
            .transpose()?;
        let burned = reader.read()?;
        let chance = is_there(reader)?
            .then(|| Chance::decode(reader))
            .transpose()?;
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
            chance,
        }))
    }
}

/// None yet, of a call whose runs all draw of this, which whoever sends its
/// requests alone knows.
impl From<Chance> for Answers {
    fn from(chance: Chance) -> Self {
        Self {
            chance: Some(chance),
            ..Self::default()
        }
    }
}

/// Adds answers, each with what it is to and when it came.
impl Extend<(Want, Deadline, Fetched)> for Answers {
    fn extend<I: IntoIterator<Item = (Want, Deadline, Fetched)>>(&mut self, iter: I) {
        self.heard.extend(iter);
    }
}

/// The same, as a shard counts its members' answers: what is no answer to an HTTP
/// request is left out.
impl Extend<(Want, Deadline, Outcalled)> for Answers {
    fn extend<I: IntoIterator<Item = (Want, Deadline, Outcalled)>>(&mut self, iter: I) {
        let heard = iter.into_iter().filter_map(|(want, at, outcalled)| {
            let fetched = outcalled.into_fetched()?;
            Some((want, at, fetched))
        });
        self.heard.extend(heard);
    }
}

/// The requests that one run of a call makes, as it makes them.
#[derive(Debug, Default)]
pub struct Asking {
    /// What the call carries.
    answers: Option<Answers>,
    /// How often each request was asked for.
    times: BTreeMap<Want, u32>,
    wanted: Vec<(Want, Request)>,
}

impl Asking {
    /// None yet, of a call that carries `answers`.
    #[must_use]
    pub fn new(answers: Option<Answers>) -> Self {
        Self {
            answers,
            ..Self::default()
        }
    }

    /// The answer to `request`, and when it came, or `None` when the call is
    /// to be made again with it.
    ///
    /// # Errors
    ///
    /// When the request is too large to write down.
    pub fn ask(&mut self, request: Request) -> Result<Option<(Deadline, Fetched)>> {
        let times = self.times.entry(Want::of(&request, 0)?).or_default();
        let want = Want::of(&request, *times)?;
        *times = times.saturating_add(1);
        let answer = self.answers.as_ref().and_then(|answers| answers.to(want));
        if let Some((at, fetched)) = answer {
            return Ok(Some((at, fetched.clone())));
        }
        self.wanted.push((want, request));
        Ok(None)
    }

    /// Those whose answers the call does not carry, if there are any.
    pub fn wanted(&mut self) -> Option<Wanted> {
        let wanted = std::mem::take(&mut self.wanted);
        (!wanted.is_empty()).then(|| Wanted::new(wanted))
    }
}

/// Appends `0` for none, or `1` and what `encode` appends of `any`.
fn put_any<T>(any: Option<T>, encode: impl FnOnce(T, &mut Vec<u8>), out: &mut Vec<u8>) {
    out.push(u8::from(any.is_some()));
    if let Some(there) = any {
        encode(there, out);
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
