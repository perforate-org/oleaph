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
//! A body stays while any state [holds](Held) it, as that of a version its
//! shard keeps. Past that a few stay, the last to be used, for a node that
//! runs a call across shards without a replica of any.
//!
//! A body kept here is handed to the interpreter to prepare at once, apart
//! from the shard that applied it, so a call of the app rarely waits on
//! its compilation: see [`Interpret::prepare`](crate::Interpret::prepare).

use std::fmt;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use self::shelves::{Put, Shelves};
use super::running;
use crate::command::body::Digest;

mod shelves;

/// Where a process fetches the body of an app's component it does not
/// have: the meta shard's record of the apps, on a node.
pub trait Modules: fmt::Debug + Send + Sync {
    /// The body of `digest`, once it has it, or `None` when no body of
    /// `digest` is to be had at all.
    fn fetch(&self, digest: Digest) -> Option<Arc<[u8]>>;

    /// The body of `digest`, if it is at hand: this waits for none.
    fn find(&self, digest: Digest) -> Option<Arc<[u8]>> {
        self.fetch(digest)
    }
}

/// Where one state gets the bodies of its apps from, if it is not to wait for
/// them where its process does: one made again as it was long ago may need
/// some that are recorded no more. No part of the state, so any two are
/// equal.
#[derive(Debug, Clone, Default)]
pub(super) struct Library(Option<Arc<Shelf>>);

#[derive(Debug)]
struct Shelf {
    source: Arc<dyn Modules>,
    /// The first body that the source did not have.
    lacked: OnceLock<Digest>,
}

impl PartialEq for Library {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for Library {}

impl Library {
    /// That of `source`, which has a body at once or not at all.
    pub(super) fn of(source: Arc<dyn Modules>) -> Self {
        let lacked = OnceLock::new();
        Self(Some(Arc::new(Shelf { source, lacked })))
    }

    /// As [`body`], from here.
    pub(super) fn body(&self, digest: Digest) -> Option<Arc<[u8]>> {
        let Some(own) = &self.0 else {
            return body(digest);
        };
        let kept = had(digest).or_else(|| taken(digest, own.source.fetch(digest)));
        if kept.is_none() {
            let _first = own.lacked.get_or_init(|| digest);
        }
        kept
    }

    /// As [`expect`], unless the bodies come from here.
    pub(super) fn expect(&self, digests: impl IntoIterator<Item = Digest>) {
        if self.0.is_none() {
            expect(digests);
        }
    }

