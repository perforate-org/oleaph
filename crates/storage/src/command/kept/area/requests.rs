//! The requests to the web that the apps of an area await answers to, which keys
//! of the area say.
//!
//! Each lies by the moment by which it is to be answered. Whoever the shard
//! takes the answer from, that puts a timer in its place at once, which calls
//! the handler with the answer. One whose moment came first is a timer itself:
//! it calls the handler with that nothing came in time.
//!
//! An area that goes to another shard takes them along, and the answers that
//! did not call their handlers yet. So a request keeps its key, by which a
//! server can tell that it was sent again.

use std::time::Duration;

use oleaph_codec::Reader;
use oleaph_cow::Id as _;

use super::timers::Timers;
use crate::across::Deadline;
use crate::command::outcall::{OutcallId, Outcalled, Request, Sent};
use crate::command::txn::WriteBatch;
use crate::error::Result;
use crate::group;
use crate::span::{End, Prefix};

/// How long a request may take, with all that the shard does to have an answer.
const LASTS: Duration = Duration::from_secs(60);

/// The most that an area may await answers to at once: the shard's members keep
/// asking for each of them.
pub(super) const MOST: usize = 64;

/// A request to the web that an app of an area awaits the answer to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inquiry {
    area: Prefix,
    key: Vec<u8>,
    id: OutcallId,
    sent: Sent,
}

impl Inquiry {
    /// The one of `area` that `key` holds `value` for; `None` where the key is
    /// none of a request's, or the value is garbled, as no shard writes it.
    pub(super) fn read(area: &Prefix, (key, value): (&[u8], &[u8])) -> Option<Self> {
        let named = area.strip(key)?.strip_prefix(group::ASKED)?;
        let (_until, id) = named.split_first_chunk::<8>()?;
        let sent = Sent::decode(&mut Reader::new(value)).ok()?;
        let _request = sent.outcall().request()?;
        Some(Self {
            area: area.clone(),
            key: key.to_vec(),
            id: OutcallId::of(id)?,
            sent,
        })
    }

    /// Whether an area holds a request under `own`, one of its keys as it knows
    /// them.
    #[must_use]
    pub fn is_under(own: &[u8]) -> bool {
        own.starts_with(group::ASKED)
    }

    /// The key the shard holds it under, until it is answered.
    #[must_use]
    pub fn key(&self) -> &[u8] {
        &self.key
    }

    /// Which outcall it is, of the shard where it was asked for.
    #[must_use]
    pub const fn id(&self) -> OutcallId {
        self.id
    }

    /// The request.
    #[must_use]
    pub const fn request(&self) -> Option<&Request> {
        self.sent.outcall().request()
    }

    /// What has the shard call its handler at `now` with `outcalled`, and await
    /// no answer any more.
    ///
    /// # Errors
    ///
    /// When it and the answer are too long to write down.
    pub fn answered(self, outcalled: &Outcalled, now: Deadline) -> Result<WriteBatch> {
        let gone = WriteBatch::new().delete(self.key);
        let mut value = Vec::new();
        self.sent.encode(&mut value)?;
        outcalled.encode(&mut value)?;
        Ok(gone.put(Timers::of(&self.area).key(now, self.id), value))
    }
}

/// The requests that the apps of an area await answers to.
#[derive(Debug, Clone, Copy)]
pub(super) struct Requests<'a>(&'a Prefix);

impl<'a> Requests<'a> {
    /// Those of `area`.
    pub(super) const fn of(area: &'a Prefix) -> Self {
        Self(area)
    }

    /// Where their keys lie.
    pub(super) fn span(self) -> (Vec<u8>, End) {
        let first = self.0.key(group::ASKED);
        let end = End::past_prefix(&first);
        (first, end)
    }

    /// The key of the one asked for at `now` that `id` names.
    pub(super) fn key(self, now: Deadline, id: OutcallId) -> Vec<u8> {
        let until = now.after(LASTS).nanos().to_be_bytes();
        let id = id.key();
        self.0
            .key(&[group::ASKED, until.as_slice(), id.as_ref()].concat())
    }
}
