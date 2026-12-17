//! The keys a replica changed since a follower of its changes last took
//! them: how a replica's search index keeps up with its state.

use std::collections::BTreeSet;
use std::mem;

use oleaph_storage::Noted;

/// What a follower of a replica's changes takes: see
/// [`Replica::follow_changes`](crate::Replica::follow_changes).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Followed {
    /// Every key: the follower starts now, or the replica's state was
    /// replaced or split since it last took, so what it built before no
    /// longer holds. Changes are kept from here on.
    Everything,
    /// The keys changed since the follower last took, in order.
    Keys(Vec<Vec<u8>>),
}

/// Whether a replica keeps the keys it changes, for a follower.
#[derive(Debug, Default)]
pub(super) enum Feed {
    /// No one follows: nothing is kept.
    #[default]
    Unfollowed,
    /// The keys changed since the follower last took.
    Following(BTreeSet<Vec<u8>>),
    /// The state was replaced since: the follower starts over.
    Lost,
}

impl Feed {
    /// Notes what applying a command changed: the keys it wrote.
    pub(super) fn noted(&mut self, noted: Noted<'_>) {
        if let (Self::Following(keys), Noted::Key(key)) = (self, noted) {
            let _new = keys.insert(key.to_vec());
        }
    }

    /// Notes that the state was replaced: a follower starts over.
    pub(super) fn lose(&mut self) {
        if matches!(self, Self::Following(_)) {
            *self = Self::Lost;
        }
    }

    /// What the follower takes now; it is followed from here on.
    pub(super) fn take(&mut self) -> Followed {
        match mem::replace(self, Self::Following(BTreeSet::new())) {
            Self::Following(keys) => Followed::Keys(keys.into_iter().collect()),
            Self::Unfollowed | Self::Lost => Followed::Everything,
        }
    }

    /// Stops keeping changes.
    pub(super) fn stop(&mut self) {
        *self = Self::Unfollowed;
    }
}

#[cfg(test)]
mod tests {
    use oleaph_storage::{Noted, Version};

    use super::{Feed, Followed};

    #[test]
    fn a_follower_takes_everything_first_then_what_changed() {
        let mut feed = Feed::default();
        feed.noted(Noted::Key(b"before"));
        assert_eq!(feed.take(), Followed::Everything);
        feed.noted(Noted::Key(b"b"));
        feed.noted(Noted::Key(b"a"));
        feed.noted(Noted::Key(b"b"));
        assert_eq!(
            feed.take(),
            Followed::Keys(vec![b"a".to_vec(), b"b".to_vec()])
        );
        feed.noted(Noted::Moment(Version::new(3)));
        assert_eq!(
            feed.take(),
            Followed::Keys(Vec::new()),
            "a moment is no key"
        );
    }

    #[test]
    fn a_lost_or_stopped_feed_starts_over() {
        let mut feed = Feed::default();
        feed.lose();
        assert_eq!(feed.take(), Followed::Everything, "never followed");
        feed.noted(Noted::Key(b"a"));
        feed.lose();
        feed.noted(Noted::Key(b"b"));
        assert_eq!(feed.take(), Followed::Everything, "lost");
        feed.stop();
        feed.noted(Noted::Key(b"c"));
        assert_eq!(feed.take(), Followed::Everything, "stopped");
    }
}
