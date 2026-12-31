//! Lists that others share the parts of, whose last holder does not wait for
//! them to be freed.

// Nothing goes on beside where there are no replicas.
#[cfg(not(feature = "replica"))]
use std::mem::drop as free;
use std::ops::{Deref, DerefMut};
use std::sync::Arc;

#[cfg(feature = "replica")]
use oleaph_wal::disk::drop_apart as free;

/// How many parts are freed where the list is dropped: a few hundred pages
/// each, so well under a millisecond of them.
const FEW: usize = 16;

/// A part of a list, which may be shared.
pub(in crate::partitions) trait Part: Send + 'static {
    /// Whether dropping it frees what it holds.
    fn is_last(&self) -> bool;
}

impl<T: Send + Sync + 'static> Part for Arc<T> {
    fn is_last(&self) -> bool {
        Self::strong_count(self) == 1
    }
}

impl<P: Part> Part for Option<P> {
    fn is_last(&self) -> bool {
        self.as_ref().is_some_and(P::is_last)
    }
}

/// A list of parts that others may share. Dropping it frees those that none
/// does, beside whoever drops it if they are many: the graph of a whole that
/// both sides of a cut are done with is as large as a shard may be.
#[derive(Debug, Clone)]
pub(in crate::partitions) struct Aside<P: Part>(Vec<P>);

impl<P: Part> Default for Aside<P> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<P: Part> Deref for Aside<P> {
    type Target = Vec<P>;

    fn deref(&self) -> &Vec<P> {
        &self.0
    }
}

impl<P: Part> DerefMut for Aside<P> {
    fn deref_mut(&mut self) -> &mut Vec<P> {
        &mut self.0
    }
}

impl<P: Part> Drop for Aside<P> {
    fn drop(&mut self) {
        let freed = self.0.iter().filter(|part| part.is_last());
        if freed.take(FEW).count() == FEW {
            free(std::mem::take(&mut self.0));
        }
    }
}

#[cfg(all(test, feature = "replica"))]
mod tests {
    use std::sync::Arc;
    use std::sync::mpsc::{Receiver, Sender, channel};
    use std::thread::{self, ThreadId};

    use super::{Aside, FEW};

    /// Says on which thread it is dropped.
    struct Tells(Sender<ThreadId>);

    impl Drop for Tells {
        fn drop(&mut self) {
            // Nobody may listen any more.
            let _told = self.0.send(thread::current().id());
        }
    }

    fn list(parts: usize) -> (Aside<Option<Arc<Tells>>>, Receiver<ThreadId>) {
        let (tells, told) = channel();
        let mut list = Aside::default();
        list.push(None);
        list.extend((0..parts).map(|_| Some(Arc::new(Tells(tells.clone())))));
        (list, told)
    }

    #[test]
    fn many_parts_are_freed_beside_and_few_at_once() {
        let here = thread::current().id();
        let (few, told) = list(FEW - 1);
        drop(few);
        assert_eq!(told.try_iter().filter(|on| *on == here).count(), FEW - 1);
        let (many, tells) = list(FEW);
        drop(many);
        let on: Vec<ThreadId> = tells.iter().collect();
        assert_eq!(on.len(), FEW);
        assert!(on.iter().all(|on| *on != here), "on another thread");
    }

    #[test]
    fn parts_that_others_share_are_left_to_them() {
        let here = thread::current().id();
        let (one, told) = list(FEW);
        let other = one.clone();
        drop(one);
        assert_eq!(told.try_iter().count(), 0, "the other has them all");
        let mut some = other.clone();
        some.truncate(3);
        drop(other);
        assert_eq!(told.try_iter().filter(|on| *on == here).count(), FEW - 2);
        drop(some);
        assert_eq!(told.iter().count(), 2);
    }
}
