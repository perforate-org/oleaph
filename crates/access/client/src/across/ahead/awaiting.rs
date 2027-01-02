//! Calls across Byzantine fault tolerant shards that await the answers to
//! requests to the web.
//!
//! A call that stopped for an answer is prepared on every shard that it touched,
//! as far as it came. The shard of its first key is then told to commit that,
//! and, as it stopped, has its members send the requests instead. Once they are
//! answered, the call is made again with that, and what it touches now takes the
//! place of what was prepared before, as a later turn of the same transaction. So
//! nobody changes what it read in between. That is `specs/payments/apart.qnt`.
//!
//! Who makes the call may stop at any time: the shard of its first key keeps the
//! answers, and its members make the call themselves. Where two are in each
//! other's way, each after it was answered, neither may let go at once. After a
//! [while](GRACE) each does, and makes the call again in another transaction, with
//! the answers it has.

use std::pin::pin;
use std::time::Duration;

use futures_util::future::{Either, select};
use oleaph_shard::ShardId;
use oleaph_storage::{Abort, Answers, Command, Deadline, Decide, Decision, Metered, Outcome};

use super::{Asked, At, Came, Ran, passing, plan};
use crate::across::resolve::{clear, grounded, proving};
use crate::across::telling::Telling;
use crate::across::{Coordinator, Ending, Plan, Prepared, Transacted, proposed};
use crate::remote::Reply;
use crate::shards::fetching::LASTS;
use crate::shards::pauses::{MOST_PAUSE, pauses};
use crate::shards::untold::Changed;
use crate::shards::{Error, Shards};

/// How long after an answer the shard of a call's first key lets go of nothing of
/// it, and a little more, for what its clock is behind.
const GRACE: Duration = Duration::from_secs(11);

/// What a call that awaits answers has, from one of its runs to the next.
struct Awaiting<'call, 'shards, S> {
    coordinator: Coordinator<'shards, S>,
    asked: Asked<'call>,
    /// The transaction that holds what it touched, if one does.
    held: Option<Held>,
    /// What it had been answered as it last asked for something.
    asked_with: Option<Answers>,
}

/// A transaction that holds what a call touched.
struct Held {
    /// It, as it was prepared last.
    plan: Plan,
    /// The shards that hold some of it.
    shards: Vec<ShardId>,
    /// Until when the first of them may let go of nothing.
    until: Deadline,
    /// How it was told to go on where that may not have come to it.
    untold: Option<Decision>,
}

/// What is next with a call.
enum Next {
    /// It runs again, at once.
    Again,
    /// It runs again after a pause, as this was in its way.
    Pause(Ending),
    Done(Ending),
}

/// Has the shards hold what `ran`, as `asked`, touched until it is done, and runs
/// it again with each answer: what it came to, and how its transaction came out.
pub(super) async fn go_on<S: Shards>(
    coordinator: Coordinator<'_, S>,
    asked: Asked<'_>,
    first: Ran,
) -> Result<Result<Came, Abort>, Error> {
    let shards = coordinator.shards;
    let until = shards.now().after(LASTS);
    let mut awaiting = Awaiting {
        coordinator,
        asked,
        held: None,
        asked_with: None,
    };
    let mut waits = pauses();
    let mut ran = first;
    loop {
        let (came, next) = awaiting.step(&ran).await;
        match next {
            Next::Again => waits = pauses(),
            Next::Done(ending) => return Ok(Ok(Came::Ended(came, ending))),
            Next::Pause(ending) => {
                if shards.now() >= until {
                    let ended = awaiting.let_go(ending).await;
                    // To begin anew would take as long again.
                    return ended
                        .gone_through()
                        .map(|out| Ok(Came::Ended(came, out)))
                        .ok_or(Error::Contended);
                }
                shards.pause(waits.next().unwrap_or(MOST_PAUSE)).await;
            }
        }
        let own = awaiting.held.as_ref().map(|held| held.plan.id);
        ran = match passing(coordinator, asked, own).await? {
            Ok(again) => again,
            Err(abort) => return Ok(Err(abort)),
        };
    }
}

