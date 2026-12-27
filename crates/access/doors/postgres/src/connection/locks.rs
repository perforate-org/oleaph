//! The locks that applications agree on, which a connection takes by
//! `pg_advisory_lock` and its like.
//!
//! They hold across all nodes. A connection that goes away, or that cannot
//! say for a while that it is there, loses its locks, and is told so before it
//! does anything else. A transaction that began with a lock is not committed
//! once that is gone, however late the connection learns of it.

mod kept;
mod stay;
mod waiting;

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use leaph_sql::{Hold, Term, Turn};
use oleaph_client::{Error, Shards};
use oleaph_query::Value;
use oleaph_shard::NamespaceId;

pub(super) use self::kept::Wish;
use self::kept::{Holder, Kept, Name, TERM, Tried};
use self::stay::{Lost, Needs, Stay};
use self::waiting::Waiting;
use crate::cancel::Entry;
use crate::refusal::{Refusal, State};

/// The locks that a connection holds.
#[derive(Debug)]
pub(super) struct Locks<'a, S> {
    shards: &'a S,
    namespace: NamespaceId,
    held: BTreeMap<Wish, Counted>,
    stay: Arc<Stay>,
}

/// How often a lock was taken that is held.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Counted {
    /// For the connection, less those given back.
    connection: u32,
    /// For the transaction.
    transaction: u32,
}

impl Counted {
    /// How often it was taken for `term`.
    const fn of(&mut self, term: Term) -> &mut u32 {
        if matches!(term, Term::Transaction) {
            &mut self.transaction
        } else {
            &mut self.connection
        }
    }

    const fn add(&mut self, term: Term) {
        let count = self.of(term);
        *count = count.saturating_add(1);
    }

    const fn is_none(self) -> bool {
        self.connection == 0 && self.transaction == 0
    }
}

/// How a lock is to be taken.
#[derive(Debug, Clone, Copy)]
pub(super) struct Taking<'e> {
    term: Term,
    turn: Turn,
    /// How long it waits at most, if not for good.
    patience: Option<Duration>,
    /// What stops it.
    entry: &'e Entry,
}

impl<'e> Taking<'e> {
    /// For `term`, in its `turn`, until `patience` runs out or `entry` is
    /// stopped.
    pub(super) const fn new(
        (term, turn): (Term, Turn),
        (entry, patience): (&'e Entry, Option<Duration>),
    ) -> Self {
        Self {
            term,
            turn,
            patience,
            entry,
        }
    }
}

impl<'a, S: Shards> Locks<'a, S> {
    /// None yet, of `namespace` on `shards`.
    pub(super) fn new(shards: &'a S, namespace: NamespaceId) -> Self {
        Self {
            shards,
            namespace,
            held: BTreeMap::new(),
            stay: Arc::default(),
        }
    }

    /// Says that the connection is there while it holds anything, for good.
    pub(super) fn keep(&self) -> impl Future<Output = Infallible> + use<'a, S> {
        let (shards, namespace) = (self.shards, self.namespace);
        let stay = Arc::clone(&self.stay);
        async move { stay.keep(shards, namespace).await }
    }

    /// The locks that it holds.
    pub(super) fn held(&self) -> impl Iterator<Item = Wish> {
        self.held.keys().copied()
    }

    /// Whether it holds `wish`.
    pub(super) fn holds(&self, wish: Wish) -> bool {
        self.held.contains_key(&wish)
    }

    /// The keys that stand while it holds `wishes`.
    pub(super) fn keys(&self, wishes: &[Wish]) -> impl Iterator<Item = Vec<u8>> {
        let holder = self.stay.holder();
        let kept = holder.map(|holder| Kept::new(self.shards, self.namespace, holder));
        let kept = kept.into_iter();
        kept.flat_map(move |kept| wishes.iter().map(move |wish| kept.own(*wish)))
    }

    /// Says so if the locks are gone that the connection held.
    ///
    /// # Errors
    ///
    /// They are, and the connection is to end.
    pub(super) fn check(&self) -> Result<(), Refusal> {
        Ok(self.stay.check(self.shards.now())?)
    }

    /// Takes `wish`: whether it is held.
    ///
    /// # Errors
    ///
    /// Why it was not taken, though it was to be waited for.
    pub(super) async fn take(&mut self, wish: Wish, taking: Taking<'_>) -> Result<bool, Refusal> {
        self.check()?;
        if !self.held.contains_key(&wish) {
            let taken = self.take_anew(wish, taking).await;
            if !matches!(taken, Ok(true)) {
                self.settle();
                return taken;
            }
        }
        self.held.entry(wish).or_default().add(taking.term);
        Ok(true)
    }

