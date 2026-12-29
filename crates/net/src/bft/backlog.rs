//! How long what a replica's committee sends it waits to be taken in.
//!
//! A replica whose machine is slower than the others' falls behind without
//! its consensus knowing: the blocks that would tell it wait in its
//! [inlet](super::inlet), and what it goes by is as old as they are. The
//! wait itself tells at once, and in time rather than in rounds.
//!
//! A burst makes a few messages wait as long on a replica that keeps up, so
//! one that waited says nothing: only when every message did, for a while,
//! is there a queue that does not drain. `CoDel` (RFC 8289) tells a standing
//! queue from a burst this way.

use std::fmt;
use std::time::{Duration, Instant};

use oleaph_bft::dag::Standing;
use parking_lot::Mutex;

use super::share::Room;

/// How long a message waits at a replica that is behind, at least. Replicas
/// that keep up while their machines are busy take in all but a few in a
/// thousand sooner.
const LATE: Duration = Duration::from_millis(100);

/// How long every message must have waited [`LATE`] before the replica
/// counts as behind.
const LASTING: Duration = Duration::from_millis(100);

/// A message's stay in the backlog, with the room it takes in its sender's
/// share until the replica took it in.
#[derive(Debug)]
pub(super) struct Stay {
    _room: Room,
    /// When it came, since the backlog opened.
    came: Duration,
}

/// The messages that wait for one replica, and who is told whether it takes
/// them in in time.
pub(super) struct Backlog {
    opened: Instant,
    queue: Mutex<Queue>,
    comes: Box<dyn Fn() + Send + Sync>,
    tell: Box<dyn Fn(Standing) + Send + Sync>,
}

impl fmt::Debug for Backlog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Backlog")
            .field("queue", &self.queue)
            .finish_non_exhaustive()
    }
}

impl Backlog {
    /// One that nothing waits in yet, which will say of each message that it
    /// `comes`, and `tell` whether the replica keeps up.
    pub(super) fn open(
        comes: impl Fn() + Send + Sync + 'static,
        tell: impl Fn(Standing) + Send + Sync + 'static,
    ) -> Self {
        Self {
            opened: Instant::now(),
            queue: Mutex::default(),
            comes: Box::new(comes),
            tell: Box::new(tell),
        }
    }

    /// A message that holds `room` waits from now on.
    pub(super) fn enter(&self, room: Room) -> Stay {
        self.queue.lock().enter();
        (self.comes)();
        Stay {
            _room: room,
            came: self.opened.elapsed(),
        }
    }

    /// The replica took in the messages of `stays`, in the order they
    /// came. To be called for one after another, or what is told last may be
    /// old.
    pub(super) fn leave(&self, stays: impl IntoIterator<Item = Stay>) {
        let came: Vec<Duration> = stays.into_iter().map(|stay| stay.came).collect();
        let standing = self.queue.lock().leave(&came, self.opened.elapsed());
        (self.tell)(standing);
    }
}

/// How many messages wait, and how long those before them did. Moments are
/// since the backlog opened.
#[derive(Debug, Default)]
struct Queue {
    waiting: usize,
    /// Since when all that was taken in had waited too long.
    late: Option<Duration>,
}

impl Queue {
    /// One more waits.
    const fn enter(&mut self) {
        self.waiting = self.waiting.saturating_add(1);
    }

    /// Those that came at the moments of `came`, in that order, were all
    /// taken in by `now`: whether that was in time.
    fn leave(&mut self, came: &[Duration], now: Duration) -> Standing {
        self.waiting = self.waiting.saturating_sub(came.len());
        let soon = came
            .last()
            .is_none_or(|last| now.saturating_sub(*last) < LATE);
        // With none left, nothing would say later that it caught up.
        self.late = if soon || self.waiting == 0 {
            None
        } else {
            self.late.or(Some(now))
        };
        match self.late {
            Some(since) if now.saturating_sub(since) >= LASTING => Standing::Behind,
            Some(_) | None => Standing::Abreast,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::share::Share;
    use super::*;

    const fn at(millis: u64) -> Duration {
        Duration::from_millis(millis)
    }

    /// A queue that `waiting` messages wait in.
    fn queue(waiting: usize) -> Queue {
        let mut queue = Queue::default();
        for _ in 0..waiting {
            queue.enter();
        }
        queue
    }

    //= docs/bft.md#read-and-write
    //# It then hands the writes it is given to the others, and the page says
    //# `1` until it caught up.
    #[test]
    fn a_replica_is_behind_once_all_it_takes_in_waited_long_for_a_while() {
        let mut queue = queue(5);
        assert_eq!(queue.leave(&[at(0)], at(100)), Standing::Abreast);
        assert_eq!(
            queue.leave(&[at(50)], at(199)),
            Standing::Abreast,
            "a burst"
        );
        assert_eq!(queue.leave(&[at(100)], at(200)), Standing::Behind);
        // One it took in soon enough: it caught up, and falls behind anew.
        assert_eq!(queue.leave(&[at(201)], at(300)), Standing::Abreast);
        assert_eq!(queue.leave(&[], at(900)), Standing::Abreast);
    }

    #[test]
    fn the_last_of_those_taken_in_at_once_tells_how_long_they_waited() {
        let mut queue = queue(4);
        assert_eq!(queue.leave(&[at(0)], at(100)), Standing::Abreast);
        let both = [at(0), at(201)];
        assert_eq!(queue.leave(&both, at(300)), Standing::Abreast);
    }

    #[test]
    fn a_replica_nothing_waits_for_is_abreast() {
        let mut queue = queue(3);
        assert_eq!(queue.leave(&[at(0)], at(200)), Standing::Abreast);
        assert_eq!(queue.leave(&[at(0)], at(300)), Standing::Behind);
        assert_eq!(queue.leave(&[at(0)], at(400)), Standing::Abreast);
    }

    #[tokio::test]
    async fn a_backlog_says_of_each_message_that_it_comes() {
        let (comes, came) = std::sync::mpsc::channel();
        let backlog = Backlog::open(move || comes.send(()).unwrap(), drop);
        assert_eq!(came.try_iter().count(), 0);
        let share = Share::default();
        let stay = backlog.enter(share.room(1).await.unwrap());
        assert_eq!(came.try_iter().count(), 1);
        backlog.leave([stay]);
        assert_eq!(came.try_iter().count(), 0);
    }

    #[test]
    fn a_backlog_shows_what_waits() {
        let shown = format!("{:?}", Backlog::open(|| (), drop));
        assert!(shown.contains("waiting: 0"), "{shown}");
    }
}
