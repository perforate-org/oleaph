//! What one peer may have waiting here, in bytes.
//!
//! A count alone does not bound a queue: a message takes from a few
//! bytes to the blocks of a whole burst, megabytes. Each peer has a share
//! of its own, so that one that sends more than is taken in, or takes in
//! less than it is sent, holds up its own messages only.

use std::sync::Arc;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// The bytes of one peer's messages that wait at once.
#[derive(Debug, Clone)]
pub(crate) struct Share {
    left: Arc<Semaphore>,
}

/// The room one message takes in its peer's [`Share`]: given back when
/// it is dropped.
#[derive(Debug)]
pub(crate) struct Room {
    _taken: OwnedSemaphorePermit,
}

impl Share {
    /// How many bytes a peer's messages take together at most, and so
    /// the longest of them: 32 MiB. The longest a member sends is a burst
    /// of 64 full blocks, 16 MiB and what names and signs them.
    pub(crate) const BYTES: usize = 33_554_432;

    /// Room for a message of `bytes`, once those before it left enough;
    /// none for one longer than the whole share.
    pub(super) async fn room(&self, bytes: usize) -> Option<Room> {
        let taken = Arc::clone(&self.left)
            .acquire_many_owned(permits(bytes)?)
            .await;
        taken.ok().map(|taken| Room { _taken: taken })
    }

    /// Room for a message of `bytes`, if there is enough now.
    pub(super) fn room_now(&self, bytes: usize) -> Option<Room> {
        let taken = Arc::clone(&self.left).try_acquire_many_owned(permits(bytes)?);
        taken.ok().map(|taken| Room { _taken: taken })
    }
}

impl Default for Share {
    fn default() -> Self {
        Self {
            left: Arc::new(Semaphore::new(Self::BYTES)),
        }
    }
}

/// The permits a message of `bytes` takes, one each, if a share has as
/// many.
fn permits(bytes: usize) -> Option<u32> {
    u32::try_from(bytes).ok().filter(|_| bytes <= Share::BYTES)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[tokio::test]
    async fn a_share_holds_so_many_bytes_and_no_longer_message() {
        let share = Share::default();
        assert!(share.room(Share::BYTES + 1).await.is_none(), "too long");
        assert!(share.room_now(Share::BYTES + 1).is_none(), "too long");
        let most = share.room_now(Share::BYTES - 1).unwrap();
        assert!(share.room_now(2).is_none(), "one byte left");
        let last = share.room_now(1).unwrap();
        assert!(share.room_now(1).is_none(), "full");
        drop(last);
        drop(most);
        assert!(share.room_now(Share::BYTES).is_some(), "all given back");
    }

    #[tokio::test]
    async fn a_message_waits_until_those_before_it_leave_room() {
        let share = Share::default();
        let first = share.room(Share::BYTES).await.unwrap();
        let next = share.room(1);
        tokio::pin!(next);
        assert!(
            tokio::time::timeout(Duration::from_millis(20), &mut next)
                .await
                .is_err(),
            "no room yet"
        );
        drop(first);
        assert!(
            tokio::time::timeout(Duration::from_secs(10), next)
                .await
                .unwrap()
                .is_some(),
            "room again"
        );
    }
}
