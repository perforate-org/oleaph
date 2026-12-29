//! The bodies a process has: those held, and the last ones used of the others.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use crate::command::body::Digest;

/// How many bytes of bodies that none holds stay at most: the last one used
/// stays however long it is.
const LOOSE: usize = 64 << 20;

/// Whether a body put here was here before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Put {
    /// It was.
    Had,
    /// It is new.
    New,
}

/// Bodies by digest, and how many hold each.
#[derive(Debug, Default)]
pub(super) struct Shelves {
    bodies: HashMap<Digest, Arc<[u8]>>,
    /// How many hold each digest, for those that any does.
    holders: HashMap<Digest, usize>,
    /// The digests of the bodies that none holds, the last used last.
    loose: VecDeque<Digest>,
}

impl Shelves {
    /// Holds the body of `digest`, once it is here, until it is
    /// [released](Self::release) as often as it was held.
    pub(super) fn hold(&mut self, digest: Digest) {
        let holders = self.holders.entry(digest).or_default();
        *holders = holders.saturating_add(1);
        self.loose.retain(|loose| *loose != digest);
    }

    /// Undoes one [`Shelves::hold`] of `digest`.
    pub(super) fn release(&mut self, digest: Digest) {
        let left = self
            .holders
            .get(&digest)
            .map_or(0, |held| held.saturating_sub(1));
        if left > 0 {
            let _before = self.holders.insert(digest, left);
            return;
        }
        let _last = self.holders.remove(&digest);
        self.loosen(digest);
    }

    /// Puts `body` here as that of `digest`, unless it has one.
    pub(super) fn put(&mut self, digest: Digest, body: &Arc<[u8]>) -> Put {
        if self.bodies.contains_key(&digest) {
            return Put::Had;
        }
        let _none = self.bodies.insert(digest, Arc::clone(body));
        self.loosen(digest);
        Put::New
    }

    /// The body of `digest`, which is used now.
    pub(super) fn get(&mut self, digest: Digest) -> Option<Arc<[u8]>> {
        let body = self.bodies.get(&digest).cloned()?;
        self.loosen(digest);
        Some(body)
    }

    /// Whether any holds the body of `digest`.
    pub(super) fn is_held(&self, digest: Digest) -> bool {
        self.holders.contains_key(&digest)
    }

    /// Has the body of `digest`, if it is here and none holds it, be the last
    /// of the loose ones to go, and drops the first past [`LOOSE`].
    fn loosen(&mut self, digest: Digest) {
        if self.is_held(digest) || !self.bodies.contains_key(&digest) {
            return;
        }
        self.loose.retain(|loose| *loose != digest);
        self.loose.push_back(digest);
        let mut room = LOOSE;
        let bodies = &self.bodies;
        let fits = |loose: &&Digest| {
            let length = bodies.get(*loose).map_or(0, |body| body.len());
            let left = room.checked_sub(length);
            room = left.unwrap_or(0);
            left.is_some()
        };
        let stay = self.loose.iter().rev().take_while(fits).count().max(1);
        let go = self.loose.len().saturating_sub(stay);
        for gone in self.loose.drain(..go) {
            let _dropped = self.bodies.remove(&gone);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{LOOSE, Put, Shelves};
    use crate::command::body::Digest;

    /// A body of `len` bytes, by its digest, which `name` stands for.
    fn body(name: &[u8], len: usize) -> (Digest, Arc<[u8]>) {
        (Digest::component(name), vec![0; len].into())
    }

    #[test]
    fn the_last_used_of_the_loose_bodies_stay() {
        let mut shelves = Shelves::default();
        let half = LOOSE >> 1;
        let [(a, long), (b, _), (c, _)] = [b"a", b"b", b"c"].map(|name| body(name, half));
        assert_eq!(shelves.put(a, &long), Put::New);
        assert_eq!(shelves.put(b, &long), Put::New);
        assert_eq!(shelves.put(a, &long), Put::Had);
        assert!(shelves.get(a).is_some(), "both fit, and it is used last");
        assert_eq!(shelves.put(c, &long), Put::New);
        assert!(shelves.get(b).is_none(), "the first to go");
        assert!(shelves.get(a).is_some() && shelves.get(c).is_some());
        let (longer, bytes) = body(b"longer", LOOSE + 1);
        assert_eq!(shelves.put(longer, &bytes), Put::New);
        assert!(shelves.get(longer).is_some(), "the last stays");
        assert!(shelves.get(a).is_none() && shelves.get(c).is_none());
    }

    #[test]
    fn a_body_held_stays_until_each_holder_is_gone() {
        let mut shelves = Shelves::default();
        let (held, long) = body(b"held", LOOSE);
        let (other, _) = body(b"other", LOOSE);
        shelves.hold(held);
        shelves.hold(held);
        assert_eq!(shelves.put(held, &long), Put::New);
        assert_eq!(shelves.put(other, &long), Put::New);
        shelves.release(held);
        assert!(shelves.get(held).is_some(), "held once more");
        assert!(
            shelves.get(other).is_some(),
            "it takes no room of the loose"
        );
        shelves.release(held);
        assert!(shelves.get(other).is_none(), "the room is for one");
        assert!(shelves.get(held).is_some(), "loose now");
        shelves.hold(held);
        assert_eq!(shelves.put(other, &long), Put::New);
        assert!(shelves.get(held).is_some(), "held again");
        shelves.release(other);
        assert!(shelves.get(other).is_some(), "never held");
    }
}