impl<S: Shards> Awaiting<'_, '_, S> {
    /// Has the shards prepare what `ran` touched, and then commit it or send what
    /// it asks for.
    async fn step(&mut self, ran: &Ran) -> (Metered, Next) {
        let (came, at) = match ran.rehearsal.came() {
            At::Ended(came) => (came.clone(), At::Ended(came.clone())),
            at @ (At::Looks | At::Pays) => {
                // A reply nobody gets: it is not done.
                let none = oleaph_storage::Interpreted::Replied(Vec::new());
                (Metered::new(none, 0), at.clone())
            }
        };
        let answers = ran.rehearsal.answers().cloned().unwrap_or_default();
        if !matches!(at, At::Ended(_)) && self.asked_with.as_ref() == Some(&answers) {
            let untold = self.held.take_if(|held| held.untold.is_some());
            if let Some(Held {
                plan,
                shards,
                untold: Some(decision),
                ..
            }) = untold
            {
                return (
                    came,
                    self.ask((plan, decision), (shards, answers), &at).await,
                );
            }
            // The member asked did not hear of the answer yet.
            return (came, Next::Pause(Ending::Refused(Abort::Crowded)));
        }
        let (space, home) = (self.asked.space, self.asked.call.home());
        let plan = match self.held.take() {
            Some(held) => {
                let turn = held.plan.turn.saturating_add(1);
                let plan = Plan { turn, ..held.plan };
                // It was answered later than it was asked for.
                let heard = |_untold| self.coordinator.shards.now().after(GRACE);
                let until = held.untold.map_or(held.until, heard);
                Some((plan, Some((held.shards, until))))
            }
            None => plan(self.coordinator, ran, (space, home)).map(|plan| (plan, None)),
        };
        let Some((plan, held)) = plan else {
            return (came, Next::Done(Ending::Out(Transacted::Aborted)));
        };
        let Some(parts) = ran.prepares(self.asked, &plan) else {
            return (came, Next::Done(Ending::Out(Transacted::Rejected)));
        };
        let parts = (plan.shard, parts);
        let prepared = self.coordinator.prepare_after(&plan, parts).await;
        let decision = proposed(prepared.iter().map(|(_, prepared)| prepared));
        let next = match (decision, at) {
            (Decision::Commit(_), At::Ended(_)) => {
                let changed = ran.changed();
                let ending = self.coordinator.conclude(plan, prepared, changed).await;
                Next::Done(ending)
            }
            (Decision::Commit(_), at) => {
                let all = prepared.into_iter().map(|(shard, _)| shard).collect();
                self.ask((plan, decision), (all, answers), &at).await
            }
            (Decision::Abort | Decision::Committed(_) | _, _) => {
                self.refused((plan, held), prepared).await
            }
        };
        (came, next)
    }

    /// Has the shard where `plan` is decided send what its call, which is `at`
    /// this and ran with `answers`, asks for, as `all` shards prepared their parts,
    /// and waits for the answers.
    async fn ask(
        &mut self,
        (plan, decision): (Plan, Decision),
        (all, answers): (Vec<ShardId>, Answers),
        at: &At,
    ) -> Next {
        let shards = self.coordinator.shards;
        let others = all.iter().copied().filter(|shard| *shard != plan.shard);
        let others: Vec<_> = others.collect();
        let (id, primary, deadline) = plan.txn();
        let decide = |come_to| Decide::new(id, primary.clone(), deadline, come_to);
        let shown = proving(shards.assurance(plan.primary.space()), &others);
        let asked = (plan.shard, Command::Decide(decide(decision)), shown);
        let asking = pin!(grounded(shards, asked, (id, plan.progress())));
        let reply = if matches!(at, At::Looks) {
            // The first shard lets go of all of it as it sends that, and the
            // others as they are told so.
            let aborted = (plan.shard, decide(Decision::Abort));
            let telling = Telling::new(aborted, others.clone(), Changed::default());
            match select(asking, pin!(telling.tell(shards))).await {
                Either::Left((reply, telling)) if is_answered(reply.as_ref()) => {
                    telling.await;
                    reply
                }
                Either::Left((reply, _telling)) => reply,
                Either::Right(((), asking)) => asking.await,
            }
        } else {
            asking.await
        };
        let until = shards.now().after(GRACE);
        if is_answered(reply.as_ref()) {
            self.asked_with = Some(answers);
            self.held = (!matches!(at, At::Looks)).then_some(Held {
                plan,
                shards: all,
                until,
                untold: None,
            });
            return Next::Again;
        }
        let why = if let Some(Reply::Applied(Outcome::Aborted(abort))) = reply {
            Some(abort)
        } else {
            None
        };
        if let Some(abort) = why.clone().filter(|abort| *abort != Abort::Crowded) {
            let ending = if matches!(abort, Abort::RolledBack(_)) {
                Ending::Out(Transacted::Aborted)
            } else {
                Ending::Refused(abort)
            };
            return Next::Done(self.release((plan, all), ending).await);
        }
        // It may have been sent, or be sent yet, so it is asked for once more.
        self.asked_with = Some(answers);
        self.held = Some(Held {
            plan,
            shards: all,
            until,
            untold: Some(decision),
        });
        Next::Pause(why.map_or(Ending::Out(Transacted::Unknown), Ending::Refused))
    }

