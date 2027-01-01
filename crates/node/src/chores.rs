//! What a node does on its own, now and then, besides what its console
//! asks: each chore runs on its own interval, or sooner while somebody
//! waits for it, and one that fails runs again on the next.

pub mod archive;
pub mod balance;
pub mod committees;
pub mod index;
pub mod install;
pub mod levels;
pub mod outcall;
pub mod reap;
pub mod report;
pub mod sweep;

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use tokio::sync::watch;
use tokio::time::{Instant, sleep};

/// How often the node looks at how the meta shard records that its spaces are
/// kept, and keeps its replicas so.
pub const KEPT_EVERY: Duration = Duration::from_secs(5);

/// One of the chores a node does on its own, each on its own interval.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Chore {
    /// Tells the meta shard that the node is alive, and what it leads.
    Beat,
    /// Keeps the spaces as the meta shard records them: how they
    /// sync and protect their logs, their apps, and where their keys are.
    Keep,
    /// Deletes the values whose time is up.
    Reap,
    /// Forgets the versions no reader needs any more.
    Sweep,
    /// Splits the shards that grew too large or busy, moves leads, seats the
    /// keepers of chunks, and deletes the versions of apps that nothing
    /// needs.
    Check,
    /// Has each BFT shard follow its registry.
    Follow,
    /// Has each BFT committee endorse what it should.
    Endorse,
    /// Brings the shards many spaces share what their directory asks of
    /// them, and it what they did.
    Errand,
    /// Indexes what changed in the spaces that are searchable.
    Index,
    /// Records the spaces of the node's charters in the meta shard.
    Record,
    /// Sends the requests the apps of the shards the node leads asked for,
    /// and wakes the BFT shards whose apps asked for something due.
    Send,
    /// Sends what the shards the node leads applied to the archive.
    Archive,
}

impl Chore {
    /// Every chore, as the console names them.
    const NAMED: [(&str, Self); 12] = [
        ("beat", Self::Beat),
        ("keep", Self::Keep),
        ("reap", Self::Reap),
        ("sweep", Self::Sweep),
        ("check", Self::Check),
        ("follow", Self::Follow),
        ("endorse", Self::Endorse),
        ("errand", Self::Errand),
        ("index", Self::Index),
        ("record", Self::Record),
        ("send", Self::Send),
        ("archive", Self::Archive),
    ];
}

impl fmt::Display for Chore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = Self::NAMED
            .iter()
            .find_map(|(name, chore)| (chore == self).then_some(*name))
            .unwrap_or("chore");
        f.write_str(name)
    }
}

/// A word that names no chore.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("no such chore")]
#[non_exhaustive]
pub struct NoChore;

impl FromStr for Chore {
    type Err = NoChore;

    fn from_str(word: &str) -> Result<Self, NoChore> {
        Self::NAMED
            .iter()
            .find_map(|(name, chore)| (*name == word).then_some(*chore))
            .ok_or(NoChore)
    }
}

/// How soon after a round of a chore, or a look whether one is due, the next
/// comes while somebody waits for it.
const SOONEST: Duration = Duration::from_millis(100);

/// When the rounds of a chore come: one at once, then `every` so often.
///
/// While somebody waits for one, they come a tenth of a second after the last.
/// Those missed while another chore took long do not come all at once after it.
#[derive(Debug)]
pub struct Rounds {
    chore: Chore,
    every: Duration,
    last: Option<Instant>,
    /// How long after the last the next comes.
    rest: Duration,
}

impl Rounds {
    /// Those of `chore`, `every` so often.
    #[must_use]
    pub const fn new(chore: Chore, every: Duration) -> Self {
        Self {
            chore,
            every,
            last: None,
            rest: every,
        }
    }

    /// Waits until the next one is due, of which `turns` tells who waits.
    /// A call dropped before it answers takes none.
    pub async fn next(&mut self, turns: &Turns) {
        if let Some(last) = self.last {
            let rest = |whole: Duration| sleep(whole.saturating_sub(last.elapsed()));
            let hurried = async {
                turns.wanted(self.chore).await;
                rest(SOONEST).await;
            };
            tokio::select! {
                () = rest(self.rest) => {}
                () = hurried => {}
            }
        }
        self.last = Some(Instant::now());
        self.rest = self.every;
    }

