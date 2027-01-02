//! How a shard's leader answers a proposal of a [`Call`].
//!
//! A call is tried first on the newest values, and answered as a read when it
//! writes nothing there. One of an app may stop there too, for the answer to an
//! HTTP request that it [awaits](Stopped::Wants): whoever proposed it sends the
//! request. Until the call comes back with the answer and is done, what it
//! touched is [held](Holds), if the request cannot be taken back. That is
//! `specs/payments/payments.qnt`.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::sync::{Arc, LazyLock};

use oleaph_consensus::{Reads, Replicated};
use oleaph_logs::RequestId;
use oleaph_shard::Reading;
use oleaph_storage::{
    Abort, Access, Answers, Call, Chance, Command, Deadline, Graphing, Interpreted, Medium,
    Outcome, Prepare, Stamp, Touches,
};
use oleaph_watches::{Claim, Flight, Holds, Patience};

use super::beside::Beside;
use super::tried::holding::WAITS;
use super::tried::writers::Writers;
use super::tried::{Tried, answering, logs};
use super::{failed, propose, query};
use crate::remote::{Reply, Stopped};

/// The scripts whose calls wrote when this process's leaders last tried
/// them as reads.
static WRITERS: LazyLock<Writers> = LazyLock::new(Writers::default);

/// Whether a try is to tell what the call touches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::remote) enum Tracing {
    Untold,
    /// It is, and this is held for the call, if anything is.
    Told(Option<Touches>),
}

/// The answer to a proposal of `call`: as a read, when it would write
/// nothing on the newest values, as [`scripted`](super::scripted) answers a
/// script. A
/// call that carries its body writes it, so goes through the log; one
/// whose body the shard lacks is answered so at once, and its gateway
/// sends the body. A call of a script that wrote when last tried goes
/// through the log without a try, for a while ([`Writers`]); so does one
/// that runs once, as one that delivers a message: what it would come to
/// now is not what it came to when it ran.
pub(super) async fn called(replica: &impl Replicated, beside: Beside, call: Call) -> Reply {
    let way = Way::of(&call);
    let sender = Sender::of(replica);
    let holds = replica.watches();
    let holds = holds.filter(|_| call.app_name().is_some() && sender == Sender::Proposer);
    let holds = holds.map(|watches| Arc::clone(watches.holds()));
    let leader = Leader { replica, beside };
    let Some(holds) = holds else {
        return leader.unheld(call, way).await;
    };
    // One that nobody numbered awaits nothing, but it waits for others.
    let number = call.request().unwrap_or_else(|| holds.stranger());
    let turn = Turn {
        number,
        holds,
        way,
        patience: Patience::of(WAITS),
    };
    if way == Way::Tried {
        return leader.held(call, turn).await;
    }
    let Some(flight) = turn.holds.fly_unheld() else {
        return leader.held(call, turn).await;
    };
    // Only one whose proposer sends what it awaits comes back for that.
    let again = call.answers().is_some().then(|| call.clone());
    let reply = propose(replica, Command::Call(call)).await;
    drop(flight);
    match again.filter(|_| is_wanting(&reply)) {
        Some(again) => leader.held(again, turn).await,
        None => reply,
    }
}

/// Who sends the requests whose answers a call awaits, and so holds what the
/// call touched until it is done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sender {
    /// Whoever proposed the call, and the leader holds.
    Proposer,
    /// The members of the committee, once they agreed that the call stops there,
    /// and their ledger holds.
    Committee,
}

impl Sender {
    const fn of<R: Replicated>(_replica: &R) -> Self {
        match R::READS {
            Reads::Decided => Self::Committee,
            Reads::Linearizable | _ => Self::Proposer,
        }
    }
}

/// How a leader goes about a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    /// It tries it first.
    Tried,
    /// It writes it down without a try, as the last of its kind wrote.
    Untried,
    /// It writes it down, as the call runs once: a try tells at most what the
    /// call touches, not what it comes to.
    Once,
}

