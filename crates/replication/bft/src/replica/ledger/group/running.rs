//! Calls of a height that run while the one before it applies, and on.
//!
//! Whoever applies the height takes what each came to in its turn, and waits
//! for that one alone: those after it go on meanwhile, as Block-STM
//! ([arXiv 2203.06871](https://arxiv.org/abs/2203.06871)) has the first
//! transactions of a block commit while others still run. How long the longest
//! calls take thus holds neither height up.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::mem;
use std::sync::Arc;

use oleaph_storage::{Left, Tried};
use parking_lot::{Condvar, Mutex};

use crate::order::IngressId;

/// Calls that run in other threads, for whoever holds this. Once it is
/// dropped none runs any more.
#[derive(Debug)]
pub(super) struct Running(Arc<Board>);

/// What is to go on once calls ran, from what they wrote.
type Next = Box<dyn FnOnce(Left) + Send>;

/// Where some calls are.
#[derive(Debug, Default)]
pub(super) struct Board {
    came: Mutex<Came>,
    moved: Condvar,
}

/// What came of the calls so far.
#[derive(Debug, Default)]
struct Came {
    /// Those that are yet to run, once it is known which do.
    awaited: Option<BTreeSet<IngressId>>,
    tried: BTreeMap<IngressId, Tried>,
    pace: Pace,
}

/// Whether calls run.
enum Pace {
    /// They do, and then these go on.
    Runs(Vec<Next>),
    /// Nobody wants what they come to: none is to start.
    Halts(Vec<Next>),
    /// No more, and they wrote this.
    Ended(Left),
}

impl fmt::Debug for Pace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Runs(_) => "Runs",
            Self::Halts(_) => "Halts",
            Self::Ended(_) => "Ended",
        })
    }
}

impl Default for Pace {
    fn default() -> Self {
        Self::Runs(Vec::new())
    }
}

impl Running {
    /// Has `run` run calls in another thread, and tell the board of each,
    /// after those `before` it, if those still run. It is given what those
    /// left, or `left` if there are none, and gives what its own do.
    pub(super) fn start(
        (before, left): (Option<&Self>, Left),
        run: impl FnOnce(Left, &Board) -> Left + Send + 'static,
    ) -> Self {
        let board = Arc::new(Board::default());
        let ending = Ending(Arc::clone(&board));
        let next = Box::new(move |last| ending.end(|own| run(last, own)));
        match before {
            Some(before) => before.0.then(next),
            None => begin(next, left),
        }
        Self(board)
    }

    /// Whether whoever takes what the call that ingress `id` carries came to
    /// would wait for it.
    pub(super) fn awaits(&self, id: IngressId) -> bool {
        self.0.came.lock().awaits(id)
    }

    /// Takes out what the call that ingress `id` carries came to, once it
    /// ran: `None` if it is not one of them, or is to run in its turn.
    pub(super) fn take(&self, id: IngressId) -> Option<Tried> {
        let Board { came, moved } = &*self.0;
        let mut came = came.lock();
        while came.awaits(id) {
            moved.wait(&mut came);
        }
        let tried = came.tried.remove(&id);
        drop(came);
        tried
    }
}

impl Came {
    /// Whether it is yet to be told of the call that ingress `id` carries, as
    /// far as is known.
    fn awaits(&self, id: IngressId) -> bool {
        let may = self.awaited.as_ref().is_none_or(|ids| ids.contains(&id));
        may && !matches!(self.pace, Pace::Ended(_))
    }
}

/// None of them goes on, or holds what it ran on, once whoever held it is done
/// with it.
impl Drop for Running {
    fn drop(&mut self) {
        let Board { came, moved } = &*self.0;
        let mut came = came.lock();
        if let Pace::Runs(next) = &mut came.pace {
            came.pace = Pace::Halts(mem::take(next));
        }
        while !matches!(came.pace, Pace::Ended(_)) {
            moved.wait(&mut came);
        }
    }
}

impl Board {
    /// What each call that ran came to.
    pub(super) fn into_tried(self) -> BTreeMap<IngressId, Tried> {
        self.came.into_inner().tried
    }

    /// Learns which calls are to run.
    pub(super) fn awaits(&self, ids: impl IntoIterator<Item = IngressId>) {
        self.came.lock().awaited = Some(ids.into_iter().collect());
        let _woken = self.moved.notify_all();
    }

    /// Learns what the call that ingress `id` carries came to, `None` if it
    /// is to run in its turn.
    pub(super) fn learn(&self, id: IngressId, tried: Option<Tried>) {
        let mut came = self.came.lock();
        if let Some(awaited) = &mut came.awaited {
            let _ran = awaited.remove(&id);
        }
        came.tried.extend(tried.map(|tried| (id, tried)));
        drop(came);
        let _woken = self.moved.notify_all();
    }

