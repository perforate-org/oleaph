//! What is kept of the things made last, so that what is asked for again and
//! again is not made again each time.
//!
//! Applications ask few texts, each with other parameters, and planning one
//! costs more than all the rest of a short query. What such a thing comes to
//! depends on nothing but what it is made of, so one store serves every space.

use std::borrow::Borrow;
use std::collections::BTreeMap;
use std::mem;
use std::sync::{PoisonError, RwLock};

/// The most bytes of keys that one half of a [`Kept`] holds. A plan takes
/// some dozens of times as much as its text.
const MOST: usize = 1 << 16;

/// What things are kept by.
pub(super) trait Key: Ord {
    /// How many bytes it takes.
    fn length(&self) -> usize;
}

impl Key for [u8] {
    fn length(&self) -> usize {
        self.len()
    }
}

/// Things by what they are made of, those asked for longest ago forgotten.
///
/// It keeps them in two halves, so nothing tells in which order they were
/// asked for: what is new, or asked for again, goes into the young half. Once
/// that is full it is the old half, whose own things are forgotten.
#[derive(Debug)]
struct Halves<K, T> {
    young: BTreeMap<K, T>,
    old: BTreeMap<K, T>,
    /// How many bytes the keys of the young half take.
    length: usize,
}

impl<K: Ord, T: Clone> Halves<K, T> {
    /// Nothing.
    const fn new() -> Self {
        Self {
            young: BTreeMap::new(),
            old: BTreeMap::new(),
            length: 0,
        }
    }

    /// That of `key`, if it is in the young half: nothing is to be kept for
    /// it anew.
    fn young<Q: Ord + ?Sized>(&self, key: &Q) -> Option<T>
    where
        K: Borrow<Q>,
    {
        self.young.get(key).cloned()
    }

    /// That of `key`, if it is in the old half.
    fn old<Q: Ord + ?Sized>(&self, key: &Q) -> Option<T>
    where
        K: Borrow<Q>,
    {
        self.old.get(key).cloned()
    }

    /// Keeps `thing` for `key` in the young half, unless the key alone would
    /// fill it.
    fn keep<Q>(&mut self, key: &Q, thing: T)
    where
        K: Borrow<Q>,
        Q: Key + ToOwned<Owned = K> + ?Sized,
    {
        let length = key.length();
        if length > MOST || self.young.contains_key(key) {
            return;
        }
        let held = self.length.saturating_add(length);
        if held > MOST {
            self.old = mem::take(&mut self.young);
            self.length = length;
        } else {
            self.length = held;
        }
        let _none = self.young.insert(key.to_owned(), thing);
    }
}

/// Things by what they are made of, for whoever asks for them. A panic leaves
/// it whole.
#[derive(Debug)]
pub(super) struct Kept<K, T>(RwLock<Halves<K, T>>);

impl<K: Ord, T: Clone> Kept<K, T> {
    /// Nothing.
    pub(super) const fn new() -> Self {
        Self(RwLock::new(Halves::new()))
    }

    /// That of `key`, which `make` makes if it is not there.
    pub(super) fn by<Q, E>(&self, key: &Q, make: impl FnOnce() -> Result<T, E>) -> Result<T, E>
    where
        K: Borrow<Q>,
        Q: Key + ToOwned<Owned = K> + ?Sized,
    {
        let old = {
            let kept = self.0.read().unwrap_or_else(PoisonError::into_inner);
            if let Some(young) = kept.young(key) {
                return Ok(young);
            }
            kept.old(key)
        };
        let thing = old.map_or_else(make, Ok)?;
        self.0
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .keep(key, thing.clone());
        Ok(thing)
    }
}

#[cfg(test)]
mod tests {
    use super::{Halves, Kept, MOST};
    use crate::parsed::text::Text;

    /// A text of a quarter of what a half holds, told apart by `name`.
    fn quarter(name: char) -> Text {
        Text::gql(name.to_string().repeat(MOST >> 2))
    }

    #[test]
    fn what_is_asked_for_longest_ago_is_forgotten() {
        let mut kept = Halves::new();
        for name in ['a', 'b', 'c', 'd'] {
            kept.keep(&quarter(name), name);
        }
        assert_eq!(kept.young(&quarter('a')), Some('a'), "a half is just full");
        assert_eq!(kept.old(&quarter('a')), None, "it is in one half");

        kept.keep(&quarter('e'), 'e');
        assert_eq!(kept.young(&quarter('a')), None, "the full half is old");
        assert_eq!(kept.old(&quarter('a')), Some('a'), "and still there");
        assert_eq!(kept.young(&quarter('e')), Some('e'), "a new one is young");

        // It is asked for again, and three more fill the half.
        for name in ['a', 'f', 'g', 'h'] {
            kept.keep(&quarter(name), name);
        }
        assert_eq!(kept.old(&quarter('a')), Some('a'), "it stays for longer");
        assert_eq!(kept.old(&quarter('b')), None, "than one asked for once");
    }

    #[test]
    fn a_text_is_counted_once() {
        let mut kept = Halves::new();
        for _ in 0..5 {
            kept.keep(&quarter('a'), 1);
        }
        kept.keep(&quarter('b'), 2);
        assert_eq!(kept.young(&quarter('a')), Some(1));
        let other = Text::sql(quarter('a').as_str());
        assert_eq!(kept.young(&other), None, "it is in another language");
    }

    #[test]
    fn a_text_that_fills_a_half_alone_is_not_kept() {
        let mut kept = Halves::new();
        let most = Text::gql("a".repeat(MOST));
        let more = Text::gql("a".repeat(MOST + 1));
        kept.keep(&most, 1);
        kept.keep(&more, 2);
        assert_eq!(kept.young(&most), Some(1), "one that just fits");
        assert_eq!(kept.young(&more), None, "one that does not");
    }

    #[test]
    fn bytes_count_as_many_as_they_are() {
        let mut kept = Halves::new();
        let [most, more] = [MOST, MOST + 1].map(|length| vec![0_u8; length]);
        kept.keep(most.as_slice(), 1);
        kept.keep(more.as_slice(), 2);
        assert_eq!(kept.young(most.as_slice()), Some(1), "that just fits");
        assert_eq!(kept.young(more.as_slice()), None, "that does not");
    }

    #[test]
    fn a_thing_is_made_once_while_it_is_kept() {
        let kept = Kept::new();
        let by = |name, thing: u8| kept.by(&quarter(name), || Ok::<_, &str>(thing));
        assert_eq!(kept.by(&quarter('a'), || Err("no")), Err("no"));
        assert_eq!(by('a', 1), Ok(1), "it is asked for again");
        for name in ['b', 'c', 'd', 'e'] {
            assert_eq!(by(name, 2), Ok(2));
        }
        assert_eq!(by('a', 3), Ok(1), "it is still in the old half");
        for name in ['f', 'g', 'h', 'i', 'j', 'k', 'l'] {
            assert_eq!(by(name, 4), Ok(4));
        }
        assert_eq!(by('a', 5), Ok(5), "it was asked for longest ago");
    }
}
