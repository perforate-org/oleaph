//! Work on many rows, as much of it at once as there is memory for.
//!
//! How large the rows are shows only as they are read. So as many parts of the
//! work as usual are begun together. Those for which there is no memory beside
//! the others are done again one after another, and in halves where one alone is
//! too much.

use futures_util::future::{BoxFuture, join_all};
use oleaph_gql::{Fault, Lease, Numbered, Part, Room};
use oleaph_graph::GlobalVertexId;

use super::Work;
use crate::unanswered::{Broken, Unanswered};

/// What can be done in two halves, one after the other.
pub(super) trait Halves: Copy {
    /// Them, unless it is of one thing alone.
    fn halves(self) -> Option<[Self; 2]>;
}

impl<T> Halves for &[T] {
    fn halves(self) -> Option<[Self; 2]> {
        let (one, other) = self.split_at_checked(self.len() >> 1)?;
        (!one.is_empty()).then_some([one, other])
    }
}

impl Halves for Part<'_> {
    fn halves(self) -> Option<[Self; 2]> {
        match self {
            Self::Nodes(all) => Some(all.halves()?.map(Self::Nodes)),
            Self::Edges(all) => Some(all.halves()?.map(Self::Edges)),
        }
    }
}

impl Halves for Work<'_> {
    fn halves(self) -> Option<[Self; 2]> {
        match self {
            Self::Mark(all) => Some(all.halves()?.map(Self::Mark)),
            Self::Fill(id, all) => {
                let halves: [&[GlobalVertexId]; 2] = all.halves()?;
                Some(halves.map(|half| Self::Fill(id, half)))
            }
            Self::Enter(id, all) => {
                let halves: [&[Numbered]; 2] = all.halves()?;
                Some(halves.map(|half| Self::Enter(id, half)))
            }
            Self::Adapt(rows, part) => Some(part.halves()?.map(|half| Self::Adapt(rows, half))),
            Self::Clear(part) => Some(part.halves()?.map(Self::Clear)),
        }
    }
}

/// What `doing` makes of each of `all`, which are begun together: of a half
/// apart where there was no memory for the whole.
///
/// # Errors
///
/// As `doing` fails, and with [`Fault::Crowded`] when one thing alone is too
/// much.
pub(super) async fn done<'f, W: Halves + Send + Sync, T: Send>(
    all: &[W],
    doing: impl Fn(W) -> BoxFuture<'f, Result<T, Unanswered>> + Send + Sync,
) -> Result<Vec<T>, Unanswered> {
    let mut done = Vec::new();
    let mut left = Vec::new();
    let together = join_all(all.iter().map(|one| doing(*one))).await;
    for (one, came) in all.iter().zip(together) {
        match came {
            Err(why) if is_too_much(&why) => left.push(*one),
            came => done.push(came?),
        }
    }
    while let Some(one) = left.pop() {
        match doing(one).await {
            Err(why) if is_too_much(&why) => left.extend(one.halves().ok_or(why)?),
            came => done.push(came?),
        }
    }
    Ok(done)
}

/// The memory that `all` takes of `room`, until this is dropped.
///
/// # Errors
///
/// [`Fault::Crowded`], when there is no room for that.
pub(super) fn taken<T>(room: &Room, all: &[T]) -> Result<Lease, Unanswered> {
    let lease = room.take(size_of_val(all));
    Ok(lease.map_err(|full| Broken::Fault(full.into()))?)
}

/// Whether there was no memory for it.
const fn is_too_much(why: &Unanswered) -> bool {
    matches!(why, Unanswered::Broken(Broken::Fault(Fault::Crowded)))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use futures_util::future::ready;
    use tokio::task::yield_now;

    use super::{Broken, Fault, Room, Unanswered, done, is_too_much, taken};

    /// A tenth of the memory that there is.
    const TENTH: usize = 1 << 20;

    /// The sums of what is done together of `all`, each of which takes so many
    /// tenths of the memory, and how often that was tried.
    async fn within(all: &[&[usize]]) -> (Result<Vec<usize>, Unanswered>, usize) {
        let room = Room::for_most(10 * TENTH);
        let tried = Arc::new(AtomicUsize::new(0));
        let sums = done(all, |some| {
            let (room, tried) = (room.clone(), Arc::clone(&tried));
            let sum: usize = some.iter().sum();
            Box::pin(async move {
                let _before = tried.fetch_add(1, Ordering::Relaxed);
                let _lease = room
                    .take(sum.saturating_mul(TENTH))
                    .map_err(|full| Broken::Fault(Fault::from(full)))?;
                yield_now().await;
                Ok(sum)
            })
        });
        let sums = sums.await;
        assert_eq!(room.taken(), 0, "nothing is under way any more");
        (sums, tried.load(Ordering::Relaxed))
    }

    #[tokio::test]
    async fn what_has_room_is_done_together() {
        let (sums, tried) = within(&[&[1, 2], &[3], &[4]]).await;
        assert_eq!((sums.unwrap(), tried), (vec![3, 3, 4], 3));
        assert_eq!(within(&[]).await.0.unwrap(), Vec::<usize>::new());
    }

    #[tokio::test]
    async fn what_has_no_room_beside_others_is_done_after_them() {
        let (sums, tried) = within(&[&[6], &[7], &[4]]).await;
        assert_eq!((sums.unwrap(), tried), (vec![6, 4, 7], 4));
    }

    #[tokio::test]
    async fn what_is_too_much_is_done_in_halves() {
        let (sums, _) = within(&[&[6, 7, 1, 8, 9]]).await;
        let mut sums = sums.unwrap();
        sums.sort_unstable();
        assert_eq!(sums, [1, 6, 7, 8, 9], "[6, 7] and [1, 8, 9], then each");
    }

    #[tokio::test]
    async fn one_thing_that_is_too_much_fails() {
        let (sums, _) = within(&[&[1, 11]]).await;
        let crowded = matches!(sums, Err(Unanswered::Broken(Broken::Fault(Fault::Crowded))));
        assert!(crowded, "{sums:?}");
    }

    #[test]
    fn what_is_kept_meanwhile_takes_as_much_as_it_is_large() {
        let room = Room::for_most(10 * TENTH);
        let all = vec![0_u64; TENTH];
        let lease = taken(&room, &all).unwrap();
        assert_eq!(room.taken(), 8 * TENTH);
        assert!(is_too_much(&taken(&room, &all).unwrap_err()));
        drop(lease);
        assert_eq!(room.taken(), 0);
    }

    /// How often something is tried that fails each time, for `why` after so
    /// many times.
    async fn tries(why: fn(usize) -> Fault) -> usize {
        let (all, tried) = ([&[1, 2][..]], AtomicUsize::new(0));
        let sums = done(&all, |_| {
            let why = why(tried.fetch_add(1, Ordering::Relaxed));
            Box::pin(ready(Err::<(), _>(Broken::Fault(why).into())))
        });
        assert!(sums.await.is_err());
        tried.into_inner()
    }

    #[tokio::test]
    async fn what_fails_otherwise_is_not_done_again() {
        assert_eq!(tries(|_| Fault::NoProperties).await, 1);
        let later = tries(|before| match before {
            0 => Fault::Crowded,
            _ => Fault::NoProperties,
        });
        assert_eq!(later.await, 2, "once more, and no half");
    }
}
