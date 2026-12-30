//! Who waits for a replica's ledger to move.

use futures_channel::oneshot;
use futures_util::FutureExt as _;
use futures_util::future::Shared;

/// A wait that ends as the ledger moves, or cancelled once it never will.
pub(super) type Moved = Shared<oneshot::Receiver<()>>;

/// Those who wait for the ledger to move on from where it stands, as `S`
/// says.
///
/// They share one wait: whoever gives up leaves nothing behind, however
/// long the ledger stands still.
#[derive(Debug)]
pub(super) struct Moves<S>(Option<Standing<S>>);

/// Where the ledger stands while someone waits, and what tells them.
#[derive(Debug)]
struct Standing<S> {
    at: S,
    tell: oneshot::Sender<()>,
    told: Moved,
}

impl<S: PartialEq> Moves<S> {
    /// No one waits yet.
    pub(super) const fn new() -> Self {
        Self(None)
    }

    /// The wait for the ledger to move on from `now`, where it stands.
    pub(super) fn next(&mut self, now: S) -> Moved {
        self.tell(&now);
        let standing = self.0.get_or_insert_with(|| {
            let (tell, told) = oneshot::channel();
            let told = told.shared();
            Standing {
                at: now,
                tell,
                told,
            }
        });
        standing.told.clone()
    }

    /// Whether to tell of where the ledger stands.
    pub(super) const fn waits(&self) -> bool {
        self.0.is_some()
    }

    /// Tells those who wait, if the ledger stands elsewhere `now`.
    pub(super) fn tell(&mut self, now: &S) {
        if let Some(standing) = self.0.take_if(|standing| standing.at != *now) {
            // No one may wait any more.
            let _gone = standing.tell.send(());
        }
    }

    /// Ends every wait, as the ledger moves no more.
    pub(super) fn end(&mut self) {
        self.0 = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_who_wait_hear_once_the_ledger_stands_elsewhere() {
        let mut moves = Moves::new();
        let waits = [moves.next(1), moves.next(1)];
        moves.tell(&1);
        assert!(waits.iter().all(|wait| wait.peek().is_none()));
        assert_eq!(waits[0].clone().now_or_never(), None, "nothing moved");
        moves.tell(&2);
        for wait in waits {
            assert_eq!(wait.now_or_never(), Some(Ok(())));
        }
        assert!(!moves.waits(), "all heard");
    }

    #[test]
    fn whoever_gives_up_leaves_nothing_behind() {
        let mut moves = Moves::new();
        let stays = moves.next(1);
        let alone = stays.strong_count();
        for _ in 0..100 {
            drop(moves.next(1));
        }
        assert_eq!(stays.strong_count(), alone);
    }

    #[test]
    fn a_wait_that_begins_elsewhere_tells_those_before_it() {
        let mut moves = Moves::new();
        let before = moves.next(1);
        let after = moves.next(2);
        assert_eq!(before.now_or_never(), Some(Ok(())));
        assert_eq!(after.now_or_never(), None);
    }

    #[test]
    fn every_wait_ends_as_the_ledger_moves_no_more() {
        let mut moves = Moves::new();
        let wait = moves.next(1);
        moves.end();
        assert_eq!(wait.now_or_never(), Some(Err(oneshot::Canceled)));
    }
}
