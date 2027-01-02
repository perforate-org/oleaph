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
//! The answer to a request to the web is one as well, once the shard has it, and
//! so is the request itself when the time to answer it is over
//! ([`Inquiry`](super::requests::Inquiry)). A [mail](super::mails) to a daemon has
//! one that gives it up.
//!
//! An app whose data changes its format has one too while values are left to
//! write again, which no app set: its key names the app, and holds nothing.
//! What it has the shard do sets the next, so the shard does it bit by bit.

use oleaph_codec::{DecodeError, Reader};
use oleaph_cow::Id as _;

use super::mails::{Mails, Posting};
use crate::across::Deadline;
use crate::command::Command;
use crate::command::app::AppName;
use crate::command::call::Call;
use crate::command::install::Install;
use crate::command::outcall::mail::Mailed;
use crate::command::outcall::message::LIFE;
use crate::command::outcall::{OutcallId, Outcalled, Replied, Sent, Unanswered};
use crate::command::txn::WriteBatch;
use crate::error::Result;
use crate::group;
use crate::span::{End, Prefix};

/// A timer that an app of an area set, a message that one sent another, or what
/// has the shard go on with the data of one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Timer {
    key: Vec<u8>,
    due: Deadline,
    length: usize,
    task: Option<Task>,
    /// The key of the mail that it gives up, if it does.
    mail: Option<Vec<u8>>,
}

/// What a timer has the shard do.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Task {
    /// To go on with the data of an app.
    Rewrite(Command),
    /// What an app sent, to itself for later or to another.
    Hand(Letter),
    /// What came of what an app sent, which its handler is to be told.
    Tell(Letter, Outcalled),
}

impl Task {
    /// What `value` of a timer has the shard do, or of a request that awaits an
    /// answer until `due`, which `letter` makes a letter of.
    fn read(value: &[u8], letter: impl FnOnce(Sent) -> Letter) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(value);
        let sent = Sent::decode(&mut reader)?;
        let unanswered = match (sent.outcall().request(), sent.outcall().mail()) {
            (Some(_web), _) => Some(Unanswered::TimedOut),
            (None, Some(_mail)) => Some(Unanswered::Unknown),
            (None, None) => None,
        };
        let letter = letter(sent);
        let outcalled = match unanswered {
            _ if reader.remaining() != 0 => Outcalled::decode(&mut reader)?,
            Some(unanswered) => Outcalled::new(letter.id, Err(unanswered)),
            None => return Ok(Self::Hand(letter)),
        };
        Ok(Self::Tell(letter, outcalled))
    }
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
    #[must_use]
    pub fn handed(self, outcalled: &Outcalled) -> Command {
        Command::Call(Call::handed(outcalled, &self.sent).within(self.area))
    }

    /// The call of its handler, told that the app it went to replied `reply`.
    fn answered(self, reply: Replied) -> Command {
        let outcalled = self.outcalled(reply);
        self.handed(&outcalled)
    }

    /// What the app it went to replied, `reply`, for its handler.
    #[must_use]
    pub fn outcalled(&self, reply: Replied) -> Outcalled {
        Outcalled::replied(self.id, reply)
    }

    /// What the timer of it holds once it came to `outcalled`: it then has the
    /// shard tell its handler that.
    ///
    /// # Errors
    ///
    /// When a part is longer than its prefix counts.
    pub fn come_to(&self, outcalled: &Outcalled) -> Result<Vec<u8>> {
        let mut value = Vec::new();
        self.sent.encode(&mut value)?;
        outcalled.encode(&mut value)?;
        Ok(value)
    }
}

