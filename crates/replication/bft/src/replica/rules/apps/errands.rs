//! What the apps of a shard asked for that the shard's members do
//! themselves: fire the timers that are due, deliver the messages between
//! apps whose keys it holds, and hand on what the web answered. So too they
//! remove the apps for pull requests that are closed.
//!
//! No member brings these to the shard: each does them as it applies a
//! height, by the height's time, so that all do them alike. What the web
//! answered, they know from the [`Answers`] the heights hold. A message
//! for keys of another shard is carried there, and its reply back, with
//! proofs ([`letters`](super::letters)). What a handler that lies on several
//! shards is owed, an answer or a message, one member after another runs it with
//! ([`handlers`](super::handlers)). A mail its daemon fetches, and brings
//! what came of it: the members only give up one that it never does.
//!
//! An app whose data changes its format has the members rewrite what it keeps
//! too, some values at each height, after all that.

use crate::rejection::{Fault, Undone};
use std::collections::BTreeSet;

use oleaph_shard::{Applied, Shard};
use oleaph_storage::{
    AppName, Call, Command, Deadline, FieldedState, Install, Mail, OutcallId, Outcalled, Recipient,
    Unanswered, Version,
};

use super::answers::{self, Answers, Question};
use super::handlers::{Due, Handlers};
use super::letters::{is_away, replied};
use crate::committee::Committee;
use crate::replica::terms::Terms;

/// Something in a shard's outbox its members can do now.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Errand {
    /// Hands its handler what it came to: a timer's firing, what the web
    /// answered, or that it is refused.
    Tell(Outcalled),
    /// Drops the handler of this, which no member could run across shards.
    Drop(Outcalled),
    /// Makes the call that delivers the message, and hands its handler
    /// the reply.
    Deliver(OutcallId, Box<Call>),
    /// Has this app write some of its values in the format that it writes now.
    Rewrite(AppName),
    /// Removes the app, which stands in for another one, and erases what it
    /// keeps, a batch for each height that has the errand.
    Clear(AppName),
}

/// An app of `kv` with values in a format of before, which it can rewrite.
fn rewriting(kv: &FieldedState) -> Option<&AppName> {
    let mut left = kv.rewritings();
    let goes_on = left.find(|(_, rewriting)| rewriting.stopped().is_none());
    goes_on.map(|(app, _)| app)
}

/// The errands of `kv`, the keys `shard` holds, on its `terms`, at `now`, in
/// the order they were asked for, by what the members of `committee` say in
/// `answers`, but for the `handlers` members run across shards, and for the
/// outcalls whose calls are `waiting`, in a height that `began` at this version.
pub(super) fn due(
    (shard, terms, kv): (&Shard, &Terms, &FieldedState),
    (answers, handlers, committee): (&Answers, &Handlers, &Committee),
    ((began, now), waiting): ((Version, Deadline), &BTreeSet<OutcallId>),
) -> Errands {
    let refused = |id| Errand::Tell(Outcalled::replied(id, Err(Unanswered::Refused)));
    let outbox = kv.outbox().filter(|(id, _)| !waiting.contains(id));
    let due = outbox.filter_map(|(id, sent)| {
        if let Some(until) = handlers.until(Due::Answer(id)) {
            let passed = until.has_passed(now).then(|| handlers.answer(id));
            return passed.flatten().cloned().map(Errand::Drop);
        }
        Some(match sent.outcall().sending(now)? {
            Recipient::Later(_) => Errand::Tell(Outcalled::fired(id)),
            Recipient::App(_) => match Call::delivered(sent) {
                Some(call) if is_away(&call, (shard, terms)) => return None,
                Some(call) => {
                    let delivery = call.delivery()?;
                    if let Some(outcome) = kv.became(delivery, now) {
                        Errand::Tell(Outcalled::replied(id, replied(Applied::Data(outcome))?))
                    } else if handlers.until(Due::Message(delivery.id())).is_some() {
                        return None;
                    } else {
                        Errand::Deliver(id, Box::new(call))
                    }
                }
                None => refused(id),
            },
            Recipient::Web(_) => {
                Errand::Tell(answers.verdict(&Question::of_shard(id), committee, now)?)
            }
            Recipient::Daemon(mail) => {
                let why = match given_up(kv, &mail) {
                    // No one was shown it yet.
                    None if id.parts().0 > began => Unanswered::Refused,
                    Some(until) if !until.has_passed(now) => return None,
                    None | Some(_) => Unanswered::Unknown,
                };
                Errand::Tell(Outcalled::replied(id, Err(why)))
            }
            _ => refused(id),
        })
    });
    let rewrite = rewriting(kv).cloned().map(Errand::Rewrite);
    Errands(due.chain(rewrite).collect())
}

/// Until when the members wait for what came of `mail`, if `kv` lets the
/// daemon in that it is for: one that is not cannot say.
fn given_up(kv: &FieldedState, mail: &Mail) -> Option<Deadline> {
    let _principal = kv.addressee(mail)?;
    Some(mail.posted()?.given_up())
}