    /// Has the next come `soon` from now, unless it comes sooner anyway.
    pub fn hasten(&mut self, soon: Duration) {
        if let Some(last) = self.last {
            self.rest = self.rest.min(last.elapsed().saturating_add(soon));
        }
    }
}

/// The rounds of each chore that began and ended, for whoever waits for
/// one.
#[derive(Debug)]
pub struct Turns(watch::Sender<BTreeMap<Chore, Turn>>);

/// How many rounds of a chore began and ended, one at a time, up to which
/// one somebody waits, and whether more come.
#[derive(Debug, Clone, Copy, Default)]
struct Turn {
    begun: u64,
    ended: u64,
    wanted: u64,
    ahead: Ahead,
}

impl Turn {
    /// Whether somebody waits for a round that did not end yet.
    const fn is_wanted(self) -> bool {
        self.ended < self.wanted
    }
}

/// Whether rounds of a chore come.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Ahead {
    /// They do.
    #[default]
    Rounds,
    /// Nothing is left for it to do.
    Nothing,
}

/// What came of waiting for a round of a chore.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Came {
    /// A round that began after the wait did ran to its end.
    Ran(Chore),
    /// Nothing is left for the chore to do.
    Nothing(Chore),
}

impl fmt::Display for Came {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ran(chore) => write!(f, "{chore} ran"),
            Self::Nothing(chore) => write!(f, "nothing to {chore}"),
        }
    }
}

impl Default for Turns {
    fn default() -> Self {
        Self(watch::Sender::new(BTreeMap::new()))
    }
}

impl Turns {
    /// Notes that a round of `chore` begins.
    pub fn begin(&self, chore: Chore) {
        self.note(chore, |turn| turn.begun = turn.begun.saturating_add(1));
    }

    /// Notes that the round of `chore` that began last ended.
    pub fn end(&self, chore: Chore) {
        self.note(chore, |turn| turn.ended = turn.begun);
    }

    /// Notes that no more rounds of `chore` come: nothing is left for it.
    pub fn over(&self, chore: Chore) {
        self.note(chore, |turn| turn.ahead = Ahead::Nothing);
    }

    /// Whether somebody waits for a round of `chore`.
    #[must_use]
    pub fn is_wanted(&self, chore: Chore) -> bool {
        turn(&self.0.borrow(), chore).is_wanted()
    }

    /// Waits until somebody waits for a round of `chore`.
    async fn wanted(&self, chore: Chore) {
        let mut heard = self.0.subscribe();
        // It holds the sender itself, so the wait does not fail.
        drop(heard.wait_for(|turns| turn(turns, chore).is_wanted()).await);
    }

    /// Waits until a round of `chore` that begins from now on ends, or
    /// none comes, and has it come sooner than it would.
    pub async fn after(&self, chore: Chore) -> Came {
        let mut heard = self.0.subscribe();
        let next = turn(&heard.borrow(), chore).begun.saturating_add(1);
        self.note(chore, |turn| turn.wanted = turn.wanted.max(next));
        let came = |turns: &BTreeMap<Chore, Turn>| match turn(turns, chore) {
            Turn { ended, .. } if ended >= next => Some(Came::Ran(chore)),
            Turn { ahead, .. } => (ahead == Ahead::Nothing).then_some(Came::Nothing(chore)),
        };
        let told = heard.wait_for(|turns| came(turns).is_some()).await;
        // It holds the sender itself, so the wait does not fail.
        told.ok()
            .and_then(|turns| came(&turns))
            .unwrap_or(Came::Nothing(chore))
    }

    fn note(&self, chore: Chore, note: impl FnOnce(&mut Turn)) {
        self.0
            .send_modify(|turns| note(turns.entry(chore).or_default()));
    }
}

