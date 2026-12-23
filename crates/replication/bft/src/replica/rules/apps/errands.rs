//! What the apps of a shard asked for that the shard's members do
//! themselves: fire the timers that are due, deliver the messages between
//! apps whose keys it holds, and hand on what the web answered.
//!
//! No member brings these to the shard: each does them as it applies a
//! height, by the height's time, so that all do them alike. What the web
//! answered, they know from the [`Answers`] the heights hold. A message
//! for keys of another shard is carried there, and its reply back, with
//! proofs ([`letters`](super::letters)).

use crate::replica::fault::{Fault, Undone};
use std::collections::BTreeSet;

use oleaph_shard::{Applied, Shard};
use oleaph_storage::{
    Call, Command, Deadline, FieldedState, OutcallId, Outcalled, Recipient, Unanswered,
};

use super::answers::{self, Answers};
use super::letters::{is_away, replied};
use crate::committee::Committee;
use crate::replica::terms::Terms;

/// Something in a shard's outbox its members can do now.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Errand {
    /// Hands its handler what it came to: a timer's firing, what the web
    /// answered, or that it is refused.
    Tell(Outcalled),
    /// Makes the call that delivers the message, and hands its handler
    /// the reply.
    Deliver(OutcallId, Box<Call>),
}

/// The errands of `kv`, the keys `shard` holds, on its `terms`, at `now`, in
/// the order they were asked for, by what the members of `committee` say in
/// `answers`.
pub(super) fn due(
    (shard, terms, kv): (&Shard, &Terms, &FieldedState),
    (answers, committee): (&Answers, &Committee),
    now: Deadline,
) -> Errands {
    let refused = |id| Errand::Tell(Outcalled::replied(id, Err(Unanswered::Refused)));
    let due = kv.outbox().filter_map(|(id, sent)| {
        Some(match sent.outcall().sending(now)? {
            Recipient::Later(_) => Errand::Tell(Outcalled::fired(id)),
            Recipient::App(message) => match Call::delivered(&message) {
                Some(call) if call.fits(shard.keys()) => Errand::Deliver(id, Box::new(call)),
                Some(call) if is_away(&call, (shard, terms)) => return None,
                Some(_) | None => refused(id),
            },
            Recipient::Web(_) => Errand::Tell(answers.verdict(id, committee, now)?),
            _ => refused(id),
        })
    });
    Errands(due.collect())
}

/// The first moment `kv`, the keys `shard` holds, has an errand at on its
/// `terms`, if it has any, by what the members of `committee` say in
/// `answers`.
pub(super) fn next(
    (shard, terms, kv): (&Shard, &Terms, &FieldedState),
    (answers, committee): (&Answers, &Committee),
) -> Option<Deadline> {
    let awaited: BTreeSet<OutcallId> = answers::requests(kv).map(|(id, _)| id).collect();
    kv.outbox()
        .filter_map(|(id, sent)| {
            let carried = sent.outcall().message().and_then(Call::delivered);
            if carried.is_some_and(|call| is_away(&call, (shard, terms))) {
                None
            } else if awaited.contains(&id) {
                answers.decided(id, committee)
            } else {
                Some(sent.outcall().due().unwrap_or(Deadline::new(0)))
            }
        })
        .min()
}

/// What a shard's members can do now of what its apps asked for, in the
/// order they asked.
#[derive(Debug)]
pub(crate) struct Errands(Vec<Errand>);

impl Errands {
    /// Runs them in turn with `write`, which applies a command, or fails
    /// once no more may run at this height: the rest wait for the next.
    ///
    /// A message delivered whose reply is not handed on is delivered
    /// again, and answered as it was: the shard remembers.
    ///
    /// # Errors
    ///
    /// When this member failed.
    pub(crate) fn run(
        self,
        mut write: impl FnMut(Command) -> Result<Applied, Undone<Spent>>,
    ) -> Result<(), Fault> {
        let ran = self.0.into_iter().try_for_each(|errand| {
            errand.outcalled(&mut write)?.map_or(Ok(()), |outcalled| {
                write(Command::Outcalled(outcalled)).map(drop)
            })
        });
        Undone::apart(ran).map(|_spent| ())
    }
}

/// Nothing more of what the apps asked for may run at this height.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Spent;

impl Errand {
    /// What to hand its handler, once it ran with `write`; `None` when it
    /// is to run again.
    fn outcalled(
        self,
        write: &mut impl FnMut(Command) -> Result<Applied, Undone<Spent>>,
    ) -> Result<Option<Outcalled>, Undone<Spent>> {
        match self {
            Self::Tell(outcalled) => Ok(Some(outcalled)),
            Self::Deliver(id, call) => {
                let applied = write(Command::Call(*call))?;
                Ok(replied(applied).map(|reply| Outcalled::replied(id, reply)))
            }
        }
    }
}

#[cfg(test)]
mod tests;
