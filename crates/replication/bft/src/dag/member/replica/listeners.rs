//! Whoever waits at a replica for what becomes of a command.
//!
//! Each hears of it from whatever applied the height that ran the command,
//! as soon as it did: the replica's consensus may be busy with the heights
//! to come.

use std::collections::BTreeMap;
use std::fmt;

use futures_channel::oneshot;
use parking_lot::Mutex;

use super::intake::Waiter;
use crate::dag::Given;
use crate::dag::member::apart::{Audience, Telling};
use crate::dag::member::{Holding, Ran};
use crate::order::IngressId;
use crate::replica::{Ledger, Lookup, Parted, Settled};
use crate::view::Time;

/// Whoever waits: nobody can any more, once the replica stopped.
#[derive(Debug)]
pub(super) struct Listeners {
    each: Mutex<Option<Each>>,
    parting: Parting,
}

/// What learns of the shards that splits of a replica's make
/// ([`Host::parting`](super::Host::parting)).
pub struct Parting(Box<dyn Fn(&Parted) + Send + Sync>);

impl Parting {
    /// Calls `learn` with each: it must not block, nor call back into the
    /// replica.
    pub fn new(learn: impl Fn(&Parted) + Send + Sync + 'static) -> Self {
        Self(Box::new(learn))
    }
}

impl fmt::Debug for Parting {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Parting")
    }
}

#[derive(Debug, Default)]
struct Each {
    /// The commands given to the replica, by their bytes, with whoever
    /// waits for each to run.
    waiting: BTreeMap<Vec<u8>, Vec<Waiter>>,
    /// Whoever watches for an ingress given elsewhere to settle.
    watching: Vec<Watcher>,
}

impl Each {
    /// Tells whoever watches for an ingress that settled by `ledger`.
    fn look(&mut self, ledger: &Ledger) {
        self.watching.retain_mut(|watcher| watcher.waits(ledger));
    }

    /// Whoever waits for the commands `height` ran, each with what became of
    /// it: they wait no more.
    fn leave<'a>(&mut self, height: &'a [Ran]) -> Vec<(Waiter, &'a Settled)> {
        let left = |ran: &'a Ran| {
            let waiters = self.waiting.remove(ran.command()).unwrap_or_default();
            waiters.into_iter().map(|waiter| (waiter, ran.settled()))
        };
        height.iter().flat_map(left).collect()
    }
}

impl Listeners {
    /// Nobody waits yet: `parting` learns of the shards splits make.
    pub(super) fn new(parting: Parting) -> Self {
        Self {
            each: Mutex::new(Some(Each::default())),
            parting,
        }
    }

    /// Has `waiter` hear what becomes of `command` once a height ran it.
    pub(super) fn wait(&self, command: Vec<u8>, waiter: Waiter) {
        if let Some(each) = self.each.lock().as_mut() {
            each.waiting.entry(command).or_default().push(waiter);
        }
    }

    /// Whoever waits for one of the commands `late` hears no more: this
    /// member puts them in no block.
    pub(super) fn forget(&self, late: &[Given]) {
        if let Some(each) = self.each.lock().as_mut() {
            for given in late {
                drop(each.waiting.remove(&given.bytes()));
            }
        }
    }

    /// What became of the ingress `id`, which expires at `expiry`, as of
    /// what `holding` holds, if that is known or never will be here; or
    /// else what tells it once a height settled it.
    pub(super) fn watch(
        &self,
        holding: &Holding,
        (id, expiry): (IngressId, Time),
    ) -> Result<oneshot::Receiver<Lookup>, Lookup> {
        // No height applies between the look and the wait.
        let ledger = holding.ledger();
        let lookup = ledger.status(id, expiry);
        let (sender, receiver) = oneshot::channel();
        let watcher = Watcher {
            id,
            expiry,
            sender: Some(sender),
        };
        let joined = lookup == Lookup::Pending && self.join(watcher);
        drop(ledger);
        if joined { Ok(receiver) } else { Err(lookup) }
    }

    /// Has `watcher` hear once a height settled its ingress: unless nobody
    /// hears any more.
    fn join(&self, watcher: Watcher) -> bool {
        let join = |each: &mut Each| each.watching.push(watcher);
        self.each.lock().as_mut().map(join).is_some()
    }

    /// Goes past the heights the replica will not run itself, to what
    /// `holding` holds: a state taken from the others does not say what ran
    /// on the way to it, and the blocks of an epoch that ended run no more.
    /// Whoever waits for a command hears no more.
    pub(super) fn skip(&self, holding: &Holding) {
        let ledger = holding.ledger();
        if let Some(each) = self.each.lock().as_mut() {
            each.waiting.clear();
            each.look(&ledger);
        }
    }

    /// Nobody hears any more, as the replica stopped.
    pub(super) fn close(&self) {
        drop(self.each.lock().take());
    }

    /// The commands whose end someone waits for.
    #[cfg(test)]
    pub(super) fn commands(&self) -> Vec<Vec<u8>> {
        let commands = |each: &Each| each.waiting.keys().cloned().collect();
        self.each.lock().as_ref().map(commands).unwrap_or_default()
    }

    /// How many watch for an ingress.
    #[cfg(test)]
    pub(super) fn watching(&self) -> usize {
        let each = self.each.lock();
        each.as_ref().map_or(0, |each| each.watching.len())
    }
}

impl Audience for Listeners {
    fn part(&self, parted: &Parted) {
        let Parting(learn) = &self.parting;
        learn(parted);
    }

    /// Tells whoever waits for the commands that ran how they settled. A
    /// waiter that gave up no longer listens. If the height ended the epoch,
    /// the consensus [skips](Listeners::skip) as soon as it learns of it.
    fn gather<'a>(&'a self, ran: &'a [Ran]) -> Telling<'a> {
        let leaving = self.each.lock().as_mut().map(|each| each.leave(ran));
        Box::new(|holding| {
            for (waiter, settled) in leaving.into_iter().flatten() {
                waiter.tell(settled);
            }
            let ledger = holding.ledger();
            if let Some(each) = self.each.lock().as_mut() {
                each.look(&ledger);
            }
        })
    }
}

/// A client that watches for what became of an ingress, which this
/// replica may never have been given.
#[derive(Debug)]
struct Watcher {
    id: IngressId,
    expiry: Time,
    sender: Option<oneshot::Sender<Lookup>>,
}

impl Watcher {
    /// Whether it still waits, by `ledger`: it is told what became of the
    /// ingress once that settled, and is let go once it gave up.
    fn waits(&mut self, ledger: &Ledger) -> bool {
        let Some(sender) = self.sender.take() else {
            return false;
        };
        if sender.is_canceled() {
            return false;
        }
        match ledger.status(self.id, self.expiry) {
            Lookup::Pending => {
                self.sender = Some(sender);
                true
            }
            lookup @ (Lookup::Settled(_) | Lookup::Expired | Lookup::Forgotten) => {
                let _gone = sender.send(lookup);
                false
            }
        }
    }
}
