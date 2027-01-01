//! The keys a replica changed since a follower of its changes last took
//! them: how a replica's search index keeps up with its state.
//!
//! Unlike a [`Feed`](crate::Feed), what is kept for them is in memory alone, and
//! tells which keys changed, not when nor to what: they read that.

mod followable;

use std::collections::BTreeSet;
use std::mem;
use std::ops::Bound;

use oleaph_shard::ShardStateOn;
use oleaph_storage::{Keys, Noted, Span, Spans, group};

pub use followable::{Followable, Legible, Unread};

/// How many slots, and how many keys, one look for [`Following::Words`] goes
/// through: no command applies meanwhile.
const AT_ONCE: usize = 1024;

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
/// [`Followable::words_in`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Looked {
    /// Some of them, in order.
    pub keys: Vec<Vec<u8>>,
    /// Where to look on for the others; `None` once there are no more.
    pub next: Option<Vec<u8>>,
}

/// What a follower of a replica's changes takes: see [`Followable::follow`].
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

/// Those who follow a replica's changes, and what each of them has yet to take.
#[derive(Debug)]
pub struct Followers {
    keys: Follower,
    words: Follower,
}

impl Default for Followers {
    /// No one follows anything.
    fn default() -> Self {
        let [keys, words] = [Following::Keys, Following::Words].map(Follower::of);
        Self { keys, words }
    }
}

impl Followers {
    /// The one that follows `following`.
    const fn of(&mut self, following: Following) -> &mut Follower {
        match following {
            Following::Keys => &mut self.keys,
            Following::Words => &mut self.words,
        }
    }

    /// Notes what applying a command changed.
    pub fn noted(&mut self, noted: Noted<'_>) {
        self.keys.noted(noted);
        self.words.noted(noted);
    }

    /// Notes that the state was replaced: every follower starts over.
    pub fn lose(&mut self) {
        self.keys.lose();
        self.words.lose();
    }

    /// What the one that follows `following` takes now, of a replica whose state
    /// is `state`. That is followed from here on.
    pub fn take<M: Keys>(&mut self, following: Following, state: &ShardStateOn<M>) -> Followed {
        let follower = self.of(following);
        follower.take(|handed| keys_in(state, handed, following).ok())
    }

    /// Stops keeping what changes of `following`, until something follows that
    /// again.
    pub fn stop(&mut self, following: Following) {
        self.of(following).stop();
    }
}

impl Looked {
    /// Some of the keys of [`Following::Words`] in `span` with a value in `state`,
    /// whether or not its shard holds them.
    ///
    /// # Errors
    ///
    /// When the medium fails.
    pub fn at<M: Keys>(state: &ShardStateOn<M>, span: &Span) -> Result<Self, M::Error> {
        words_in(state, span, AT_ONCE)
    }
}

/// The keys of `following` in `spans` with a value in `state`, whether or not
/// its shard holds them.
fn keys_in<M: Keys>(
    state: &ShardStateOn<M>,
    spans: &Spans,
    following: Following,
) -> Result<Vec<Vec<u8>>, M::Error> {
    let mut keys = Vec::new();
    for span in spans.iter() {
        match following {
            Following::Words => keys.extend(words_in(state, &span, usize::MAX)?.keys),
            Following::Keys => {
                let (start, end) = (Bound::Included(span.start()), span.end().bound());
                for entry in state.kv().range(start, end) {
                    keys.push(entry?.0.into_owned());
                }
            }
        }
    }
    Ok(keys)
}