impl Way {
    fn of(call: &Call) -> Self {
        if call.cause().is_some() {
            return Self::Once;
        }
        // One that comes back with answers is likely to stop for more.
        let is_back = call
            .answers()
            .is_some_and(|answers| answers.began().is_some());
        if is_back || WRITERS.tries(call) {
            Self::Tried
        } else {
            Self::Untried
        }
    }
}

/// Whether a call came to nothing in the log, for an answer that it awaits.
const fn is_wanting(reply: &Reply) -> bool {
    matches!(reply, Reply::Applied(Outcome::Aborted(Abort::Wanting)))
}

/// The replica that leads the shard, and what its node keeps beside it.
struct Leader<'replica, R> {
    replica: &'replica R,
    beside: Beside,
}

/// A call of an app that may have to wait for others.
struct Turn {
    number: RequestId,
    holds: Arc<Holds>,
    way: Way,
    patience: Patience,
}

/// What a leader does next with a call that it tried.
enum Next {
    Reply(Reply),
    /// Tries it again, and has it told what it touches.
    Trace,
    /// Tries it again once these writes settled.
    Settle(BTreeSet<u64>),
    /// Tries it again once no other holds this.
    Wait(Touches),
    /// Writes it down, and counts that among the writes on their way.
    Write(Option<Flight>),
}

impl Turn {
    /// What to do with the call, which came to `tried` and told what it
    /// touches as `tracing` says.
    fn next(&self, tried: Tried, tracing: &Tracing) -> Next {
        let traces = *tracing != Tracing::Untold;
        match tried {
            Tried::Came(outcome) if self.way != Way::Once => {
                self.done(&outcome);
                Next::Reply(Reply::Applied(outcome))
            }
            // One that runs once may have run before: then it comes to what
            // it came to, whatever it touches now.
            Tried::Came(_) => Next::Write(None),
            Tried::Writes(_) if !traces => {
                let flight = self.holds.fly_unheld();
                flight.map_or(Next::Trace, |flight| Next::Write(Some(flight)))
            }
            Tried::Writes(touches) => {
                let flight = self.holds.fly(self.number, &touches);
                flight.map_or_else(|| Next::Wait(touches), |flight| Next::Write(Some(flight)))
            }
            Tried::Awaits(awaited, _) if awaited.only_reads() => {
                self.holds.renew(self.number);
                Next::Reply(awaited.told())
            }
            Tried::Awaits(..) if !traces => Next::Trace,
            Tried::Awaits(awaited, touches) => match self.holds.hold(self.number, &touches) {
                Claim::Settled => Next::Reply(awaited.told()),
                Claim::Settling(flying) => Next::Settle(flying),
                Claim::InTheWay => Next::Wait(touches),
            },
        }
    }

    /// Lets go of what is held for the call, which came to `outcome`, unless
    /// whoever proposed it tries it again.
    fn done(&self, outcome: &Outcome) {
        if !may_pass(outcome) {
            self.holds.release(self.number);
        }
    }
}

