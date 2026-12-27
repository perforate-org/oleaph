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
//!
//! A body kept here is handed to the interpreter to prepare at once, apart
//! from the shard that applied it, so a call of the app rarely waits on
//! its compilation: see [`Interpret::prepare`](crate::Interpret::prepare).

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use crate::command::body::Digest;
use crate::command::call;
use crate::command::install::Manifest;

/// Where a process fetches the body of an app's component it does not
/// have: the meta shard's record of the apps, on a node.
pub trait Modules: Send + Sync {
    /// The body of `digest`, once it has it, or `None` when no body of
    /// `digest` is to be had at all.
    fn fetch(&self, digest: Digest) -> Option<Arc<[u8]>>;
}

/// The source of the bodies this process lacks.
static SOURCE: OnceLock<Arc<dyn Modules>> = OnceLock::new();

/// A body this process has.
#[derive(Debug, Clone)]
struct Held {
    body: Arc<[u8]>,
    /// What it is made of, once asked for.
    made: Arc<OnceLock<Manifest>>,
}

/// The bodies this process has.
static BODIES: OnceLock<Mutex<HashMap<Digest, Held>>> = OnceLock::new();

/// Fetches the bodies of apps this process lacks from `source` from now
/// on. A process given none runs only the apps it saw installed.
///
/// # Errors
///
/// `source` back when the process has one already.
pub fn fetch_modules_with(source: Arc<dyn Modules>) -> Result<(), Arc<dyn Modules>> {
    SOURCE.set(source)
}

/// Keeps `body` as the body of `digest`, and has it prepared when it is
/// new here: a replica whose state came with the bodies of its apps gives
/// them so.
pub fn keep(digest: Digest, body: Arc<[u8]>) {
    let mut bodies = bodies();
    if bodies.contains_key(&digest) {
        return;
    }
    let held = Held {
        body: Arc::clone(&body),
        made: Arc::default(),
    };
    let _new = bodies.insert(digest, held);
    drop(bodies);
    let _readiness = call::prepare(digest, body);
}

/// Has the bodies of `digests` this process lacks fetched, apart from the
/// caller, and each prepared as it comes: a replica that starts from a
/// snapshot then rarely waits on them in its apps' first calls.
pub(crate) fn expect(digests: impl IntoIterator<Item = Digest>) {
    let lacking: Vec<Digest> = digests
        .into_iter()
        .filter(|&digest| had(digest).is_none())
        .collect();
    // A process with no source fetches nothing, and the thread ends at
    // once.
    if lacking.is_empty() {
        return;
    }
    // A process that cannot start the thread fetches each body when a
    // call first needs it, as before.
    let _fetching = std::thread::Builder::new()
        .name("oleaph-fetch".to_owned())
        .spawn(move || {
            for digest in lacking {
                let _fetched = body(digest);
            }
        });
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
        .filter(|body| digest.names_component(body))?;
    keep(digest, Arc::clone(&fetched));
    Some(fetched)
}

/// The body of `digest`, if this process has it: none fetched.
pub(crate) fn had(digest: Digest) -> Option<Arc<[u8]>> {
    bodies().get(&digest).map(|held| Arc::clone(&held.body))
}

/// The digest of each part of the body of `digest`, in order, if this
/// process has it: none fetched.
fn parts_of(digest: Digest) -> Option<Vec<Digest>> {
    let held = bodies().get(&digest).cloned()?;
    let made = held.made.get_or_init(|| Manifest::of(&held.body).0);
    Some(made.parts().to_vec())
}

/// Which of `parts` lie in none of the bodies of `versions`, as far as this
/// process has those: what is still to be sent of a body to who has them.
#[must_use]
pub fn lacking(versions: impl IntoIterator<Item = Digest>, parts: &[Digest]) -> Vec<Digest> {
    let held: BTreeSet<Digest> = versions
        .into_iter()
        .filter_map(parts_of)
        .flatten()
        .collect();
    parts
        .iter()
        .filter(|part| !held.contains(part))
        .copied()
        .collect()
}

/// The bodies, locked: a panic elsewhere while they were locked leaves
/// them whole, as each change is one insertion.
fn bodies() -> std::sync::MutexGuard<'static, HashMap<Digest, Held>> {
    BODIES
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{Modules, body, expect, fetch_modules_with, had, keep, lacking};
    use crate::command::body::Digest;

    #[test]
    fn a_part_is_lacking_that_no_body_of_the_versions_has() {
        let [one, two, never] = [
            b"a body with one part",
            b"a body of another v.",
            b"a body no one ever k",
        ]
        .map(|body| (Digest::component(body), Arc::<[u8]>::from(&body[..])));
        for (digest, body) in [&one, &two] {
            keep(*digest, Arc::clone(body));
        }
        // A body this small is its own only part.
        let parts = [one.0, two.0, never.0];
        assert_eq!(lacking([one.0, never.0], &parts), [two.0, never.0]);
        assert_eq!(lacking([], &parts), parts);
    }

    const FETCHED: &[u8] = b"a body the source has";
    const FORGED: &[u8] = b"a body the source mistakes for another";
    const EXPECTED: &[u8] = b"a body a head names before a call needs it";

    /// Has FETCHED by its digest, and FORGED where another body should be.
    struct Source;

    impl Modules for Source {
        fn fetch(&self, digest: Digest) -> Option<Arc<[u8]>> {
            if digest == Digest::component(FETCHED) {
                Some(Arc::from(FETCHED))
            } else if digest == Digest::component(EXPECTED) {
                Some(Arc::from(EXPECTED))
            } else if digest == forged() {
                Some(Arc::from(FORGED))
            } else {
                None
            }
        }
    }

    fn forged() -> Digest {
        Digest::component(b"the body the source should have had")
    }

    #[test]
    fn a_body_kept_is_had_by_its_digest_alone() {
        let kept: Arc<[u8]> = Arc::from(&b"a body kept here"[..]);
        let digest = Digest::component(&kept);
        assert_eq!(body(Digest::component(b"a body never kept")), None);
        keep(digest, Arc::clone(&kept));
        assert_eq!(body(digest), Some(Arc::clone(&kept)));
    }

    #[test]
    fn a_body_lacking_is_fetched_from_the_source_only_if_its_digest_matches() {
        assert!(
            fetch_modules_with(Arc::new(Source)).is_ok(),
            "the only source"
        );
        assert_eq!(body(Digest::component(FETCHED)), Some(Arc::from(FETCHED)));
        assert_eq!(body(forged()), None, "another body than its digest's");
        assert_eq!(body(Digest::component(b"a body none has")), None);

        // A body expected is fetched apart, before anything asks for it.
        let expected = Digest::component(EXPECTED);
        assert_eq!(had(expected), None);
        expect([expected]);
        let fetched = (0..50_000_000).any(|_| {
            std::thread::yield_now();
            had(expected).is_some()
        });
        assert!(fetched, "fetched while this thread yielded");
    }
}