/// The first moment `kv`, the keys `shard` holds, has an errand at on its
/// `terms`, if it has any, by what the members of `committee` say in
/// `answers`, and until when they run the `handlers`, but for the outcalls whose
/// calls are `waiting`.
pub(super) fn next(
    (shard, terms, kv): (&Shard, &Terms, &FieldedState),
    (answers, handlers, committee): (&Answers, &Handlers, &Committee),
    waiting: &BTreeSet<OutcallId>,
) -> Option<Deadline> {
    let awaited: BTreeSet<OutcallId> = answers::requests(kv).map(|(id, _)| id).collect();
    // One it keeps for members to run is no errand but once it lapses.
    let is_theirs = |call: &Call| {
        let id = call.delivery().map(|delivery| Due::Message(delivery.id()));
        id.is_some_and(|due| handlers.until(due).is_some())
    };
    let asked = kv
        .outbox()
        .filter(|(id, _)| !waiting.contains(id))
        .filter_map(|(id, sent)| {
            let carried = Call::delivered(sent);
            let until = handlers.until(Due::Answer(id));
            if until.is_some() {
                until.map(Deadline::next)
            } else if carried.is_some_and(|call| is_away(&call, (shard, terms)) || is_theirs(&call))
            {
                None
            } else if awaited.contains(&id) {
                answers.decided(&Question::of_shard(id), committee)
            } else if let Some(mail) = sent.outcall().mail() {
                Some(given_up(kv, mail).map_or(Deadline::ZERO, Deadline::next))
            } else {
                Some(sent.outcall().due().unwrap_or(Deadline::ZERO))
            }
        })
        .min();
    let rewrites = rewriting(kv).map(|_app| Deadline::ZERO);
    let due = asked.into_iter().chain(handlers.lapse(kv));
    due.chain(rewrites).min()
}

/// What a shard's members can do now of what its apps asked for, in the
/// order they asked.
#[derive(Debug)]
pub(crate) struct Errands(Vec<Errand>);

/// What applies the errands of a height, a ledger.
pub(crate) trait Runs {
    /// Applies `command`.
    ///
    /// # Errors
    ///
    /// [`Spent`] once no more may run at this height, or when this member
    /// failed.
    fn carry_out(&mut self, command: Command) -> Result<Applied, Undone<Spent>>;

    /// Hands `outcalled` to the handler that awaits it.
    ///
    /// # Errors
    ///
    /// As [`Runs::carry_out`].
    fn hand(&mut self, outcalled: Outcalled) -> Result<(), Undone<Spent>>;

    /// Makes `call`, which delivers the message an app of its own sent as
    /// `id`, and hands on the reply, if there is one yet.
    ///
    /// # Errors
    ///
    /// As [`Runs::carry_out`].
    fn deliver(&mut self, id: OutcallId, call: Box<Call>) -> Result<(), Undone<Spent>>;

    /// Has the shard run `app` no more, erases a batch of what it keeps, and
    /// forgets that it stood in for another one once nothing is left.
    ///
    /// # Errors
    ///
    /// As [`Runs::carry_out`].
    fn take_out(&mut self, app: AppName) -> Result<(), Undone<Spent>>;
}

impl Errands {
    /// The same, and then to remove `apps`, which stand in for others.
    pub(super) fn clearing(mut self, apps: Vec<AppName>) -> Self {
        self.0.extend(apps.into_iter().map(Errand::Clear));
        self
    }

    /// Runs them in turn on `ledger`, until no more may run at this height:
    /// the rest wait for the next.
    ///
    /// A message delivered whose reply is not handed on is delivered
    /// again, and answered as it was: the shard remembers.
    ///
    /// # Errors
    ///
    /// When this member failed.
    pub(crate) fn run(self, ledger: &mut impl Runs) -> Result<(), Fault> {
        let ran = self.0.into_iter().try_for_each(|errand| errand.run(ledger));
        Undone::apart(ran).map(|_spent| ())
    }
}

/// Nothing more of what the apps asked for may run at this height.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Spent;

impl Errand {
    /// Runs it on `ledger`; one that meets a prepared transaction's keys is
    /// to run again.
    fn run(self, ledger: &mut impl Runs) -> Result<(), Undone<Spent>> {
        match self {
            Self::Tell(outcalled) => ledger.hand(outcalled),
            Self::Drop(outcalled) => ledger.carry_out(Command::Outcalled(outcalled)).map(drop),
            Self::Deliver(id, call) => ledger.deliver(id, call),
            Self::Rewrite(app) => {
                let step = Command::Install(Install::Rewriting(app));
                ledger.carry_out(step).map(drop)
            }
            Self::Clear(app) => ledger.take_out(app),
        }
    }
}

#[cfg(test)]
mod tests;