    /// The first body asked for that was not here: a call of its app ran to
    /// another end than it had.
    pub(super) fn lacked(&self) -> Option<Digest> {
        self.0.as_ref()?.lacked.get().copied()
    }
}

/// How often the bodies that a state names are looked for ahead of the calls
/// that need them, and how long after a look the next one is: for a minute.
const LOOKS: u32 = 600;
const APART: Duration = Duration::from_millis(100);

/// The source of the bodies this process lacks.
static SOURCE: OnceLock<Arc<dyn Modules>> = OnceLock::new();

/// The bodies this process has.
static BODIES: OnceLock<Mutex<Shelves>> = OnceLock::new();

/// Has the process keep the bodies of the digests it is of, once it has
/// them, until it and every clone of it are dropped. Equal to another of the
/// same digests.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Held(Arc<Holder>);

#[derive(Debug, Default, PartialEq, Eq)]
struct Holder(Vec<Digest>);

impl Held {
    /// Holds the bodies of `digests`.
    #[must_use = "they are held only until it is dropped"]
    pub fn of(digests: impl IntoIterator<Item = Digest>) -> Self {
        let holder = Holder(digests.into_iter().collect());
        let mut shelves = bodies();
        for digest in &holder.0 {
            shelves.hold(*digest);
        }
        drop(shelves);
        Self(Arc::new(holder))
    }
}

impl Drop for Holder {
    fn drop(&mut self) {
        if self.0.is_empty() {
            return;
        }
        let mut shelves = bodies();
        for digest in &self.0 {
            shelves.release(*digest);
        }
    }
}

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
/// them so. For good only if it is [held](Held).
pub fn keep(digest: Digest, body: Arc<[u8]>) {
    if bodies().put(digest, &body) == Put::Had {
        return;
    }
    let _readiness = running::prepare(digest, body);
}

/// Has the bodies of `digests` this process lacks fetched, apart from the
/// caller, and each prepared as it comes: a replica that starts from a
/// snapshot then rarely waits on them in its apps' first calls. One that is
/// not to be had for long is given up: a state of long ago may name some that
/// are recorded no more.
fn expect(digests: impl IntoIterator<Item = Digest>) {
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
            let mut lacking = lacking;
            for _look in 0..LOOKS {
                lacking.retain(|&digest| found(digest).is_none());
                if lacking.is_empty() {
                    break;
                }
                std::thread::sleep(APART);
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
    taken(digest, SOURCE.get()?.fetch(digest))
}

/// The body of `digest`, if this process or its source has it at hand: it waits
/// for none.
#[must_use]
pub fn found(digest: Digest) -> Option<Arc<[u8]>> {
    had(digest).or_else(|| taken(digest, SOURCE.get()?.find(digest)))
}

/// `fetched`, kept, if it is the body of `digest`.
fn taken(digest: Digest, fetched: Option<Arc<[u8]>>) -> Option<Arc<[u8]>> {
    let fetched = fetched.filter(|body| digest.names_component(body))?;
    keep(digest, Arc::clone(&fetched));
    Some(fetched)
}

/// The body of `digest`, if this process has it: none fetched.
pub(crate) fn had(digest: Digest) -> Option<Arc<[u8]>> {
    bodies().get(digest)
}

/// The bodies, locked: no change of them panics halfway.
fn bodies() -> std::sync::MutexGuard<'static, Shelves> {
    BODIES
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{Held, Library, Modules, bodies, body, fetch_modules_with, had, keep};
    use crate::command::body::Digest;

    const FETCHED: &[u8] = b"a body the source has";
    const FORGED: &[u8] = b"a body the source mistakes for another";
    const EXPECTED: &[u8] = b"a body a head names before a call needs it";

    /// Has one body.
    #[derive(Debug)]
    struct Only(&'static [u8]);

    impl Modules for Only {
        fn fetch(&self, digest: Digest) -> Option<Arc<[u8]>> {
            digest.names_component(self.0).then(|| Arc::from(self.0))
        }
    }

    #[test]
    fn a_body_is_held_until_the_last_clone_is_dropped() {
        let [one, two] = [&b"one body held"[..], b"another body held"].map(Digest::component);
        let are_held = |held: bool| [one, two].map(|digest| bodies().is_held(digest)) == [held; 2];
        let held = Held::of([one, two]);
        let clone = held.clone();
        assert!(are_held(true));
        drop(held);
        assert!(are_held(true), "by the clone");
        drop(clone);
        assert!(are_held(false));
    }

    #[test]
    fn a_library_tells_what_it_lacked() {
        let [here, gone, other] = [
            &b"a body in the library"[..],
            b"a body in no library",
            b"another body in no library",
        ];
        let library = Library::of(Arc::new(Only(here)));
        assert_eq!(library.body(Digest::component(here)).as_deref(), Some(here));
        assert_eq!(library.lacked(), None);
        library.expect([Digest::component(gone)]);
        assert_eq!(library.lacked(), None, "it looks for none ahead");
        for body in [gone, other] {
            assert_eq!(library.body(Digest::component(body)), None);
        }
        assert_eq!(library.lacked(), Some(Digest::component(gone)));
        assert_eq!(library.clone().lacked(), library.lacked(), "for a copy too");
        keep(Digest::component(other), Arc::from(other));
        assert!(library.body(Digest::component(other)).is_some(), "had");
        assert_eq!(Library::default().lacked(), None);
        assert_eq!(Library::default(), library, "no part of the state");
    }

    /// Has FETCHED by its digest, and FORGED where another body should be.
    #[derive(Debug)]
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
        Library::default().expect([expected]);
        let fetched = (0..50_000_000).any(|_| {
            std::thread::yield_now();
            had(expected).is_some()
        });
        assert!(fetched, "fetched while this thread yielded");
    }
}
