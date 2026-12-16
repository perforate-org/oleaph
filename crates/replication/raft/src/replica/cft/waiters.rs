//! Callers that wait for keys to be written, as a client blocked on an
//! empty list waits for a push. The leader keeps them in memory, outside
//! the shard's history: a replica that stops leading wakes none, and they
//! ask again elsewhere once their wait runs out.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll};

use futures_util::task::AtomicWaker;
use oleaph_storage::Reach;
use parking_lot::Mutex;

/// The callers waiting on a replica, each for some keys.
#[derive(Debug, Default)]
pub(crate) struct Waiters(Mutex<Vec<Waiter>>);

/// One caller, and the keys it waits for.
#[derive(Debug)]
struct Waiter {
    keys: Vec<Vec<u8>>,
    bell: Arc<Bell>,
}

/// What wakes a caller: rung once.
#[derive(Debug, Default)]
struct Bell {
    rung: AtomicBool,
    waker: AtomicWaker,
}

/// The keys from the first a write touched to its last.
#[derive(Debug)]
pub(crate) struct Touched(Option<(Vec<u8>, Option<Vec<u8>>)>);

impl Touched {
    /// The keys `reach` spans, if any.
    pub(crate) fn of(reach: Option<Reach<'_>>) -> Self {
        Self(reach.map(|reach| (reach.first().to_vec(), reach.last().map(<[u8]>::to_vec))))
    }

    fn holds(&self, key: &[u8]) -> bool {
        self.0.as_ref().is_some_and(|(first, last)| {
            first.as_slice() <= key && last.as_ref().is_none_or(|last| key <= last.as_slice())
        })
    }
}

impl Waiters {
    /// Waits until a write that touches one of `keys` applied. It waits
    /// from now on, not from its first poll, so that a caller may read
    /// the keys after it asks and miss no write between.
    pub(crate) fn wait(&self, keys: &[Vec<u8>]) -> Written {
        let bell = Arc::new(Bell::default());
        let waiter = Waiter {
            keys: keys.to_vec(),
            bell: Arc::clone(&bell),
        };
        {
            let mut waiters = self.0.lock();
            waiters.retain(Waiter::awaited);
            waiters.push(waiter);
        }
        Written(bell)
    }

    /// Wakes those that wait for keys `touched` holds, now that the write
    /// applied, and forgets them.
    pub(crate) fn wrote(&self, touched: &Touched) {
        if touched.0.is_none() {
            return;
        }
        self.0.lock().retain(|waiter| {
            let woken = waiter.keys.iter().any(|key| touched.holds(key));
            if woken {
                waiter.bell.rung.store(true, Ordering::Release);
                waiter.bell.waker.wake();
            }
            !woken && waiter.awaited()
        });
    }
}

impl Waiter {
    /// Whether its caller still waits: it dropped its [`Written`] else.
    fn awaited(&self) -> bool {
        Arc::strong_count(&self.bell) > 1
    }
}

/// A wait [`Waiters::wait`] began: done once a write touched its keys.
#[derive(Debug)]
pub(crate) struct Written(Arc<Bell>);

impl Future for Written {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        self.0.waker.register(cx.waker());
        if self.0.rung.load(Ordering::Acquire) {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }
}

#[cfg(test)]
mod tests {
    use futures_util::FutureExt as _;
    use oleaph_storage::Reach;

    use super::{Touched, Waiters};

    fn touched(keys: &[&[u8]]) -> Touched {
        Touched::of(Reach::of(keys.iter().copied()))
    }

    #[test]
    fn a_write_wakes_those_that_wait_for_a_key_it_touches() {
        let waiters = Waiters::default();
        let mut far = waiters.wait(&[b"z".to_vec()]);
        let mut near = waiters.wait(&[b"a".to_vec(), b"c".to_vec()]);
        waiters.wrote(&touched(&[]));
        waiters.wrote(&touched(&[b"b"]));
        assert_eq!(
            (&mut near).now_or_never(),
            None,
            "b is not a key it waits for"
        );
        waiters.wrote(&touched(&[b"b", b"d"]));
        assert_eq!(
            (&mut near).now_or_never(),
            Some(()),
            "c lies between b and d"
        );
        assert_eq!((&mut far).now_or_never(), None, "z does not");
        assert_eq!(waiters.0.lock().len(), 1, "a woken caller is forgotten");
        drop(far);
        drop(waiters.wait(&[b"y".to_vec()]));
        assert_eq!(waiters.0.lock().len(), 1, "a caller that left is forgotten");
        waiters.wrote(&touched(&[b"z"]));
        assert!(waiters.0.lock().is_empty(), "so is one that left since");
    }
}