impl<R: Replicated> Leader<'_, R> {
    /// Answers `call`, for which nothing is held and that waits for none.
    async fn unheld(&self, call: Call, way: Way) -> Reply {
        if way != Way::Tried {
            return propose(self.replica, Command::Call(call)).await;
        }
        match self.tried(call, Tracing::Untold).await {
            Ok((Tried::Came(outcome), _)) => Reply::Applied(outcome),
            Ok((Tried::Writes(_) | Tried::Awaits(..), call)) => {
                propose(self.replica, Command::Call(call)).await
            }
            Err(reply) => reply,
        }
    }

    /// Answers `call`, whose `turn` it is as far as others hold nothing of what
    /// it touches.
    async fn held(&self, mut call: Call, turn: Turn) -> Reply {
        let mut traces = !turn.holds.is_empty();
        loop {
            let tracing = if traces {
                Tracing::Told(turn.holds.held(turn.number))
            } else {
                Tracing::Untold
            };
            let (tried, back) = match self.tried(call, tracing.clone()).await {
                Ok(tried) => tried,
                Err(reply) => return reply,
            };
            call = back;
            match turn.next(tried, &tracing) {
                Next::Reply(reply) => return reply,
                Next::Write(flight) => return self.flown(call, flight, &turn).await,
                Next::Trace => traces = true,
                Next::Settle(flying) => {
                    let settling = turn.holds.settle(turn.number, &flying, turn.patience);
                    let _settled = settling.await;
                }
                Next::Wait(touches) => {
                    let clearing = turn.holds.clear(turn.number, &touches, turn.patience);
                    clearing.await;
                }
            }
            if turn.patience.is_over() {
                return Reply::Stopped(Stopped::InTheWay);
            }
        }
    }

    /// Writes `call` down, whose write is the `flight`.
    async fn flown(&self, call: Call, flight: Option<Flight>, turn: &Turn) -> Reply {
        let reply = propose(self.replica, Command::Call(call)).await;
        drop(flight);
        if is_wanting(&reply) {
            // What it read changed since it was tried.
            return Reply::Stopped(Stopped::InTheWay);
        }
        match &reply {
            Reply::Applied(outcome) => turn.done(outcome),
            Reply::Map { .. } | _ => turn.holds.release(turn.number),
        }
        reply
    }

    /// Tries the call `asked`, which comes back with what it came to.
    async fn tried(&self, asked: Call, tracing: Tracing) -> Result<(Tried, Call), Reply> {
        // It answers alone, so what the call draws is to be nobody's to know.
        let chance = match asked.fresh_chance() {
            Ok(chance) => chance,
            Err(error) => return Err(failed(oleaph_consensus::Error::Failed(Box::new(error)))),
        };
        let moment = (self.replica.moment(), chance);
        let whose = asked.whose(self.replica.shard().space().get());
        let beside = self.beside.clone();
        let sender = Sender::of(self.replica);
        let read = self
            .replica
            .read_apart(whose, move |state| {
                let held = state.shard().keys();
                // What it paid for before is not paid for again.
                if let Some(came) = state.kv().replied(&asked) {
                    return Ok((Tried::Came(came), asked));
                }
                let fits = asked.fits(held);
                let mut opened = state.kv().opened(&asked, held);
                if sender == Sender::Committee {
                    // As its members make it. Otherwise it fails where it
                    // would stop.
                    opened = Cow::Owned(opened.into_owned().hearing(Answers::default()));
                }
                unwritten_call(state, (&beside, &tracing), &opened, moment)
                    .map(|tried| (if fits { tried } else { tried.unfit() }, asked))
            })
            .await;
        let (tried, call) = match read {
            Ok(Ok(tried)) => tried,
            Ok(Err(error)) => {
                return Err(failed(oleaph_consensus::Error::Failed(Box::new(error))));
            }
            Err(error) => return Err(failed(error)),
        };
        // A call that carries its body writes the body, whatever the script
        // does. One that comes back with answers is tried all the same.
        let is_first = call
            .answers()
            .is_none_or(|answers| answers.began().is_none());
        if matches!(tried, Tried::Writes(_)) && call.body().is_none() && is_first {
            WRITERS.wrote(&call);
        }
        Ok((tried, call))
    }
}

/// Whether a call that came to `outcome` may come to something else when it is
/// tried again, as whoever proposed it does.
const fn may_pass(outcome: &Outcome) -> bool {
    matches!(
        outcome,
        Outcome::Aborted(
            Abort::Conflict { .. }
                | Abort::Unreadable(_)
                | Abort::Crowded
                | Abort::Starting
                | Abort::Locked { .. }
                | Abort::Held { .. }
        )
    )
}