    /// What is next as a shard did not prepare its part of `plan`, as `prepared`
    /// says, where these shards `held` something of it before, which the first may
    /// not let go of for a while.
    async fn refused(
        &mut self,
        (plan, held): (Plan, Option<(Vec<ShardId>, Deadline)>),
        mut prepared: Vec<(ShardId, Prepared)>,
    ) -> Next {
        let shards = self.coordinator.shards;
        let Some((holders, until)) = held else {
            let none = Changed::default();
            let ending = self.coordinator.conclude(plan, prepared, none).await;
            // Somebody else makes the same call, and awaits its answer.
            return if matches!(ending, Ending::Refused(Abort::Crowded)) {
                Next::Pause(ending)
            } else {
                Next::Done(ending)
            };
        };
        let refusal = prepared
            .iter()
            .find_map(|(shard, prepared)| match prepared {
                Prepared::Aborted(abort) => Some((*shard, abort.clone())),
                Prepared::Locked(_)
                | Prepared::Refused
                | Prepared::TooLarge
                | Prepared::Barred(_)
                | Prepared::Unknown => None,
            });
        if let Some((_, Abort::Delivered)) = refusal {
            return Next::Done(Ending::Refused(Abort::Delivered));
        }
        // One that refused holds what it did, and so does one that was not asked.
        prepared.retain(|(shard, prepared)| !holders.contains(shard) && prepared.may_hold());
        let newly = prepared.into_iter().map(|(shard, _)| shard);
        let all: Vec<_> = holders.into_iter().chain(newly).collect();
        let is_over = refusal
            .as_ref()
            .is_some_and(|(_, abort)| matches!(abort, Abort::RolledBack(_) | Abort::Unfounded(_)));
        if is_over || shards.now() >= until {
            let ending = match refusal {
                Some((_, abort)) if !is_over => Ending::Refused(abort),
                _ => Ending::Out(Transacted::Aborted),
            };
            return Next::Done(self.release((plan, all), ending).await);
        }
        self.held = Some(Held {
            plan,
            shards: all,
            until,
            untold: None,
        });
        let Some((shard, abort)) = refusal else {
            return Next::Pause(Ending::Out(Transacted::Aborted));
        };
        clear(shards, shard, &abort).await;
        Next::Pause(Ending::Refused(abort))
    }

    /// Has the shards let go of what they hold for the call, which came to
    /// `ending`, once they may.
    async fn let_go(&mut self, ending: Ending) -> Ending {
        let shards = self.coordinator.shards;
        let Some(held) = self.held.take() else {
            return ending;
        };
        while shards.now() < held.until {
            shards.pause(MOST_PAUSE).await;
        }
        self.release((held.plan, held.shards), ending).await
    }

    /// Has the shards let go of what `holders` hold of `plan`, whose call came to
    /// `ending`: that, unless the transaction came out otherwise.
    async fn release(&self, (plan, holders): (Plan, Vec<ShardId>), ending: Ending) -> Ending {
        let holders = holders.into_iter();
        let prepared = holders.map(|shard| (shard, Prepared::Unknown)).collect();
        let none = Changed::default();
        let other = self.coordinator.conclude(plan, prepared, none).await;
        if matches!(other, Ending::Out(Transacted::Aborted)) {
            ending
        } else {
            other
        }
    }
}

/// Whether `reply` says that the requests of a call were answered.
const fn is_answered(reply: Option<&Reply>) -> bool {
    matches!(
        reply,
        Some(Reply::Applied(Outcome::Aborted(Abort::Answered)))
    )
}
