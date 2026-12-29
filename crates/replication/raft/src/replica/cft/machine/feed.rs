//! The keys a replica changed since a follower of its changes last took
//! them: how a replica's search index keeps up with its state.

use std::collections::BTreeSet;
use std::mem;

use oleaph_storage::{Noted, Spans, group};

/// Which of the keys a replica changes someone follows. Those who follow
/// different ones do not know of each other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Following {
    /// Every key.
    Keys,
    /// Those that tell which nodes have texts whose words are indexed
    /// ([`group::tells_words`]).
    Words,
}

impl Following {
    /// Whether `key` is one of them.
    fn is_of(self, key: &[u8]) -> bool {
        match self {
            Self::Keys => true,
            Self::Words => group::tells_words(key),
        }
    }
}

/// What a look for the keys of [`Following::Words`] came upon: see
/// [`Replica::words_in`](crate::Replica::words_in).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Looked {
    /// Some of them, in order.
    pub keys: Vec<Vec<u8>>,
    /// Where to look on for the others; `None` once there are no more.
    pub next: Option<Vec<u8>>,
}

/// What a follower of a replica's changes takes: see
/// [`Replica::follow_changes`](crate::Replica::follow_changes).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Followed {
    /// Every key it follows: it starts now, or the replica's state was
    /// replaced or split since it last took, so what it built before no
    /// longer holds. Changes are kept from here on.
    Everything,
    /// The keys changed since the follower last took, in order.
    Keys(Vec<Vec<u8>>),
}

/// What each keeps up with who follows a replica's changes.
#[derive(Debug)]
pub(super) struct Feeds {
    keys: Feed,
    words: Feed,
}

impl Default for Feeds {
    /// No one follows anything.
    fn default() -> Self {
        let [keys, words] = [Following::Keys, Following::Words].map(Feed::of);
        Self { keys, words }
    }
}

impl Feeds {
    /// The one of who follows `following`.
    pub(super) const fn of(&mut self, following: Following) -> &mut Feed {
        match following {
            Following::Keys => &mut self.keys,
            Following::Words => &mut self.words,
        }
    }

    /// Notes what applying a command changed.
    pub(super) fn noted(&mut self, noted: Noted<'_>) {
        self.keys.noted(noted);
        self.words.noted(noted);
    }

    /// Notes that the state was replaced: every follower starts over.
    pub(super) fn lose(&mut self) {
        self.keys.lose();
        self.words.lose();
    }
}

/// The keys a replica changed: one by one, and by the span where the shard
/// gave them to another or took them.
#[derive(Debug, Default)]
pub(super) struct Changed {
    keys: BTreeSet<Vec<u8>>,
    handed: Spans,
}

/// The keys a replica changes that one follower takes.
#[derive(Debug)]
pub(super) struct Feed {
    of: Following,
    kept: Kept,
}

/// Whether a replica keeps the keys it changes, for a follower.
#[derive(Debug)]
enum Kept {
    /// No one follows: nothing is kept.
    Unfollowed,
    /// What changed since the follower last took.
    Following(Changed),
    /// The state was replaced since: the follower starts over.
    Lost,
}

impl Feed {
    /// The one of who follows `of`, once someone does.
    const fn of(of: Following) -> Self {
        let kept = Kept::Unfollowed;
        Self { of, kept }
    }

    /// Notes what applying a command changed: the keys it wrote, or gave
    /// to another shard or took from one.
    fn noted(&mut self, noted: Noted<'_>) {
        let Kept::Following(changed) = &mut self.kept else {
            return;
        };
        match noted {
            Noted::Key(key, _) | Noted::Wrote(key) if self.of.is_of(key) => {
                let _new = changed.keys.insert(key.to_vec());
            }
            Noted::Handed(span) => changed.handed.insert(span),
            Noted::Key(..) | _ => {}
        }
    }

    /// Notes that the state was replaced: a follower starts over.
    fn lose(&mut self) {
        if matches!(self.kept, Kept::Following(_)) {
            self.kept = Kept::Lost;
        }
    }

    /// What the follower takes now; it is followed from here on. `within`
    /// tells the keys followed that the state keeps in the spans that changed hands, or
    /// `None` when they cannot be read: the follower starts over then.
    pub(super) fn take(&mut self, within: impl FnOnce(&Spans) -> Option<Vec<Vec<u8>>>) -> Followed {
        let Kept::Following(Changed { mut keys, handed }) =
            mem::replace(&mut self.kept, Kept::Following(Changed::default()))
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
        self.kept = Kept::Unfollowed;
    }
}

#[cfg(test)]
mod tests {
    use oleaph_storage::{End, Noted, Span, Spans, Version};

    use super::{Feed, Feeds, Followed, Following};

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
        let mut feed = Feed::of(Following::Keys);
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
        let mut feed = Feed::of(Following::Keys);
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
    fn who_follows_words_takes_only_the_keys_that_tell_of_them() {
        let mut feeds = Feeds::default();
        let both = [Following::Keys, Following::Words];
        for following in both {
            assert_eq!(taken(feeds.of(following)), Followed::Everything);
        }
        let words = [0xFF, 0xFE, 0, 0, 0, 1, b'W', 0, 0, 0, 1, 0, 0, 0, 2].as_slice();
        for key in [b"a", words] {
            feeds.noted(Noted::Key(key, None));
        }
        let [keys, told] = both.map(|following| taken(feeds.of(following)));
        assert_eq!(keys, Followed::Keys(vec![b"a".to_vec(), words.to_vec()]));
        assert_eq!(told, Followed::Keys(vec![words.to_vec()]));
        feeds.of(Following::Keys).stop();
        assert_eq!(taken(feeds.of(Following::Words)), Followed::Keys(vec![]));
        feeds.lose();
        for following in both {
            assert_eq!(taken(feeds.of(following)), Followed::Everything);
        }
    }

    #[test]
    fn a_lost_or_stopped_feed_starts_over() {
        let mut feed = Feed::of(Following::Keys);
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