/// The keys of [`Following::Words`] in `span` with a value in `state`, as far
/// as it gets with a look at `most` partitions and as many keys.
fn words_in<M: Keys>(
    state: &ShardStateOn<M>,
    span: &Span,
    most: usize,
) -> Result<Looked, M::Error> {
    let toward = |key: &[u8]| group::toward_words(key).filter(|from| span.end().is_after(from));
    let mut keys = Vec::new();
    let mut next = toward(span.start());
    for _ in 0..most {
        let Some(from) = next.take() else { break };
        let range = state.kv().range(Bound::Included(&from), span.end().bound());
        for entry in range {
            let key = entry?.0.into_owned();
            if keys.len() >= most {
                return Ok(Looked {
                    keys,
                    next: toward(&key),
                });
            }
            if !group::tells_words(&key) {
                next = toward(&key);
                break;
            }
            keys.push(key);
        }
    }
    Ok(Looked { keys, next })
}

/// The keys a replica changed: one by one, and by the span where the shard
/// gave them to another or took them.
#[derive(Debug, Default)]
struct Changed {
    keys: BTreeSet<Vec<u8>>,
    handed: Spans,
}

/// The keys a replica changes that one follower takes.
#[derive(Debug)]
struct Follower {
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

impl Follower {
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
    fn take(&mut self, within: impl FnOnce(&Spans) -> Option<Vec<Vec<u8>>>) -> Followed {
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
    fn stop(&mut self) {
        self.kept = Kept::Unfollowed;
    }
}

#[cfg(test)]
mod tests {
    use oleaph_shard::{Shard, ShardState, ShardStateOn};
    use oleaph_storage::{Command, End, KvState, Noted, Outcome, Span, Spans, Version, WriteBatch};

    use super::{Followed, Follower, Followers, Following, Looked, keys_in, words_in};

    /// The state of a shard with a value at each of `keys`.
    fn holding(keys: &[Vec<u8>]) -> ShardState {
        let batch = keys.iter().cloned();
        let batch = batch.fold(WriteBatch::new(), |batch, key| batch.put(key, "x"));
        let mut kv = KvState::default();
        let applied = kv.apply(Version::new(1), Command::Kv(batch));
        assert!(matches!(applied, Ok(Outcome::Committed(_))), "{applied:?}");
        ShardStateOn::new(Shard::first(), kv)
    }

    #[test]
    fn the_keys_of_spans_handed_over_are_the_ones_held_inside() {
        let state = holding(&[vec![0], vec![1], vec![2], vec![3]]);
        let spans = Spans::from(&Span::new([1], End::Before(vec![3])).unwrap());
        let found = keys_in(&state, &spans, Following::Keys);
        assert_eq!(found.unwrap(), [[1], [2]]);
    }

    #[test]
    fn the_keys_that_tell_of_words_are_looked_for_past_the_others() {
        let beside = |vgp: u8, rest: &[u8]| [&[0xFF, 0xFE, 0, 0, 0, vgp], rest].concat();
        let words = |vgp: u8, node: u8| beside(vgp, &[b'W', node]);
        let told = [words(1, 1), words(1, 2), words(1, 3), words(4, 1)];
        let others = [
            vec![7],
            vec![0xFF, 0, 1, b'a'],
            beside(1, b"R"),
            beside(2, b"X"),
        ];
        let state = holding(&[&told[..], &others].concat());
        let all = Looked {
            keys: told.to_vec(),
            next: None,
        };
        assert_eq!(Looked::at(&state, &Span::FULL).unwrap(), all);
        let between = Span::new(words(1, 2), End::Before(words(4, 1))).unwrap();
        let [_, second, third, _] = told.clone();
        let within = vec![second, third];
        assert_eq!(Looked::at(&state, &between).unwrap().keys, within);
        let handed = keys_in(&state, &Spans::from(&between), Following::Words);
        assert_eq!(handed.unwrap(), within);
        let one = words_in(&state, &Span::FULL, 1).unwrap();
        let begun = beside(1, b"W");
        assert_eq!((one.keys, one.next), (Vec::new(), Some(begun)), "one look");
        for most in 1..9 {
            let (mut found, mut next) = (Vec::new(), Some(Vec::new()));
            while let Some(from) = next.take().filter(|_| found.len() < 20) {
                let span = Span::new(from, End::Unbounded).unwrap();
                let looked = words_in(&state, &span, most).unwrap();
                assert!(looked.keys.len() <= most, "{most} at a time");
                found.push(looked.keys);
                next = looked.next;
            }
            assert_eq!(found.concat(), told, "{most} at a time");
        }
    }

