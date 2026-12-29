//! Waiting for a lock that others hold.

use std::collections::BTreeSet;
use std::pin::pin;
use std::time::Duration;

use oleaph_client::{Error, Shards};
use oleaph_storage::Deadline;

use super::kept::{Holder, Kept, Tried, Wish};
use super::{Locks, Taking, failed};
use crate::refusal::{Refusal, State};

/// How long one waits before it looks whether it waits in a circle, and
/// before it looks again.
const SUSPECT: Duration = Duration::from_secs(1);

/// How long the pauses are between two tries, at first and at most.
const FIRST: Duration = Duration::from_millis(5);
const MOST: Duration = Duration::from_millis(200);

/// A holder that waits.
#[derive(Debug)]
pub(super) struct Waiting<'a, S> {
    kept: Kept<'a, S>,
    wish: Wish,
    since: Deadline,
    /// When it is to look whether it waits in a circle.
    look: Deadline,
    others: Others,
}

/// Whether those who wait for the holder can see what it waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Others {
    Know,
    DoNot,
}

impl<'a, S: Shards> Waiting<'a, S> {
    /// One that waits for the wish from `now` on.
    pub(super) fn new((kept, wish): (Kept<'a, S>, Wish), now: Deadline) -> Self {
        Self {
            kept,
            wish,
            since: now,
            look: now.after(SUSPECT),
            others: Others::DoNot,
        }
    }

    /// Waits until the wish is taken.
    ///
    /// # Errors
    ///
    /// Why it is not to be waited for any longer.
    pub(super) async fn wait(
        &mut self,
        (locks, taking): (&Locks<'a, S>, Taking<'_>),
    ) -> Result<(), Refusal> {
        let mut pause = FIRST;
        // A try is not dropped halfway, as it may take the lock: who is
        // stopped during one ends after it.
        let mut stopped = pin!(taking.entry.stopped());
        loop {
            let waited = locks.shards.now().since(self.since);
            let left = taking
                .patience
                .map_or(MOST, |most| most.saturating_sub(waited));
            if left.is_zero() {
                let said = "canceling statement due to lock timeout";
                return Err(Refusal::new(State::NoLock, said));
            }
            tokio::select! {
                biased;
                why = &mut stopped => return Err(why),
                () = locks.shards.pause(pause.min(left)) => {}
            }
            pause = pause.saturating_mul(2).min(MOST);
            locks.check()?;
            match self.kept.take(self.wish).await {
                Ok(Tried::Taken) => return Ok(()),
                Ok(Tried::Barred(by)) => self.suspect(by, locks.shards.now()).await?,
                Err(Error::Contended) => {}
                Err(why) => return Err(failed(&why)),
            }
        }
    }

    /// Looks, now and then, whether those who hold it `by` now wait for this
    /// one in turn.
    async fn suspect(&mut self, by: BTreeSet<Holder>, now: Deadline) -> Result<(), Refusal> {
        if !self.look.has_passed(now) {
            return Ok(());
        }
        self.look = now.after(SUSPECT);
        if self.others == Others::DoNot {
            // Of all in a circle, the last to say so sees the others.
            self.others = Others::Know;
            let said = self.kept.wait_for(Some(self.wish)).await;
            said.map_err(|why| failed(&why))?;
        }
        let is_to_yield = self.kept.is_to_yield(by).await;
        if is_to_yield.map_err(|why| failed(&why))? {
            return Err(Refusal::new(State::Deadlock, "deadlock detected"));
        }
        Ok(())
    }

    /// It waits no more.
    pub(super) async fn end(self) {
        if self.others == Others::Know {
            // If it cannot say so, it cannot say for long that it is there.
            let _said = self.kept.wait_for(None).await;
        }
    }
}
