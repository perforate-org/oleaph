//! What the apps of a shard asked for that the shard's members do
//! themselves: fire the timers that are due, and deliver the messages
//! between apps whose keys it holds.
//!
//! No member brings these to the shard: each does them as it applies a
//! height, by the height's time, so that all do them alike. A request to
//! the web, or a message for keys of another shard, needs word from
//! outside, which nothing brings yet: it is refused, and its handler told
//! so.

use oleaph_shard::{Applied, Shard};
use oleaph_storage::{
    Abort, Call, Command, Deadline, KvState, OutcallId, Outcalled, Outcome, Recipient, Replied,
    Unanswered,
};

/// Something in a shard's outbox its members can do now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Errand {
    /// Fires the timer.
    Fire(OutcallId),
    /// Makes the call that delivers the message, and hands its handler
    /// the reply.
    Deliver(OutcallId, Box<Call>),
    /// Tells its handler that it is refused.
    Refuse(OutcallId),
}

/// The errands of `kv`, the keys `shard` holds, at `now`, in the order
/// they were asked for.
pub(crate) fn due(shard: &Shard, kv: &KvState, now: Deadline) -> Vec<Errand> {
    kv.outbox()
        .filter_map(|(id, sent)| {
            Some(match sent.outcall().sending(now)? {
                Recipient::Later(_) => Errand::Fire(id),
                Recipient::App(message) => Call::delivered(&message)
                    .filter(|call| call.fits(shard.span()))
                    .map_or(Errand::Refuse(id), |call| {
                        Errand::Deliver(id, Box::new(call))
                    }),
                Recipient::Web(_) | _ => Errand::Refuse(id),
            })
        })
        .collect()
}

/// The first moment `kv` has an errand at, if it has any.
pub(crate) fn next(kv: &KvState) -> Option<Deadline> {
    kv.outbox()
        .map(|(_, sent)| sent.outcall().due().unwrap_or(Deadline::new(0)))
        .min()
}

/// Runs `errands` in turn with `write`, which applies a command, or `None`
/// once no more may run at this height: the rest wait for the next.
///
/// A message delivered whose reply is not handed on is delivered again,
/// and answered as it was: the shard remembers.
pub(crate) fn run(errands: Vec<Errand>, mut write: impl FnMut(Command) -> Option<Applied>) {
    for errand in errands {
        let outcalled = match errand {
            Errand::Fire(id) => Outcalled::fired(id),
            Errand::Refuse(id) => Outcalled::replied(id, Err(Unanswered::Refused)),
            Errand::Deliver(id, call) => {
                let Some(applied) = write(Command::Call(*call)) else {
                    return;
                };
                let Some(reply) = replied(applied) else {
                    continue;
                };
                Outcalled::replied(id, reply)
            }
        };
        if write(Command::Outcalled(outcalled)).is_none() {
            return;
        }
    }
}

/// What a delivery that `applied` so tells its sender, or `None` when it
/// is to be made again: only a prepared transaction's keys give way with
/// time on the shard's own word.
fn replied(applied: Applied) -> Option<Replied> {
    match applied {
        Applied::Data(Outcome::Called { reply, .. }) => Some(Ok(reply)),
        Applied::Data(Outcome::Aborted(Abort::Held { .. } | Abort::Locked { .. })) => None,
        Applied::Data(Outcome::Aborted(abort)) => Some(Err(
            Unanswered::of_delivery(&abort).unwrap_or(Unanswered::Refused)
        )),
        Applied::Data(_) | Applied::Split(_) | Applied::Misrouted(_) | Applied::Locked | _ => None,
    }
}

#[cfg(test)]
mod tests;