    /// Whether another is to start.
    pub(super) fn goes_on(&self) -> bool {
        matches!(self.came.lock().pace, Pace::Runs(_))
    }

    /// Learns that no more run, of which those that did `left` this, unless it
    /// did before.
    fn end(&self, left: &Left) {
        let mut came = self.came.lock();
        let next = match &mut came.pace {
            Pace::Runs(next) | Pace::Halts(next) => mem::take(next),
            Pace::Ended(_) => return,
        };
        came.pace = Pace::Ended(left.clone());
        drop(came);
        let _woken = self.moved.notify_all();
        for one in next {
            begin(one, left.clone());
        }
    }

    /// Has `next` go on once all ran.
    fn then(&self, next: Next) {
        let mut came = self.came.lock();
        let left = match &mut came.pace {
            Pace::Runs(own) | Pace::Halts(own) => {
                own.push(next);
                return;
            }
            Pace::Ended(left) => left.clone(),
        };
        drop(came);
        begin(next, left);
    }
}

/// Has `next` go on in another thread from what was `left`.
fn begin(next: Next, left: Left) {
    oleaph_hands::start(move || next(left));
}

/// What tells a board that its calls ended, however they did.
struct Ending(Arc<Board>);

impl Ending {
    /// Once `run` gave what they left.
    fn end(self, run: impl FnOnce(&Board) -> Left) {
        let left = run(&self.0);
        self.0.end(&left);
    }
}

impl Drop for Ending {
    fn drop(&mut self) {
        self.0.end(&Left::default());
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Receiver, TryRecvError, channel};
    use std::thread;
    use std::time::Duration;

    use oleaph_crypto::Principal;
    use oleaph_storage::Left;

    use super::{Board, Running};
    use crate::fixture::caller;
    use crate::order::{Ingress, IngressId, Nonce};
    use crate::view::Time;

    fn id(nonce: u8) -> IngressId {
        let sender = Principal::of(&caller().verifying_key());
        Ingress::new(Time::new(9), Nonce::new([nonce; 16]), sender, Vec::new()).id()
    }

    fn start(before: Option<&Running>, run: impl FnOnce(&Board) + Send + 'static) -> Running {
        Running::start((before, Left::default()), |left, board| {
            run(board);
            left
        })
    }

    /// Whether what `own` tells of comes before long.
    fn comes(own: &Receiver<()>) -> bool {
        own.recv_timeout(Duration::from_secs(10)).is_ok()
    }

    #[test]
    fn a_call_is_taken_while_others_run() {
        let (go, goes) = channel();
        let running = start(None, move |board| {
            board.awaits([1, 2].map(id));
            board.learn(id(1), None);
            assert!(comes(&goes), "whoever takes the first does not wait");
            board.learn(id(2), None);
        });
        assert_eq!(running.take(id(1)), None);
        assert_eq!(running.take(id(3)), None, "it is not one of them");
        go.send(()).unwrap();
        assert_eq!(running.take(id(2)), None);
    }

    #[test]
    fn calls_run_once_those_before_them_did() {
        for waits in [true, false] {
            let ((go, goes), (tell, told)) = (channel(), channel());
            let (first, second) = (tell.clone(), tell);
            let before = start(None, move |_board| {
                assert!(comes(&goes));
                first.send(1).unwrap();
            });
            if !waits {
                go.send(()).unwrap();
                assert_eq!(before.take(id(1)), None, "once it ended");
            }
            let after = start(Some(&before), move |_board| second.send(2).unwrap());
            if waits {
                go.send(()).unwrap();
            }
            assert_eq!(after.take(id(1)), None);
            assert_eq!(told.iter().collect::<Vec<_>>(), [1, 2]);
        }
    }

    #[test]
    fn none_runs_once_nobody_wants_them() {
        let ((tell, told), (held, let_go)) = (channel(), channel::<()>());
        let running = start(None, move |board| {
            let _held = held;
            tell.send(board.goes_on()).unwrap();
            while board.goes_on() {
                thread::yield_now();
            }
        });
        assert_eq!(told.recv(), Ok(true));
        drop(running);
        assert_eq!(let_go.try_recv(), Err(TryRecvError::Disconnected));
    }

    #[test]
    fn nobody_waits_for_calls_that_panicked() {
        let running = start(None, |board| {
            board.awaits([id(1)]);
            panic!("as it is to");
        });
        assert_eq!(running.take(id(1)), None);
    }
}
