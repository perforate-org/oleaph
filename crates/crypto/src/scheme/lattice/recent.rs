//! The expanded public keys lately used, in as much memory as is worth it.
//!
//! An expanded ML-DSA-65 key takes 36 KiB and some 80 µs to make, five
//! times as long as a signature takes to check with it. By the rule that
//! weighs what memory costs against what it saves (Gray and Putzolu's "five
//! minute rule", 1987), it is worth keeping for a user that signs every few
//! seconds. Every member checks the requests of all users, so thousands may
//! be such.

use std::collections::VecDeque;
use std::collections::btree_map::{BTreeMap, Entry};
use std::sync::Arc;

/// How much memory the keys of one parameter set take at most: 128 MiB,
/// 3,600 of ML-DSA-65. It is taken only as so many are used.
const ROOM: usize = 134_217_728;

/// What names a key: the hash of its encoding.
type Name = [u8; 32];

/// Whether a key was used since its turn to go last came.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Since {
    Unused,
    Used,
}

struct Held<K> {
    key: Arc<K>,
    since: Since,
}

/// Expanded keys, by name. When there is no room for another, the one that
/// came first goes, but one used since then is passed over once, as if it
/// came just now (CLOCK): about what letting the least lately used go does,
/// while using one only marks it.
pub(crate) struct Recent<K> {
    held: BTreeMap<Name, Held<K>>,
    /// The names of those in `held`, the next to go first.
    turns: VecDeque<Name>,
    /// How many are held at most.
    most: usize,
}

impl<K> Recent<K> {
    /// None yet, and [`ROOM`] for more.
    pub(super) const fn new() -> Self {
        Self::of(match ROOM.checked_div(size_of::<K>()) {
            Some(most) => most,
            None => usize::MAX,
        })
    }

    /// None yet, and room for `most`.
    const fn of(most: usize) -> Self {
        Self {
            held: BTreeMap::new(),
            turns: VecDeque::new(),
            most,
        }
    }

    /// The key called `name`, if it is held.
    pub(super) fn get(&mut self, name: &Name) -> Option<Arc<K>> {
        let held = self.held.get_mut(name)?;
        held.since = Since::Used;
        Some(Arc::clone(&held.key))
    }

    /// Keeps `key`, called `name`, and returns the key that is held no
    /// longer in its place, for the caller to drop once others may go on.
    pub(super) fn keep(&mut self, name: Name, key: Arc<K>) -> Option<Arc<K>> {
        let gone = if self.turns.len() < self.most {
            None
        } else {
            self.let_go()
        };
        match self.held.entry(name) {
            // Another thread expanded it meanwhile.
            Entry::Occupied(_) => {}
            Entry::Vacant(place) => {
                let since = Since::Unused;
                let _new = place.insert(Held { key, since });
                self.turns.push_back(name);
            }
        }
        gone
    }

    /// Lets the key go whose turn it is.
    fn let_go(&mut self) -> Option<Arc<K>> {
        // Each that is passed over is unused from then on, so after as many
        // the first one's turn comes again, and it goes.
        for _ in 0..=self.turns.len() {
            let name = self.turns.pop_front()?;
            match self.held.get_mut(&name) {
                Some(held) if held.since == Since::Used => {
                    held.since = Since::Unused;
                    self.turns.push_back(name);
                }
                Some(_) | None => return self.held.remove(&name).map(|held| held.key),
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{ROOM, Recent};

    /// The names of the keys `recent` holds, each of one letter.
    fn names(recent: &Recent<u8>) -> String {
        let held = recent.held.iter();
        assert_eq!(recent.turns.len(), recent.held.len(), "a turn each");
        held.map(|(name, held)| {
            assert_eq!(name, &[*held.key; 32], "its own key");
            char::from(*held.key)
        })
        .collect()
    }

    fn keep(recent: &mut Recent<u8>, name: u8) -> Option<char> {
        let gone = recent.keep([name; 32], Arc::new(name));
        gone.map(|key| char::from(*key))
    }

    #[test]
    fn the_first_to_come_goes_unless_it_was_used() {
        let mut recent = Recent::of(3);
        assert!(recent.get(&[b'a'; 32]).is_none(), "none yet");
        for name in *b"abc" {
            assert_eq!(keep(&mut recent, name), None, "there is room");
        }
        assert_eq!(names(&recent), "abc");
        assert_eq!(recent.get(&[b'a'; 32]).as_deref(), Some(&b'a'));
        assert_eq!(keep(&mut recent, b'd'), Some('b'), "a was used");
        assert_eq!(names(&recent), "acd");
        assert_eq!(keep(&mut recent, b'e'), Some('c'));
        assert_eq!(keep(&mut recent, b'f'), Some('a'), "not used since");
        assert_eq!(names(&recent), "def");
    }

    #[test]
    fn one_goes_even_if_all_were_used() {
        let mut recent = Recent::of(3);
        for name in *b"abc" {
            assert_eq!(keep(&mut recent, name), None);
        }
        for name in *b"cab" {
            assert!(recent.get(&[name; 32]).is_some(), "held");
        }
        assert_eq!(keep(&mut recent, b'd'), Some('a'));
        assert_eq!(names(&recent), "bcd");
    }

    #[test]
    fn a_key_kept_twice_is_held_once() {
        let mut recent = Recent::of(3);
        for name in *b"aab" {
            assert_eq!(keep(&mut recent, name), None);
        }
        assert_eq!(names(&recent), "ab");
    }

    #[test]
    fn the_keys_take_no_more_than_there_is_room_for() {
        type Large = [u8; 36_928];
        assert_eq!(Recent::<Large>::new().most, 3_634);
        assert!(3_634 * size_of::<Large>() <= ROOM, "all fit");
        assert_eq!(Recent::<()>::new().most, usize::MAX, "take none");
    }
}