    /// The same, of one that is not held.
    async fn take_anew(&self, wish: Wish, taking: Taking<'_>) -> Result<bool, Refusal> {
        let kept = self.kept().await?;
        self.stay.need(Needs::Staying);
        let tried = kept.take(wish).await;
        let done = match tried {
            Ok(Tried::Taken) => Ok(true),
            Ok(Tried::Barred(_)) | Err(Error::Contended) if taking.turn == Turn::Tries => Ok(false),
            Ok(Tried::Barred(_)) | Err(Error::Contended) => {
                let mut waiting = Waiting::new((kept, wish), self.shards.now());
                let done = waiting.wait((self, taking)).await;
                waiting.end().await;
                done.map(|()| true)
            }
            Err(why) => Err(failed(&why)),
        };
        if done.is_err() {
            // It may have come to be held all the same.
            let _given = kept.give_back(wish).await;
        }
        done
    }

    /// Gives `wish` back once: whether the connection held it.
    ///
    /// # Errors
    ///
    /// It holds it still.
    pub(super) async fn give_back(&mut self, wish: Wish) -> Result<bool, Refusal> {
        self.check()?;
        let Some(counted) = self.held.get_mut(&wish) else {
            return Ok(false);
        };
        let Some(less) = counted.connection.checked_sub(1) else {
            return Ok(false);
        };
        if less == 0 && counted.transaction == 0 {
            self.free(wish).await?;
        } else {
            counted.connection = less;
        }
        Ok(true)
    }

    /// Gives back what was taken for `term`, which is over.
    ///
    /// # Errors
    ///
    /// Some of it is still held.
    pub(super) async fn end(&mut self, term: Term) -> Result<(), Refusal> {
        let held = self.held.iter_mut();
        let freed = held.filter_map(|(wish, counted)| {
            *counted.of(term) = 0;
            counted.is_none().then_some(*wish)
        });
        for wish in freed.collect::<Vec<_>>() {
            self.free(wish).await?;
        }
        Ok(())
    }

    /// Nobody holds `wish` any more, which the connection did.
    async fn free(&mut self, wish: Wish) -> Result<(), Refusal> {
        if let Some(holder) = self.stay.holder() {
            let kept = Kept::new(self.shards, self.namespace, holder);
            kept.give_back(wish).await.map_err(|why| failed(&why))?;
        }
        let _counted = self.held.remove(&wish);
        self.settle();
        Ok(())
    }

    /// The connection need not stay if it holds nothing.
    fn settle(&self) {
        if self.held.is_empty() {
            self.stay.need(Needs::Nothing);
        }
    }

    /// The connection is over, and holds nothing any more.
    pub(super) async fn leave(&mut self) {
        let held = std::mem::take(&mut self.held);
        if let Some(holder) = self.stay.holder()
            && !held.is_empty()
        {
            let kept = Kept::new(self.shards, self.namespace, holder);
            // If it cannot say so, others see in a while.
            tokio::select! {
                _left = kept.leave(held.into_keys()) => {}
                () = self.shards.pause(TERM) => {}
            }
        }
    }

    /// The locks of the namespace, reached as the holder that the connection
    /// is known as, or is from now on.
    async fn kept(&self) -> Result<Kept<'a, S>, Refusal> {
        let now = self.shards.now();
        if let Some(holder) = self.stay.known(now)? {
            return Ok(Kept::new(self.shards, self.namespace, holder));
        }
        let mut random = [0; 16];
        getrandom::fill(&mut random)
            .map_err(|why| Refusal::new(State::Internal, why.to_string()))?;
        let holder = Holder::new(random);
        let kept = Kept::new(self.shards, self.namespace, holder);
        kept.enter().await.map_err(|why| failed(&why))?;
        self.stay.enter(holder, now);
        Ok(kept)
    }
}

/// The lock that a query for its `keys` gave, and `hold` of it: `None` where
/// one of them is NULL, which is no lock.
///
/// # Errors
///
/// When they name none.
pub(super) fn wish(keys: &[Value], hold: Hold) -> Result<Option<Wish>, Refusal> {
    if keys.contains(&Value::Null) {
        return Ok(None);
    }
    let name = Name::of(keys).ok_or_else(|| {
        let said = "a lock is named by one bigint or by two integers";
        Refusal::new(State::Mistyped, said)
    })?;
    Ok(Some(Wish::new(name, hold)))
}

/// Why nothing came of what was asked of a lock.
fn failed(why: &Error) -> Refusal {
    Refusal::new(State::from(why), why.to_string())
}

impl From<Lost> for Refusal {
    fn from(Lost: Lost) -> Self {
        let said = "the locks of this connection are gone: it could not say in time that it is still there";
        Self::new(State::Lost, said).fatal()
    }
}
