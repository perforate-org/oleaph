//! The words of apps on who signed in that the node heard lately: their shards
//! are not asked again for each request.

use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use oleaph_shard::SpaceId;
use oleaph_storage::Deadline;

/// How long a word counts that a space was found to take: someone who signs out
/// is signed in on the node for no longer.
const COUNTS: Duration = Duration::from_secs(10);

/// How many are kept at most: the shards are asked of others each time.
const MOST: usize = 65_536;

/// Which words which spaces take, each until it is to be looked at again.
#[derive(Debug, Default)]
pub(in crate::client) struct Words(Mutex<BTreeMap<Taken, Deadline>>);

/// The space, and the digest of the word.
type Taken = (SpaceId, [u8; 32]);

impl Words {
    /// Whether the space was found lately, as of `now`, to take the word.
    pub(in crate::client) fn has(&self, taken: &Taken, now: Deadline) -> bool {
        let all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.get(taken).is_some_and(|until| !until.has_passed(now))
    }

    /// Notes that the space takes the word, as it was asked at `now`.
    pub(in crate::client) fn note(&self, taken: Taken, now: Deadline) {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if all.len() >= MOST {
            all.retain(|_, until| !until.has_passed(now));
        }
        if all.len() < MOST {
            let _before = all.insert(taken, now.after(COUNTS));
        }
    }

    /// Has the shards be asked again whether the space takes the word.
    pub(in crate::client) fn forget(&self, taken: &Taken) {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let _until = all.remove(taken);
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use oleaph_shard::SpaceId;
    use oleaph_storage::Deadline;

    use super::{COUNTS, MOST, Words};

    #[test]
    fn a_word_counts_for_its_space_for_a_while() {
        let (words, now) = (Words::default(), Deadline::from_millis(5_000));
        let (space, other) = (SpaceId::new(3), SpaceId::new(4));
        words.note((space, [1; 32]), now);
        assert!(words.has(&(space, [1; 32]), now));
        assert!(!words.has(&(other, [1; 32]), now), "another space");
        assert!(!words.has(&(space, [2; 32]), now), "another word");
        let end = now.after(COUNTS);
        assert!(words.has(&(space, [1; 32]), end));
        let past = end.after(Duration::from_millis(1));
        assert!(!words.has(&(space, [1; 32]), past));
        words.forget(&(space, [1; 32]));
        assert!(!words.has(&(space, [1; 32]), now), "signed out");
    }

    #[test]
    fn a_full_list_makes_room_of_words_that_count_no_more() {
        let (words, now) = (Words::default(), Deadline::from_millis(5_000));
        let digest = |number: usize| {
            let mut digest = [0; 32];
            digest[..8].copy_from_slice(&u64::try_from(number).unwrap().to_le_bytes());
            digest
        };
        let space = SpaceId::new(3);
        for number in 0..=MOST {
            words.note((space, digest(number)), now);
        }
        assert!(words.has(&(space, digest(MOST - 1)), now));
        assert!(!words.has(&(space, digest(MOST)), now), "no room");
        let later = now.after(COUNTS).after(Duration::from_millis(1));
        words.note((space, digest(MOST)), later);
        assert!(words.has(&(space, digest(MOST)), later));
    }
}
