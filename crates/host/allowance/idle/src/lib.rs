//! What a thread does before it waits: it lets go of memory it no longer uses.
//!
//! The allocator gives each thread pages of its own. What another thread frees
//! in one stays with the thread whose page it is until that one asks for more,
//! or collects. A thread that takes messages in and hands them to others does
//! so seldom: with a graph of a million edges, the threads of a node kept some
//! 36 MB in pages with nothing left in them.
//!
//! Only a program knows its allocator, so the program says how one is asked to
//! collect ([`collecting_by`]). Until it does, as in the clients of other
//! languages, nothing here lets go of anything. This crate links no allocator
//! itself: musl refuses to load a library that holds mimalloc, as its
//! thread-local storage has to be there when the program starts.
//!
//! A thread that carries more than its caller also says so before it waits for
//! long: see [`Patience`].

use std::cell::Cell;
use std::sync::OnceLock;
use std::sync::mpsc::{Receiver, RecvError, RecvTimeoutError};
use std::time::{Duration, Instant};

pub use self::patience::Patience;

mod patience;

/// How long a thread keeps what others let go of at most, if it goes on
/// waking up. To look through a thousand pages takes some 5 µs.
const KEPT: Duration = Duration::from_millis(100);

/// How the program's allocator is asked to look through the pages of a thread.
static COLLECT: OnceLock<fn()> = OnceLock::new();

/// Has `collect` let go of the memory that the thread which calls it holds and
/// nothing uses, from now on; what was said first stays.
pub fn collecting_by(collect: fn()) {
    let _first = COLLECT.get_or_init(|| collect);
}

thread_local! {
    /// When this thread last looked for what to let go of.
    static LOOKED: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// Lets go of the memory that this thread holds and nothing uses, unless it
/// did so just now. To be called where a thread is about to wait.
pub fn tidy() {
    let now = Instant::now();
    let since = LOOKED.get().map(|at| now.saturating_duration_since(at));
    if is_due(since) {
        LOOKED.set(Some(now));
        collect();
    }
}

/// The next that comes `from` other threads, for which this one is tidy.
///
/// It lets go of the memory it holds and nothing uses as [`tidy`] says, and
/// once more when nothing came for a while, as others may have freed some of
/// it by then.
///
/// # Errors
///
/// When none will come any more.
pub fn next<T>(from: &Receiver<T>) -> Result<T, RecvError> {
    tidy();
    match from.recv_timeout(KEPT) {
        Ok(next) => Ok(next),
        Err(RecvTimeoutError::Disconnected) => Err(RecvError),
        Err(RecvTimeoutError::Timeout) => {
            collect();
            from.recv()
        }
    }
}

/// Whether a thread is to look again that last did `since`, if ever.
fn is_due(since: Option<Duration>) -> bool {
    since.is_none_or(|since| since >= KEPT)
}

/// Has the allocator look through the pages of this thread, if the program said
/// how.
fn collect() {
    if let Some(collect) = COLLECT.get() {
        collect();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::thread;

    use mimalloc::MiMalloc;

    use super::*;

    #[global_allocator]
    static ALLOCATOR: MiMalloc = MiMalloc;

    /// How many pages the allocator has given to threads.
    fn pages() -> u64 {
        let told = MiMalloc::stats_json().unwrap();
        let of_pages = told.to_str().unwrap().split_once("\"pages\":").unwrap().1;
        let current = of_pages.split_once("\"current\":").unwrap().1;
        let number: String = current
            .trim_start()
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        number.parse().unwrap()
    }

    #[test]
    fn what_others_freed_is_let_go_of() {
        // Of each size too few to fill a page, which would leave this thread.
        let sizes = [12_000, 16_000, 24_000, 32_000, 48_000, 64_000];
        let taken: Vec<Vec<u8>> = sizes.iter().map(|size| vec![1; *size]).collect();
        thread::spawn(move || drop(taken)).join().unwrap();
        let before = pages();
        #[expect(unsafe_code, reason = "the allocator is written in C")]
        // SAFETY: it takes no pointer, and may be called from any thread.
        collecting_by(|| unsafe { libmimalloc_sys::mi_collect(false) });
        tidy();
        let after = pages();
        assert!(after + 3 < before, "{before} pages, then {after}");
    }

    #[test]
    fn a_thread_does_not_look_again_at_once() {
        assert!(is_due(None), "it never did");
        assert!(!is_due(Some(Duration::from_millis(99))), "it just did");
        assert!(is_due(Some(KEPT)), "a while went by");
    }

    #[test]
    fn what_comes_is_handed_on_until_none_does() {
        let (to, from) = mpsc::channel();
        to.send(1).unwrap();
        to.send(2).unwrap();
        drop(to);
        assert_eq!(next(&from), Ok(1));
        assert_eq!(next(&from), Ok(2));
        assert_eq!(next(&from), Err(RecvError));
    }
}
