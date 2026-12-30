//! The timers that the apps of an area set, which keys of the area say.
//!
//! What a shard's own apps ask for, it keeps in an outbox beside its keys. For
//! an area it holds nothing but keys: so each timer has one there, with the
//! handler it is for, until it fired. It so goes where the area goes, counts as
//! what the area stores, and is gone when the area is. The keys lie by their
//! moments, so the first of them is the next to fire.
//!
//! A message to an app of the area is one too, due at the moment it was sent:
//! both apps lie on the shard, so it calls the one, and then the handler of the
//! other with what that replied. Nothing brings it to another shard, so nothing
//! has to remember that it came.
//!
//! Applying a command fires none: whoever applies the shard's commands looks
//! for those that are due, removes the key of each and applies its command.
//!
//! An app whose data changes its format has one too while values are left to
//! write again, which no app set: its key names the app, and holds nothing.
//! What it has the shard do sets the next, so the shard does it bit by bit.

use oleaph_codec::Reader;
use oleaph_cow::Id as _;

use crate::across::Deadline;
use crate::command::Command;
use crate::command::app::AppName;
use crate::command::call::Call;
use crate::command::install::Install;
use crate::command::outcall::message::LIFE;
use crate::command::outcall::{OutcallId, Outcalled, Replied, Sent, Unanswered};
use crate::command::txn::WriteBatch;
use crate::group;
use crate::outcome::Abort;
use crate::span::{End, Prefix};
use crate::version::Version;

/// A timer that an app of an area set, a message that one sent another, or what
/// has the shard go on with the data of one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Timer {
    key: Vec<u8>,
    due: Deadline,
    length: usize,
    task: Option<Task>,
}

/// What a timer has the shard do.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Task {
    /// To go on with the data of an app.
    Rewrite(Command),
    /// What an app sent, to itself for later or to another.
    Hand(Letter),
}

/// What an app of an area sent, until its handler is told what became of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Letter {
    area: Prefix,
    id: OutcallId,
    sent: Sent,
}

impl Letter {
    /// The call of its handler, told that it came to `outcalled`.
    fn handed(self, outcalled: &Outcalled) -> Command {
        Command::Call(Call::handed(outcalled, self.sent).within(self.area))
    }

    /// The call of its handler, told that the app it went to replied `reply`.
    #[must_use]
    pub fn answered(self, reply: Replied) -> Command {
        let outcalled = Outcalled::replied(self.id, reply);
        self.handed(&outcalled)
    }
}

impl Timer {
    /// The one of `area` that `key` holds `value` for; `None` where the key is
    /// none of a timer's.
    pub(crate) fn read(area: &Prefix, (key, value): (&[u8], &[u8])) -> Option<Self> {
        let named = area.strip(key)?.strip_prefix(group::TIMERS)?;
        let (due, id) = named.split_first_chunk()?;
        let task = if value.is_empty() {
            let app = std::str::from_utf8(id).ok()?.parse().ok()?;
            let step = Command::Install(Install::Rewriting(app)).under(area);
            step.map(Task::Rewrite)
        } else {
            let id = OutcallId::of(id)?;
            let sent = Sent::decode(&mut Reader::new(value)).ok();
            let area = area.clone();
            sent.map(|sent| Task::Hand(Letter { area, id, sent }))
        };
        Some(Self {
            key: key.to_vec(),
            due: Deadline::from_nanos(u64::from_be_bytes(*due)),
            length: value.len(),
            task,
        })
    }

    /// Whether an area holds a timer under `own`, one of its keys as it knows
    /// them.
    #[must_use]
    pub fn is_under(own: &[u8]) -> bool {
        own.starts_with(group::TIMERS)
    }

    /// The key the shard holds it under, until it fires.
    #[must_use]
    pub fn key(&self) -> &[u8] {
        &self.key
    }

    /// The moment it is due at.
    #[must_use]
    pub const fn due(&self) -> Deadline {
        self.due
    }

    /// How many bytes say what it calls.
    #[must_use]
    pub const fn length(&self) -> usize {
        self.length
    }

    /// What it has the shard do at `now`: the call of its handler, the shard's
    /// own, or to go on with the data of an app. For a message it is the call of
    /// the app that it goes to, and beside it is what to tell the reply; one
    /// that waited too long is not delivered, and its handler told so. `None`
    /// where what the key holds is garbled, as no shard writes it.
    #[must_use]
    pub fn into_command(self, now: Deadline) -> Option<(Command, Option<Letter>)> {
        let letter = match self.task? {
            Task::Rewrite(step) => return Some((step, None)),
            Task::Hand(letter) => letter,
        };
        Some(match Call::messaged(&letter.sent) {
            None => {
                let fired = Outcalled::fired(letter.id);
                (letter.handed(&fired), None)
            }
            Some(_) if self.due.after(LIFE).has_passed(now) => {
                (letter.answered(Err(Unanswered::Expired)), None)
            }
            Some(call) => {
                let call = Command::Call(call.within(letter.area.clone()));
                (call, Some(letter))
            }
        })
    }
}

/// The timers that the apps of an area set.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Timers<'a>(&'a Prefix);

impl<'a> Timers<'a> {
    /// Those of `area`.
    pub(crate) const fn of(area: &'a Prefix) -> Self {
        Self(area)
    }

    /// Where their keys lie.
    pub(crate) fn span(self) -> (Vec<u8>, End) {
        let first = self.0.key(group::TIMERS);
        let end = End::past_prefix(&first);
        (first, end)
    }

    /// `writes`, which also has the shard go on with the data of `app` at `due`.
    pub(crate) fn go_on(self, writes: WriteBatch, (app, due): (&AppName, Deadline)) -> WriteBatch {
        let due = due.nanos().to_be_bytes();
        let own = [group::TIMERS, due.as_slice(), app.as_str().as_bytes()].concat();
        writes.put(self.0.key(&own), [])
    }

    /// The key of the one due at `due` that `id` names.
    fn key(self, due: Deadline, id: OutcallId) -> Vec<u8> {
        let due = due.nanos().to_be_bytes();
        let id = id.key();
        self.0
            .key(&[group::TIMERS, due.as_slice(), id.as_ref()].concat())
    }

    /// `writes`, and the timers and messages `sent` by the call which makes them,
    /// applied at `at` on the shard's clock `now`, each under a key that is not `held`: one that came from
    /// another shard with the area may have the name that this one is to get.
    ///
    /// # Errors
    ///
    /// When `held` cannot tell. The inner error is [`Abort::Full`] when one is
    /// too long to write down, and [`Abort::Unanswerable`] when one is neither.
    pub(crate) fn note<E>(
        self,
        mut writes: WriteBatch,
        ((at, now), sent): ((Version, Deadline), Vec<Sent>),
        mut held: impl FnMut(&[u8]) -> Result<bool, E>,
    ) -> Result<Result<WriteBatch, Abort>, E> {
        let mut index = 0_u32;
        for timer in sent {
            if !timer.outcall().is_for_the_shard() {
                return Ok(Err(Abort::Unanswerable));
            }
            let due = timer.outcall().due().unwrap_or(now);
            let mut key = self.key(due, OutcallId::new(at, index));
            while held(&key)? {
                index = index.saturating_add(1);
                key = self.key(due, OutcallId::new(at, index));
            }
            index = index.saturating_add(1);
            let mut value = Vec::new();
            if timer.encode(&mut value).is_err() {
                return Ok(Err(Abort::Full));
            }
            writes = writes.put(key, value);
        }
        Ok(Ok(writes))
    }
}