impl Timer {
    /// The one of `area` that `key` holds `value` for; `None` where the key is
    /// none of a timer's.
    pub(super) fn read(area: &Prefix, (key, value): (&[u8], &[u8])) -> Option<Self> {
        let own = area.strip(key)?;
        let timer = own.strip_prefix(group::TIMERS);
        let named = timer.or_else(|| own.strip_prefix(group::ASKED))?;
        let (due, id) = named.split_first_chunk()?;
        let mut mail = None;
        let task = if value.is_empty() {
            let app = std::str::from_utf8(id).ok()?.parse().ok()?;
            let step = Command::Install(Install::Rewriting(app)).under(area);
            step.map(Task::Rewrite)
        } else {
            let id = OutcallId::of(id)?;
            let of = area.clone();
            Task::read(value, |sent| {
                let its = sent.outcall().mail();
                mail = its.and_then(|its| Mails::of(area).kept(its));
                Letter { area: of, id, sent }
            })
            .ok()
        };
        Some(Self {
            key: key.to_vec(),
            due: Deadline::from_nanos(u64::from_be_bytes(*due)),
            length: value.len(),
            task,
            mail,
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

    /// What has the shard hold it no more, as it fires: nor the mail that it
    /// gives up, if it does.
    #[must_use]
    pub fn gone(&self) -> WriteBatch {
        let gone = WriteBatch::new().delete(self.key.as_slice());
        match &self.mail {
            Some(mail) => gone.delete(mail.as_slice()),
            None => gone,
        }
    }

    /// The message that it has the shard deliver, if it does.
    #[must_use]
    pub fn into_letter(self) -> Option<Letter> {
        match self.task? {
            Task::Hand(letter) => Call::messaged(&letter.sent).is_some().then_some(letter),
            Task::Rewrite(_) | Task::Tell(..) => None,
        }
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
            Task::Tell(letter, outcalled) => return Some((letter.handed(&outcalled), None)),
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
    pub(super) fn span(self) -> (Vec<u8>, End) {
        let first = self.0.key(group::TIMERS);
        let end = End::past_prefix(&first);
        (first, end)
    }

    /// `writes`, which also has the shard go on with the data of `app` at `due`.
    pub(super) fn go_on(self, writes: WriteBatch, (app, due): (&AppName, Deadline)) -> WriteBatch {
        let due = due.nanos().to_be_bytes();
        let own = [group::TIMERS, due.as_slice(), app.as_str().as_bytes()].concat();
        writes.put(self.0.key(&own), [])
    }

    /// The key of the one due at `due` that `id` names.
    pub(super) fn key(self, due: Deadline, id: OutcallId) -> Vec<u8> {
        let due = due.nanos().to_be_bytes();
        let id = id.key();
        self.0
            .key(&[group::TIMERS, due.as_slice(), id.as_ref()].concat())
    }

    /// The key of the one that gives `posting` up.
    pub(crate) fn giving_up(self, posting: &Posting) -> Vec<u8> {
        self.key(posting.given_up(), posting.outcall())
    }

    /// The most mails that one change gives up before their moments: the rest
    /// wait for those.
    pub(crate) const GIVEN_UP: usize = 256;

    /// `writes`, which also has the shard give each of `postings` up at `now`,
    /// each with what the timer holds that was to later.
    pub(crate) fn give_up(
        self,
        writes: WriteBatch,
        postings: Vec<(Posting, Vec<u8>)>,
        now: Deadline,
    ) -> WriteBatch {
        let each = postings.into_iter();
        each.fold(writes, |writes, (posting, held)| {
            let at_once = self.key(now, posting.outcall());
            writes.delete(self.giving_up(&posting)).put(at_once, held)
        })
    }

    /// What has the shard call the handler at `now` that `held` is of, which the
    /// timer that gives `posting` up holds, with what `mailed` says came of it,
    /// and await no answer to it any more: `None` when it is none of a mail's.
    ///
    /// # Errors
    ///
    /// When the two are too long to write down.
    pub(crate) fn answered(
        self,
        (posting, held): (&Posting, Vec<u8>),
        mailed: Mailed,
        now: Deadline,
    ) -> Result<Option<WriteBatch>> {
        let sent = Sent::decode(&mut Reader::new(&held)).ok();
        let mail = sent.as_ref().and_then(|sent| sent.outcall().mail());
        let kept = mail.and_then(|mail| Some((mail, Mails::of(self.0).kept(mail)?)));
        let Some((awaited, at)) = kept else {
            return Ok(None);
        };
        let mut value = held;
        let id = posting.outcall();
        mailed.outcalled(id, awaited).encode(&mut value)?;
        let gone = WriteBatch::new().delete(at).delete(self.giving_up(posting));
        Ok(Some(gone.put(self.key(now, id), value)))
    }
}
