//! The bodies of the apps' Wasm components, by digest, for every shard of
//! this process.
//!
//! A shard's head names the version of each app by digest alone; the body
//! lives here once for the process, however many shards install it. An
//! [`Install`](crate::Install) of an app keeps its body here as it
//! applies. A replica that starts from a snapshot has the digests but not
//! the bodies, so it fetches each one it lacks from the source
//! [`fetch_modules_with`] gives, which waits until it has the body: every
//! replica runs the same body, never a different outcome.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use crate::command::call::Digest;

/// Where a process fetches the body of an app's component it does not
/// have: the meta shard's record of the apps, on a node.
pub trait Modules: Send + Sync {
    /// The body of `digest`, once it has it, or `None` when no body of
    /// `digest` is to be had at all.
    fn fetch(&self, digest: Digest) -> Option<Arc<[u8]>>;
}

/// The source of the bodies this process lacks.
static SOURCE: OnceLock<Arc<dyn Modules>> = OnceLock::new();

/// The bodies this process has.
static BODIES: OnceLock<Mutex<HashMap<Digest, Arc<[u8]>>>> = OnceLock::new();

/// Fetches the bodies of apps this process lacks from `source` from now
/// on. A process given none runs only the apps it saw installed.
///
/// # Errors
///
/// `source` back when the process has one already.
pub fn fetch_modules_with(source: Arc<dyn Modules>) -> Result<(), Arc<dyn Modules>> {
    SOURCE.set(source)
}

/// Keeps `body` as the body of `digest`.
pub(crate) fn keep(digest: Digest, body: Arc<[u8]>) {
    let _kept = bodies().entry(digest).or_insert(body);
}

/// The body of the app's component of `digest`: the one this process
/// has, or else the one its source fetches, if that is the body of
/// `digest`, which may wait for it.
#[must_use]
pub fn body(digest: Digest) -> Option<Arc<[u8]>> {
    if let Some(body) = had(digest) {
        return Some(body);
    }
    let fetched = SOURCE
        .get()?
        .fetch(digest)
        .filter(|body| Digest::of(body) == digest)?;
    keep(digest, Arc::clone(&fetched));
    Some(fetched)
}

/// The body of `digest`, if this process has it: none fetched.
pub(crate) fn had(digest: Digest) -> Option<Arc<[u8]>> {
    bodies().get(&digest).cloned()
}

/// The bodies, locked: a panic elsewhere while they were locked leaves
/// them whole, as each change is one insertion.
fn bodies() -> std::sync::MutexGuard<'static, HashMap<Digest, Arc<[u8]>>> {
    BODIES
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{Modules, body, fetch_modules_with, keep};
    use crate::command::call::Digest;

    const FETCHED: &[u8] = b"a body the source has";
    const FORGED: &[u8] = b"a body the source mistakes for another";

    /// Has FETCHED by its digest, and FORGED where another body should be.
    struct Source;

    impl Modules for Source {
        fn fetch(&self, digest: Digest) -> Option<Arc<[u8]>> {
            if digest == Digest::of(FETCHED) {
                Some(Arc::from(FETCHED))
            } else if digest == forged() {
                Some(Arc::from(FORGED))
            } else {
                None
            }
        }
    }

    fn forged() -> Digest {
        Digest::of(b"the body the source should have had")
    }

    #[test]
    fn a_body_kept_is_had_by_its_digest_alone() {
        let kept: Arc<[u8]> = Arc::from(&b"a body kept here"[..]);
        let digest = Digest::of(&kept);
        assert_eq!(body(Digest::of(b"a body never kept")), None);
        keep(digest, Arc::clone(&kept));
        assert_eq!(body(digest), Some(Arc::clone(&kept)));
    }

    #[test]
    fn a_body_lacking_is_fetched_from_the_source_only_if_its_digest_matches() {
        assert!(
            fetch_modules_with(Arc::new(Source)).is_ok(),
            "the only source"
        );
        assert_eq!(body(Digest::of(FETCHED)), Some(Arc::from(FETCHED)));
        assert_eq!(body(forged()), None, "another body than its digest's");
        assert_eq!(body(Digest::of(b"a body none has")), None);
    }
}
