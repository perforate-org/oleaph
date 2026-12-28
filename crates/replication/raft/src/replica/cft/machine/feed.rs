//! The keys a replica changed since a follower of its changes last took
//! them: how a replica's search index keeps up with its state.

use std::collections::BTreeSet;
use std::mem;

use oleaph_storage::{Noted, Spans};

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

/// The keys a replica changed: one by one, and by the span where the shard
/// gave them to another or took them.
#[derive(Debug, Default)]
pub(super) struct Changed {
    keys: BTreeSet<Vec<u8>>,
    handed: Spans,
}

/// Whether a replica keeps the keys it changes, for a follower.
#[derive(Debug, Default)]
pub(super) enum Feed {
    /// No one follows: nothing is kept.
    #[default]
    Unfollowed,
    /// What changed since the follower last took.
    Following(Changed),
    /// The state was replaced since: the follower starts over.
    Lost,
}

impl Feed {
    /// Notes what applying a command changed: the keys it wrote, or gave
    /// to another shard or took from one.
    pub(super) fn noted(&mut self, noted: Noted<'_>) {
        let Self::Following(changed) = self else {
            return;
        };
        match noted {
            Noted::Key(key, _) | Noted::Wrote(key) => drop(changed.keys.insert(key.to_vec())),
            Noted::Handed(span) => changed.handed.insert(span),
            Noted::Txn(_) | _ => {}
        }
    }

    /// Notes that the state was replaced: a follower starts over.
    pub(super) fn lose(&mut self) {
        if matches!(self, Self::Following(_)) {
            *self = Self::Lost;
        }
    }

    /// What the follower takes now; it is followed from here on. `within`
    /// tells the keys the state keeps in the spans that changed hands, or
    /// `None` when they cannot be read: the follower starts over then.
    pub(super) fn take(&mut self, within: impl FnOnce(&Spans) -> Option<Vec<Vec<u8>>>) -> Followed {
        let Self::Following(Changed { mut keys, handed }) =
            mem::replace(self, Self::Following(Changed::default()))
        else {
            return Followed::Everything;
        };
        within(&handed).map_or(Followed::Everything, |handed| {
            keys.extend(handed);
            Followed::Keys(keys.into_iter().collect())
        })
    }

    /// Stops keeping changes.
    pub(super) fn stop(&mut self) {
        *self = Self::Unfollowed;
    }
}

#[cfg(test)]
mod tests {
    use oleaph_storage::{End, Noted, Span, Spans, Version};

    use super::{Feed, Followed};

    /// What a follower of `feed` takes, when nothing changed hands.
    fn taken(feed: &mut Feed) -> Followed {
        feed.take(|handed| {
            assert_eq!(handed.iter().count(), 0, "nothing changed hands");
            Some(Vec::new())
        })
    }

    #[test]
    fn a_follower_takes_the_keys_of_a_span_that_changed_hands() {
        let span = Span::new("b", End::Before(b"d".to_vec())).unwrap();
        let mut feed = Feed::default();
        let _all = taken(&mut feed);
        feed.noted(Noted::Key(b"c", None));
        feed.noted(Noted::Key(b"a", None));
        feed.noted(Noted::Handed(&span));
        let followed = feed.take(|handed| {
            assert_eq!(*handed, Spans::from(&span));
            Some(vec![b"b".to_vec(), b"c".to_vec()])
        });
        let keys = [b"a", b"b", b"c"].map(|key| key.to_vec());
        assert_eq!(followed, Followed::Keys(keys.to_vec()), "each once");
        feed.noted(Noted::Handed(&span));
        assert_eq!(feed.take(|_| None), Followed::Everything, "unreadable");
        assert_eq!(taken(&mut feed), Followed::Keys(Vec::new()), "followed on");
    }

    #[test]
    fn a_follower_takes_everything_first_then_what_changed() {
        let mut feed = Feed::default();
        feed.noted(Noted::Key(b"before", None));
        assert_eq!(taken(&mut feed), Followed::Everything);
        feed.noted(Noted::Key(b"b", None));
        feed.noted(Noted::Key(b"a", None));
        feed.noted(Noted::Key(b"b", None));
        assert_eq!(
            taken(&mut feed),
            Followed::Keys(vec![b"a".to_vec(), b"b".to_vec()])
        );
        feed.noted(Noted::Moment(Version::new(3)));
        assert_eq!(
            taken(&mut feed),
            Followed::Keys(Vec::new()),
            "a moment is no key"
        );
    }

    #[test]
    fn a_lost_or_stopped_feed_starts_over() {
        let mut feed = Feed::default();
        feed.lose();
        assert_eq!(taken(&mut feed), Followed::Everything, "never followed");
        feed.noted(Noted::Key(b"a", None));
        feed.lose();
        feed.noted(Noted::Key(b"b", None));
        assert_eq!(taken(&mut feed), Followed::Everything, "lost");
        feed.stop();
        feed.noted(Noted::Key(b"c", None));
        assert_eq!(taken(&mut feed), Followed::Everything, "stopped");
    }
}