/// What `call` comes to on the newest values of `state`, judged at `moment` or
/// later and drawing from `chance`, if it writes nothing there: [`Tried::Writes`] when it would write, or
/// may and a transaction is prepared there.
pub(in crate::remote) fn unwritten_call<M: Medium>(
    state: Reading<'_, M>,
    (beside, tracing): (&Beside, &Tracing),
    call: &Call,
    (moment, chance): (Deadline, Chance),
) -> Result<Tried, M::Error> {
    let kv = state.kv();
    if kv.is_locked() && call.access() == Access::Write && call.answers().is_none() {
        return Ok(Tried::Writes(Touches::default()));
    }
    let moment = moment.max(kv.now());
    // A result that is kept says nothing of what is in the way of what it was
    // made from.
    if beside.keeps(state, call) && kv.is_clear() {
        let graph = query::Graphed::Version(kv.version());
        let seen = (kv.latest_by(moment), graph);
        return query::read((state, beside), call, seen, (moment, chance));
    }
    let graph: &mut (dyn Graphing + Send) = &mut state.sketch();
    let kept = match kv.resolve(call, moment)? {
        Ok(resolved) => answering(state, beside, resolved.drawing_from(chance), call),
        Err(abort) => return Ok(Tried::Came(Outcome::Aborted(abort))),
    };
    let kept = match tracing {
        Tracing::Told(_) => kept.tracing(),
        Tracing::Untold => kept,
    };
    let mut holding = kv;
    let ran = match kept.run_beside(call, moment, (&mut holding, &mut *graph))? {
        Ok(ran) => ran,
        Err(abort) => return Ok(Tried::Came(Outcome::Aborted(abort))),
    };
    if let Some(abort) = kv.contends(call, &ran, graph.touched()) {
        return Ok(Tried::Came(Outcome::Aborted(abort)));
    }
    if let Some(wanted) = ran.wanted() {
        return Ok(Tried::awaits(kv, wanted, ran.touches()));
    }
    let (keeps, burned) = (ran.keeps().is_some(), ran.burned());
    let (logged, touches) = (ran.logged().cloned(), ran.touches().clone());
    Ok(match ran.into_parts() {
        (_, _, _, Some(abort)) => Tried::Came(Outcome::Aborted(abort)),
        // A call that asks for outcalls or publishes goes through
        // the log, even when it writes nothing: the log keeps the
        // outcalls, and the leader tells what is published as it
        // applies the call.
        (reply, writes, asked, None)
            if writes.is_empty()
                && asked.is_empty()
                && !keeps
                && (graph.touched().is_read_only() || matches!(reply, Interpreted::Failed(_))) =>
        {
            kv.answered((call, &kept), &reply, moment.max(kv.now()));
            logs(state, call, logged);
            Tried::Came(Outcome::Called {
                at: Stamp::new(kv.version(), kv.now()),
                reply,
                burned,
            })
        }
        (_, _, _, None) => {
            if let Tracing::Told(Some(held)) = tracing {
                logs(state, call, kept.late((call, moment), (&touches, held)));
            }
            Tried::Writes(touches)
        }
    })
}

/// How many writes a transaction makes at least that takes long. The most that
/// fit in one entry of a log take about two seconds on one machine, and longer
/// where others keep the shard too: hardly less than a client waits for what
/// takes moments.
const MANY: usize = 1 << 16;

/// Whether `command` takes long where it runs: a call that only reads, or a
/// transaction of many writes.
pub(in crate::remote) fn is_long(command: &Command) -> bool {
    let many = |prepare: &Prepare| prepare.transaction().writes().ops().len() >= MANY;
    matches!(command, Command::Call(call) if call.access() == Access::Read)
        || matches!(command, Command::Whole(whole) if many(whole.prepare()))
        || matches!(command, Command::Prepare(prepare) if many(prepare))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use oleaph_logs::RequestId;
    use oleaph_storage::Touches;
    use oleaph_watches::{Claim, Holds, Patience};

    use super::{Next, Tracing, Tried, Turn, Way};

    #[tokio::test(start_paused = true)]
    async fn one_who_was_tried_as_another_began_to_pay_is_tried_again() {
        let holds = Arc::new(Holds::default());
        let seat = || Touches::new([b"seat".to_vec()], [b"seat".to_vec()]);
        let claim = holds.hold(RequestId::hashed([1; 16]), &seat());
        assert!(matches!(claim, Claim::Settling(_)));
        let turn = Turn {
            number: RequestId::hashed([2; 16]),
            holds,
            way: Way::Tried,
            patience: Patience::of(Duration::from_secs(1)),
        };
        let untold = turn.next(Tried::Writes(Touches::default()), &Tracing::Untold);
        assert!(
            matches!(untold, Next::Trace),
            "nobody knows what it touches"
        );
        let told = turn.next(Tried::Writes(seat()), &Tracing::Told(None));
        assert!(matches!(told, Next::Wait(_)));
    }
}
