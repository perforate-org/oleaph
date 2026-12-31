//! Which of the shards that splits of a replica's made its node has on disk.
//!
//! The new shard starts at once, from what the split left in memory: the node
//! writes that behind. Until it did, only the shard it split from can make the
//! new one again, from the state it kept before the split and the blocks since.
//! So whoever writes a state of after the split waits for the new shard to be on
//! disk first ([`Births::wait`]): a node that stops at any moment starts again
//! either before the split or with the new shard.
//!
//! The new shard goes by files of the one it split from, too, until it has them
//! itself: those stay as long as anyone holds it as it was handed on
//! ([`Births::are_over`]).

use std::io;
use std::sync::{Arc, Weak};

use parking_lot::{Condvar, Mutex};

/// What became of a new shard at the node it was handed to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Fate {
    /// It is on disk, or is never to run there.
    Kept,
    /// The node will not have it on disk before it starts again.
    Lost,
}

/// Where the fate of a new shard is told.
#[derive(Debug, Default)]
struct Word {
    fate: Mutex<Option<Fate>>,
    told: Condvar,
}

impl Word {
    /// Tells `fate`: the first told stays.
    fn tell(&self, fate: Fate) {
        let mut told = self.fate.lock();
        let _fate = told.get_or_insert(fate);
        drop(told);
        let _woken = self.told.notify_all();
    }

    /// Whether it was told that the shard is on disk.
    fn is_kept(&self) -> bool {
        *self.fate.lock() == Some(Fate::Kept)
    }

    fn wait(&self) -> Fate {
        let mut fate = self.fate.lock();
        loop {
            if let Some(fate) = *fate {
                return fate;
            }
            self.told.wait(&mut fate);
        }
    }
}

/// What all who hold a new shard as it was handed on share.
#[derive(Debug, Default)]
struct Hold(Arc<Word>);

impl Drop for Hold {
    /// One that nobody holds any more, nobody will write.
    fn drop(&mut self) {
        self.0.tell(Fate::Lost);
    }
}

/// The part of a new shard that says what became of it, if a replica is to
/// know. It is no part of what the shard is: any two are equal.
#[derive(Debug, Clone, Default)]
pub(crate) struct Birthmark(Option<Arc<Hold>>);

impl Birthmark {
    /// A mark, and the birth it is of.
    pub(crate) fn new() -> (Self, Birth) {
        let hold = Hold::default();
        let word = Arc::clone(&hold.0);
        let hold = Arc::new(hold);
        let held = Arc::downgrade(&hold);
        (Self(Some(hold)), Birth { word, held })
    }

    /// Tells the replica that handed the shard on what became of it.
    pub(crate) fn tell(&self, fate: Fate) {
        if let Some(hold) = &self.0 {
            hold.0.tell(fate);
        }
    }
}

impl PartialEq for Birthmark {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl Eq for Birthmark {}

/// A new shard, as the replica that handed it on knows it.
#[derive(Debug, Clone)]
pub(crate) struct Birth {
    word: Arc<Word>,
    held: Weak<Hold>,
}

/// The new shards a replica handed on that its node may not have on disk yet,
/// or that go by its files.
#[derive(Debug, Clone, Default)]
pub(crate) struct Births(Vec<Birth>);

impl Births {
    /// Those, and `birth`.
    pub(crate) fn add(&mut self, birth: Birth) {
        self.0.push(birth);
    }

    /// Waits until each is on disk.
    ///
    /// # Errors
    ///
    /// When one never will be.
    pub(crate) fn wait(&self) -> io::Result<()> {
        if self.0.iter().any(|birth| birth.word.wait() == Fate::Lost) {
            return Err(io::Error::other(
                "a shard split off is not on disk: the split is to run again",
            ));
        }
        Ok(())
    }

    /// Whether each is on disk, and nobody holds it as it was handed on:
    /// those that are, it forgets.
    pub(crate) fn are_over(&mut self) -> bool {
        self.0
            .retain(|birth| !birth.word.is_kept() || birth.held.strong_count() > 0);
        self.0.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use std::thread;

    use super::{Birthmark, Births, Fate};

    #[test]
    fn a_birth_is_over_once_it_is_kept_and_nobody_holds_it() {
        let (mark, birth) = Birthmark::new();
        let mut births = Births::default();
        births.wait().unwrap();
        assert!(births.are_over(), "there is none");
        births.add(birth);
        assert!(!births.are_over(), "not kept");
        let waits = births.clone();
        let waiting = thread::spawn(move || waits.wait());
        let other = mark.clone();
        mark.tell(Fate::Kept);
        waiting.join().unwrap().unwrap();
        drop(mark);
        assert!(!births.are_over(), "one holds it");
        drop(other);
        assert!(births.are_over());
        births.wait().unwrap();
    }

    #[test]
    fn a_birth_nobody_kept_is_lost() {
        for told in [Some(Fate::Lost), None] {
            let (mark, birth) = Birthmark::new();
            let mut births = Births::default();
            births.add(birth);
            if let Some(fate) = told {
                mark.tell(fate);
                mark.tell(Fate::Kept);
            }
            drop(mark);
            assert!(births.wait().is_err(), "{told:?}");
            assert!(!births.are_over(), "{told:?}");
        }
    }

    #[test]
    fn a_mark_is_no_part_of_what_a_shard_is() {
        assert_eq!(Birthmark::new().0, Birthmark::default());
        Birthmark::default().tell(Fate::Kept);
    }
}