    /// What a follower of `follower` takes, when nothing changed hands.
    fn taken(follower: &mut Follower) -> Followed {
        follower.take(|handed| {
            assert_eq!(handed.iter().count(), 0, "nothing changed hands");
            Some(Vec::new())
        })
    }

    #[test]
    fn a_follower_takes_the_keys_of_a_span_that_changed_hands() {
        let span = Span::new("b", End::Before(b"d".to_vec())).unwrap();
        let mut follower = Follower::of(Following::Keys);
        let _all = taken(&mut follower);
        follower.noted(Noted::Key(b"c", None));
        follower.noted(Noted::Key(b"a", None));
        follower.noted(Noted::Handed(&span));
        let took = follower.take(|handed| {
            assert_eq!(*handed, Spans::from(&span));
            Some(vec![b"b".to_vec(), b"c".to_vec()])
        });
        let keys = [b"a", b"b", b"c"].map(|key| key.to_vec());
        assert_eq!(took, Followed::Keys(keys.to_vec()), "each once");
        follower.noted(Noted::Handed(&span));
        assert_eq!(follower.take(|_| None), Followed::Everything, "unreadable");
        assert_eq!(
            taken(&mut follower),
            Followed::Keys(Vec::new()),
            "followed on"
        );
    }

    #[test]
    fn a_follower_takes_everything_first_then_what_changed() {
        let mut follower = Follower::of(Following::Keys);
        follower.noted(Noted::Key(b"before", None));
        assert_eq!(taken(&mut follower), Followed::Everything);
        follower.noted(Noted::Key(b"b", None));
        follower.noted(Noted::Key(b"a", None));
        follower.noted(Noted::Key(b"b", None));
        assert_eq!(
            taken(&mut follower),
            Followed::Keys(vec![b"a".to_vec(), b"b".to_vec()])
        );
        follower.noted(Noted::Moment(Version::new(3)));
        assert_eq!(
            taken(&mut follower),
            Followed::Keys(Vec::new()),
            "a moment is no key"
        );
    }

    #[test]
    fn who_follows_words_takes_only_the_keys_that_tell_of_them() {
        let mut followers = Followers::default();
        let both = [Following::Keys, Following::Words];
        for following in both {
            assert_eq!(taken(followers.of(following)), Followed::Everything);
        }
        let words = [0xFF, 0xFE, 0, 0, 0, 1, b'W', 0, 0, 0, 1, 0, 0, 0, 2].as_slice();
        for key in [b"a", words] {
            followers.noted(Noted::Key(key, None));
        }
        let [keys, told] = both.map(|following| taken(followers.of(following)));
        assert_eq!(keys, Followed::Keys(vec![b"a".to_vec(), words.to_vec()]));
        assert_eq!(told, Followed::Keys(vec![words.to_vec()]));
        followers.stop(Following::Keys);
        followers.noted(Noted::Key(b"b", None));
        assert_eq!(
            taken(followers.of(Following::Words)),
            Followed::Keys(vec![])
        );
        followers.lose();
        for following in both {
            assert_eq!(taken(followers.of(following)), Followed::Everything);
        }
    }

    #[test]
    fn a_lost_or_stopped_follower_starts_over() {
        let mut follower = Follower::of(Following::Keys);
        follower.lose();
        assert_eq!(taken(&mut follower), Followed::Everything, "never followed");
        follower.noted(Noted::Key(b"a", None));
        follower.lose();
        follower.noted(Noted::Key(b"b", None));
        assert_eq!(taken(&mut follower), Followed::Everything, "lost");
        follower.stop();
        follower.noted(Noted::Key(b"c", None));
        assert_eq!(taken(&mut follower), Followed::Everything, "stopped");
    }
}
