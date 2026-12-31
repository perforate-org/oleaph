//! Letting go of files without waiting for the file system.
//!
//! Whoever closes a file that has no name any more, or removes the name of one
//! that nobody has open, waits until all its space is free: some 75 ms for
//! 256 MiB in the page cache, and longer the larger it is.

use std::io;
use std::sync::LazyLock;
use std::sync::mpsc::{Sender, channel};
use std::thread;

use oleaph_hands::give_way;

/// What the thread that drops things is given.
type Dropped = Box<dyn Send>;

/// Leads to the thread that drops, one after another, what is given to it:
/// `None` when that could not be started.
static DROPS: LazyLock<Option<Sender<Dropped>>> = LazyLock::new(|| {
    let (gives, given) = channel::<Dropped>();
    let thread = thread::Builder::new().name("oleaph-drops".to_owned());
    let started = thread.spawn(move || {
        give_way();
        given.into_iter().for_each(drop);
    });
    started.is_ok().then_some(gives)
});

/// What is dropped on another thread, as that may take long, such as a file:
/// it is there until then.
#[derive(Debug)]
pub struct Apart<T: Send + 'static>(Option<T>);

impl<T: Send + 'static> Apart<T> {
    /// `held`, to be dropped apart.
    pub const fn new(held: T) -> Self {
        Self(Some(held))
    }

    /// What it holds.
    ///
    /// # Errors
    ///
    /// When it was dropped, which nobody can ask of it.
    pub fn get(&self) -> io::Result<&T> {
        let gone = || io::ErrorKind::NotFound.into();
        self.0.as_ref().ok_or_else(gone)
    }
}

impl<T: Send + 'static> Drop for Apart<T> {
    fn drop(&mut self) {
        let held = self.0.take();
        if let Some((held, drops)) = held.zip(DROPS.as_ref()) {
            // Were the thread gone, it would be dropped here.
            let _given = drops.send(Box::new(held));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Sender, channel};
    use std::thread::{self, ThreadId};

    use super::Apart;

    /// Says on which thread it is dropped.
    struct Tells(Sender<ThreadId>);

    impl Drop for Tells {
        fn drop(&mut self) {
            self.0.send(thread::current().id()).unwrap();
        }
    }

    #[test]
    fn what_is_apart_is_dropped_on_another_thread() {
        let (tells, told) = channel();
        let ids: Vec<ThreadId> = (0..2)
            .map(|_| {
                drop(Apart::new(Tells(tells.clone())));
                told.recv().unwrap()
            })
            .collect();
        assert_ne!(ids[0], thread::current().id());
        assert_eq!(ids[0], ids[1], "one for all");
    }

    #[test]
    fn it_gives_what_it_holds() {
        assert_eq!(*Apart::new(7).get().unwrap(), 7);
    }
}
