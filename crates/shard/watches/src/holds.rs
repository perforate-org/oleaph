//! The keys held for calls of apps that await the answer to a request which
//! cannot be taken back, such as a payment.
//!
//! Such a call wrote nothing yet, and runs again once the answer is there. If
//! what it touched changed meanwhile, it may come to something else, and the
//! request was for nothing. So the leader has others wait that would change it.
//! That is `specs/payments/payments.qnt`. Nothing rests on it but how often a
//! request is for nothing: the last run of a call reads what the keys hold
//! then. So it is kept in memory alone, a new leader knows of none, and each
//! hold runs out.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use oleaph_logs::RequestId;
use oleaph_storage::Touches;
use parking_lot::Mutex;
use tokio::sync::Notify;
use tokio::time::{Instant, timeout_at};

/// How long a hold lasts once the requests of its call were let go: longer
/// than a request may take.
const LASTS: Duration = Duration::from_secs(15);

/// Until when a call waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Patience(Instant);

impl Patience {
    /// It waits for `lasts` from now on.
    #[must_use]
    pub fn of(lasts: Duration) -> Self {
        let now = Instant::now();
        Self(now.checked_add(lasts).unwrap_or(now))
    }

    /// Whether it waits no longer.
    #[must_use]
    pub fn is_over(self) -> bool {
        Instant::now() >= self.0
    }
}

/// The holds of the shard that a replica leads, and the writes of apps that
/// are on their way through its log.
#[derive(Debug, Default)]
pub struct Holds {
    inner: Mutex<Inner>,
    /// Told when a hold or a flight ends.
    ended: Notify,
}

#[derive(Debug, Default)]
struct Inner {
    held: BTreeMap<RequestId, Hold>,
    flying: BTreeSet<u64>,
    next: u64,
}

/// What is held for a call.
#[derive(Debug)]
struct Hold {
    touches: Touches,
    until: Instant,
    stage: Stage,
}

impl Hold {
    fn settling(touches: Touches) -> Self {
        let mut hold = Self {
            touches,
            until: Instant::now(),
            stage: Stage::Settling,
        };
        hold.renew();
        hold
    }

    fn renew(&mut self) {
        let now = Instant::now();
        self.until = now.checked_add(LASTS).unwrap_or(now);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// Writes that were on their way when it was taken may change what it
    /// holds yet.
    Settling,
    Settled,
    /// Its call wants more, which another holds.
    Waiting,
}

/// What became of a call that wants keys [held](Holds::hold).
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "whoever wants a hold has to tell them apart"
)]
pub enum Claim {
    /// They are held, and were before the call ran.
    Settled,
    /// They are held from now on. Once these writes [settled](Holds::settle),
    /// the call is to run again.
    Settling(BTreeSet<u64>),
    /// Another holds some.
    InTheWay,
}

/// A write of an app on its way through the log, for as long as this is there.
#[derive(Debug)]
pub struct Flight {
    holds: Arc<Holds>,
    number: u64,
}

impl Drop for Flight {
    fn drop(&mut self) {
        let _flew = self.holds.inner.lock().flying.remove(&self.number);
        self.holds.ended.notify_waiters();
    }
}

impl Inner {
    /// Lets go of the holds that ran out.
    fn sweep(&mut self) {
        let now = Instant::now();
        self.held.retain(|_, hold| hold.until > now);
    }

    /// Whether another call than `call` holds what it touches as `wants`: a
    /// call that holds something does not wait for one that waits itself.
    fn is_barred(&self, call: RequestId, wants: &Touches) -> bool {
        let holds = self.held.contains_key(&call);
        let mut others = self.held.iter().filter(|(other, _)| **other != call);
        others.any(|(_, hold)| {
            let passes = holds && hold.stage == Stage::Waiting;
            !passes && hold.touches.holds_back(wants)
        })
    }

    /// When the first hold runs out, if another than `call` holds what it touches
    /// as `wants`.
    fn barred_until(&mut self, call: RequestId, wants: &Touches) -> Option<Instant> {
        self.sweep();
        let first = self.held.values().map(|hold| hold.until).min();
        first.filter(|_| self.is_barred(call, wants))
    }

    /// Whether the writes `flying` are on their way no more: then what is held
    /// for `call` is settled.
    fn settles(&mut self, call: RequestId, flying: &BTreeSet<u64>) -> bool {
        let landed = self.flying.is_disjoint(flying);
        let hold = self.held.get_mut(&call).filter(|_| landed);
        if let Some(hold) = hold.filter(|hold| hold.stage == Stage::Settling) {
            hold.stage = Stage::Settled;
        }
        landed
    }

