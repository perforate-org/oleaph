//! The bodies of scripts that a server keeps, those used last.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use oleaph_storage::Digest;

/// How many bytes of bodies a server keeps: past them, it forgets those that
/// nobody used for the longest. A client that asks for one by its digest then
/// is told that there is none, as by a Redis that began again, and sends it.
const MOST: usize = 67_108_864;

/// What a body holds beside its bytes, about.
const EACH: usize = 256;

/// Bodies by their digest.
#[derive(Debug, Default)]
pub(super) struct Bodies {
    held: HashMap<Digest, Held>,
    /// Those there are, by when each was used last.
    used: BTreeMap<u64, Digest>,
    /// When the last one was used.
    last: u64,
    bytes: usize,
}

#[derive(Debug)]
struct Held {
    body: Arc<[u8]>,
    used: u64,
}

impl Bodies {
    /// Keeps `body`, whose digest is `digest`, for now.
    pub(super) fn keep(&mut self, digest: Digest, body: Arc<[u8]>) {
        self.forget(digest);
        self.bytes = self.bytes.saturating_add(weight(&body));
        let used = self.now(digest);
        let _none = self.held.insert(digest, Held { body, used });
        while self.bytes > MOST
            && self.held.len() > 1
            && let Some((_, oldest)) = self.used.pop_first()
        {
            self.forget(oldest);
        }
    }

    /// The body of `digest`, if it is kept.
    pub(super) fn get(&mut self, digest: Digest) -> Option<Arc<[u8]>> {
        let before = self.held.get(&digest)?.used;
        let _it = self.used.remove(&before);
        let now = self.now(digest);
        let held = self.held.get_mut(&digest)?;
        held.used = now;
        Some(Arc::clone(&held.body))
    }

    /// Notes that `digest` is used now, after all others.
    fn now(&mut self, digest: Digest) -> u64 {
        self.last = self.last.saturating_add(1);
        let _none = self.used.insert(self.last, digest);
        self.last
    }

    fn forget(&mut self, digest: Digest) {
        if let Some(held) = self.held.remove(&digest) {
            let _before = self.used.remove(&held.used);
            self.bytes = self.bytes.saturating_sub(weight(&held.body));
        }
    }
}

const fn weight(body: &[u8]) -> usize {
    body.len().saturating_add(EACH)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use oleaph_storage::Digest;

    use super::{Bodies, EACH, MOST};

    /// A body of `length`, and its digest.
    fn body(length: usize, of: u8) -> (Digest, Arc<[u8]>) {
        let body = vec![of; length];
        (Digest::of(&body), Arc::from(body))
    }

    #[test]
    fn those_used_last_are_kept() {
        let mut bodies = Bodies::default();
        let third = MOST.div_euclid(3) - EACH;
        let of = [1, 2, 3, 4].map(|of| body(third, of));
        for (digest, body) in &of[..3] {
            bodies.keep(*digest, Arc::clone(body));
            bodies.keep(*digest, Arc::clone(body));
        }
        let kept = |of_these: &mut Bodies| of.each_ref().map(|(digest, _)| of_these.get(*digest));
        assert!(kept(&mut bodies)[..3].iter().all(Option::is_some), "fit");

        let _used = bodies.get(of[0].0);
        bodies.keep(of[3].0, Arc::clone(&of[3].1));
        let left = kept(&mut bodies).map(|body| body.is_some());
        assert_eq!(left, [true, false, true, true], "the second waited longest");
        assert_eq!(bodies.used.len(), 3);
        assert_eq!(bodies.bytes, 3 * (third + EACH));
    }

    #[test]
    fn one_is_kept_however_long() {
        let mut bodies = Bodies::default();
        let (short, long) = (body(1, 1), body(MOST, 2));
        bodies.keep(short.0, short.1);
        bodies.keep(long.0, long.1);
        assert!(bodies.get(short.0).is_none());
        assert!(bodies.get(long.0).is_some());
        assert_eq!((bodies.held.len(), bodies.used.len()), (1, 1));
    }

    #[test]
    fn as_many_are_kept_as_there_is_room_for() {
        let mut bodies = Bodies::default();
        let mut keep = |name: &[u8], length: usize| {
            let digest = Digest::of(name);
            bodies.keep(digest, vec![0; length].into());
            digest
        };
        let first = keep(b"first", 100);
        let second = keep(b"second", MOST - 100 - 2 * EACH);
        assert!(bodies.get(second).is_some());
        assert!(bodies.get(first).is_some(), "both fit to the byte");
        bodies.keep(Digest::of(b"third"), Vec::new().into());
        assert!(bodies.get(second).is_none(), "used the longest ago");
        assert!(bodies.get(first).is_some());
    }
}