fn turn(turns: &BTreeMap<Chore, Turn>, chore: Chore) -> Turn {
    turns.get(&chore).copied().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use futures_util::FutureExt as _;
    use tokio::time::Instant;

    use super::{Came, Chore, Rounds, SOONEST, Turns};

    #[tokio::test(start_paused = true)]
    async fn rounds_come_every_so_often_and_sooner_while_somebody_waits() {
        let every = Duration::from_secs(10);
        let turns = Turns::default();
        let mut rounds = Rounds::new(Chore::Follow, every);
        let start = Instant::now();
        rounds.next(&turns).await;
        assert_eq!(start.elapsed(), Duration::ZERO, "the first at once");
        rounds.next(&turns).await;
        assert_eq!(start.elapsed(), every, "then every so often");

        let mut waits = Box::pin(turns.after(Chore::Follow));
        assert_eq!(waits.as_mut().now_or_never(), None, "a round is to come");
        assert!(turns.is_wanted(Chore::Follow), "it is waited for");
        assert!(!turns.is_wanted(Chore::Keep), "that one alone");
        rounds.next(&turns).await;
        assert_eq!(start.elapsed(), every + SOONEST, "sooner, but not at once");
        turns.begin(Chore::Follow);
        assert!(turns.is_wanted(Chore::Follow), "until it ends");
        turns.end(Chore::Follow);
        assert_eq!(waits.await, Came::Ran(Chore::Follow));
        assert!(!turns.is_wanted(Chore::Follow), "nobody waits any more");
        rounds.next(&turns).await;
        assert_eq!(
            start.elapsed(),
            every + SOONEST + every,
            "every so often again"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_hastened_round_comes_sooner_and_the_next_as_ever() {
        let every = Duration::from_secs(10);
        let second = Duration::from_secs(1);
        let turns = Turns::default();
        let mut rounds = Rounds::new(Chore::Check, every);
        rounds.next(&turns).await;
        let start = Instant::now();
        tokio::time::advance(second * 3).await;
        rounds.hasten(second);
        rounds.next(&turns).await;
        assert_eq!(start.elapsed(), second * 4, "a second from when it was");
        rounds.next(&turns).await;
        assert_eq!(start.elapsed(), second * 14, "every so often again");
        tokio::time::advance(second * 9).await;
        rounds.hasten(second * 5);
        rounds.next(&turns).await;
        assert_eq!(start.elapsed(), second * 24, "no later than it would");
    }

    #[tokio::test(start_paused = true)]
    async fn rounds_missed_while_another_chore_took_long_come_as_one() {
        let every = Duration::from_secs(1);
        let turns = Turns::default();
        let mut rounds = Rounds::new(Chore::Reap, every);
        rounds.next(&turns).await;
        tokio::time::advance(every * 5).await;
        let late = Instant::now();
        rounds.next(&turns).await;
        assert_eq!(late.elapsed(), Duration::ZERO, "one at once");
        rounds.next(&turns).await;
        assert_eq!(late.elapsed(), every, "the next as after any other");
    }

    #[test]
    fn a_wait_ends_with_the_first_round_that_begins_after_it_did() {
        let turns = Turns::default();
        turns.begin(Chore::Beat);
        let mut waits = Box::pin(turns.after(Chore::Beat));
        assert_eq!(waits.as_mut().now_or_never(), None, "one is under way");
        turns.end(Chore::Beat);
        turns.begin(Chore::Reap);
        turns.end(Chore::Reap);
        assert_eq!(waits.as_mut().now_or_never(), None, "it began before");
        turns.begin(Chore::Beat);
        assert_eq!(waits.as_mut().now_or_never(), None, "the next has begun");
        turns.end(Chore::Beat);
        let came = waits.now_or_never();
        assert_eq!(came, Some(Came::Ran(Chore::Beat)));
        assert_eq!(came.unwrap().to_string(), "beat ran");
    }

    #[test]
    fn nobody_waits_for_a_chore_with_nothing_left_to_do() {
        let turns = Turns::default();
        let mut waits = Box::pin(turns.after(Chore::Record));
        assert_eq!(waits.as_mut().now_or_never(), None, "a round comes");
        turns.over(Chore::Record);
        let came = waits.now_or_never();
        assert_eq!(came, Some(Came::Nothing(Chore::Record)));
        assert_eq!(came.unwrap().to_string(), "nothing to record");
    }
}