    fn fly(&mut self) -> u64 {
        let number = self.next;
        self.next = number.wrapping_add(1);
        let _new = self.flying.insert(number);
        number
    }
}

impl Holds {
    /// Sets off a write of an app while nothing is held, whatever it touches;
    /// `None` when something is.
    #[must_use]
    pub fn fly_unheld(self: &Arc<Self>) -> Option<Flight> {
        let mut inner = self.inner.lock();
        inner.sweep();
        let number = inner.held.is_empty().then(|| inner.fly())?;
        drop(inner);
        Some(self.flight(number))
    }

    /// Sets off a write of `call`, which touches `touches`; `None` when
    /// another holds some of that. A call for which something is held does not
    /// wait to write.
    #[must_use]
    pub fn fly(self: &Arc<Self>, call: RequestId, touches: &Touches) -> Option<Flight> {
        let mut inner = self.inner.lock();
        inner.sweep();
        if !inner.held.contains_key(&call) && inner.is_barred(call, touches) {
            return None;
        }
        let number = inner.fly();
        drop(inner);
        Some(self.flight(number))
    }

    fn flight(self: &Arc<Self>, number: u64) -> Flight {
        let holds = Arc::clone(self);
        Flight { holds, number }
    }

    /// Holds `touches` for `call`, which ran and awaits an answer.
    #[must_use]
    pub fn hold(&self, call: RequestId, touches: &Touches) -> Claim {
        let mut inner = self.inner.lock();
        inner.sweep();
        if let Some(hold) = inner.held.get_mut(&call)
            && hold.stage == Stage::Settled
            && hold.touches == *touches
        {
            hold.renew();
            return Claim::Settled;
        }
        if inner.is_barred(call, touches) {
            if let Some(hold) = inner.held.get_mut(&call) {
                hold.stage = Stage::Waiting;
                // One of those that wait for it may go on now.
                self.ended.notify_waiters();
            }
            return Claim::InTheWay;
        }
        let _before = inner.held.insert(call, Hold::settling(touches.clone()));
        Claim::Settling(inner.flying.clone())
    }

    /// Waits until the writes `flying` applied, or came to nothing: what is
    /// held for `call` stays as it is from then on. It waits no longer than
    /// `patience` lasts.
    pub async fn settle(&self, call: RequestId, flying: &BTreeSet<u64>, patience: Patience) {
        loop {
            let ended = self.ended.notified();
            tokio::pin!(ended);
            let _heard = ended.as_mut().enable();
            if self.inner.lock().settles(call, flying)
                || timeout_at(patience.0, ended).await.is_err()
            {
                return;
            }
        }
    }

    /// Waits until no other holds what `call` touches as `wants`, no longer
    /// than `patience` lasts.
    pub async fn clear(&self, call: RequestId, wants: &Touches, patience: Patience) {
        loop {
            let ended = self.ended.notified();
            tokio::pin!(ended);
            let _heard = ended.as_mut().enable();
            let Some(first) = self.inner.lock().barred_until(call, wants) else {
                return;
            };
            let wakes = first.min(patience.0);
            if timeout_at(wakes, ended).await.is_err() && patience.is_over() {
                return;
            }
        }
    }

    /// Whether anything is held.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        let mut inner = self.inner.lock();
        inner.sweep();
        inner.held.is_empty()
    }

    /// Holds what is held for `call` for longer, as it awaits another answer.
    pub fn renew(&self, call: RequestId) {
        if let Some(hold) = self.inner.lock().held.get_mut(&call) {
            hold.renew();
        }
    }

    /// What is held for `call`, if anything is.
    #[must_use]
    pub fn held(&self, call: RequestId) -> Option<Touches> {
        let inner = self.inner.lock();
        inner.held.get(&call).map(|hold| hold.touches.clone())
    }

    /// Lets go of what is held for `call`, which is done.
    pub fn release(&self, call: RequestId) {
        if self.inner.lock().held.remove(&call).is_some() {
            self.ended.notify_waiters();
        }
    }

    /// Lets go of all: another leads the shard.
    pub(crate) fn lose(&self) {
        self.inner.lock().held.clear();
        self.ended.notify_waiters();
    }
}

#[cfg(test)]
mod tests;
