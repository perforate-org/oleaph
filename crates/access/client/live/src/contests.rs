//! Which of those that watch the same was alone in saying that it changed.

use std::collections::VecDeque;
use std::time::Duration;

use oleaph_storage::Deadline;
use parking_lot::Mutex;

use crate::doubts::Doubts;
use crate::ears::Post;

/// How many are open at most: the oldest are given up.
const MOST: usize = 1024;

/// How long one is open at most.
const LASTS: Duration = Duration::from_secs(10);

/// What some of those that watch it say changed, and the others not so far.
#[derive(Debug, Default)]
pub(crate) struct Contests(Mutex<VecDeque<Contest>>);

#[derive(Debug)]
struct Contest {
    posts: Vec<Post>,
    /// When it was looked at first: others that knew of the change then say so
    /// before they say that they told all up to that.
    since: Option<Deadline>,
}

/// How a contest stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    /// The others may still say the same.
    Open,
    /// They did.
    Shared,
    /// They say that nothing changed.
    Alone,
}

impl Contest {
    fn verdict(&mut self, now: Deadline) -> Verdict {
        let since = *self.since.get_or_insert(now);
        let mut others = self.posts.iter().filter(|post| post.end().is_none());
        let first = others.next();
        if first.is_none() {
            return Verdict::Shared;
        }
        let mut others = first.into_iter().chain(others);
        if others.all(|post| post.through() >= since) {
            Verdict::Alone
        } else if now.since(since) >= LASTS {
            Verdict::Shared
        } else {
            Verdict::Open
        }
    }
}

impl Contests {
    /// Takes `posts`, which watched the same for an answer that is of no use
    /// any more, if they do not all say that it changed.
    pub(crate) fn take(&self, posts: Vec<Post>) {
        let ended = posts.iter().filter(|post| post.end().is_some()).count();
        if ended == 0 || ended == posts.len() {
            return;
        }
        let mut all = self.0.lock();
        all.push_back(Contest { posts, since: None });
        let more = all.len().saturating_sub(MOST);
        let _former = all.drain(..more).count();
    }

    /// Closes those that are settled at `now`: whoever was alone is doubted.
    pub(crate) fn settle(&self, doubts: &Doubts, now: Deadline) {
        self.0.lock().retain_mut(|contest| {
            let verdict = contest.verdict(now);
            if verdict == Verdict::Alone {
                let ended = contest.posts.iter().filter(|post| post.end().is_some());
                ended.for_each(|post| doubts.alone(post.voice(), now));
            }
            verdict == Verdict::Open
        });
    }
}
