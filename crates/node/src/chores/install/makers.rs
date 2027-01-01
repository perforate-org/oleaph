//! What the apps that a node holds were built with, and what is known against
//! it.
//!
//! An app says so itself ([`Makings`]). Which vulnerabilities that version of Go has is in the database that
//! the Go project keeps, which a node reads when somebody looks at its apps, and once a day at most. It
//! asks for the pages of the flaws alone, so that the database learns no name of an app.

use std::collections::BTreeMap;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use oleaph_makings::flaws::{self, Flaw, Index, Page, Unread};
use oleaph_makings::{GoVersion, Makings};
use oleaph_publish::{Pages, Web};
use oleaph_storage::Digest;
use tokio::runtime::Handle;

/// The most bytes of a page of the database: its index has a line for each
/// vulnerability of any module. It is 16 MiB.
const MOST: usize = 0x0100_0000;
/// How long what the database said is good.
const FRESH: Duration = Duration::from_secs(86_400);
/// How long until it is asked again if it said nothing.
const AGAIN: Duration = Duration::from_secs(600);
/// How many versions of apps are remembered: when there are more, they are read
/// anew.
const KEPT: usize = 4096;

/// The database of the Go project, as this process reaches it.
///
/// # Errors
///
/// When the process has no source of random bytes.
pub(crate) fn database() -> io::Result<Web> {
    Web::reading(MOST)
}

/// The vulnerabilities that an app has by the `version` of Go it was built with,
/// as `database` says now.
///
/// # Errors
///
/// When it does not say.
pub(crate) async fn flaws(database: &impl Pages, version: GoVersion) -> io::Result<Vec<Flaw>> {
    let unread = |error: Unread| io::Error::new(io::ErrorKind::InvalidData, error);
    let index = database.page(flaws::INDEX.to_owned()).await?;
    let index = Index::read(&index).map_err(unread)?;
    let mut found = Vec::new();
    for id in index.may_have(version) {
        let page = database.page(id.page()).await?;
        found.extend(Page::read(&page).map_err(unread)?.of(id, version));
    }
    Ok(found)
}

/// What the app `body` says it was built with and from, if it does.
pub(crate) fn read(body: &[u8]) -> Option<Makings> {
    Makings::read(oleaph_wasm::built(body)?)
}

/// What the database said of a version of Go, and when it was asked.
#[derive(Debug)]
struct Said {
    asked: Instant,
    /// How long from then on it is not asked again.
    good: Duration,
    /// What it said last, if it ever did.
    flaws: Option<Arc<[Flaw]>>,
}

/// What the apps that a node holds say of their build, and what the database of
/// Go's vulnerabilities said.
#[derive(Debug)]
pub struct Makers<P = Web> {
    database: Arc<P>,
    apps: Mutex<BTreeMap<Digest, Option<Makings>>>,
    said: Arc<Mutex<BTreeMap<GoVersion, Said>>>,
}

/// `held`, locked: no change of it panics halfway.
fn locked<T>(held: &Mutex<T>) -> MutexGuard<'_, T> {
    held.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Makers {
    /// Nothing is read yet.
    ///
    /// # Errors
    ///
    /// When the process has no source of random bytes.
    pub fn new() -> io::Result<Self> {
        Ok(Self::asking(database()?))
    }
}

impl<P: Pages> Makers<P> {
    /// The same, that asks `database`.
    fn asking(database: P) -> Self {
        Self {
            database: Arc::new(database),
            apps: Mutex::default(),
            said: Arc::default(),
        }
    }

    /// What the app whose body is of `digest` says it was built with and from,
    /// if it does and the node has the body at hand.
    pub(crate) fn of(&self, digest: Digest) -> Option<Makings> {
        if let Some(known) = locked(&self.apps).get(&digest) {
            return known.clone();
        }
        let read = read(&oleaph_storage::found_module(digest)?);
        let mut apps = locked(&self.apps);
        if apps.len() >= KEPT {
            apps.clear();
        }
        let _first = apps.insert(digest, read.clone());
        read
    }

    /// The vulnerabilities that an app has by the `version` of Go it was built with, as the database
    /// said last, if it did. It is asked meanwhile if that is a while ago.
    pub(crate) fn flaws(&self, version: GoVersion) -> Option<Arc<[Flaw]>> {
        let now = Instant::now();
        let mut said = locked(&self.said);
        let known = said.entry(version).or_insert(Said {
            asked: now,
            good: Duration::ZERO,
            flaws: None,
        });
        let last = known.flaws.clone();
        if now.saturating_duration_since(known.asked) >= known.good {
            (known.asked, known.good) = (now, AGAIN);
            drop(said);
            self.ask(version);
        }
        last
    }

    /// Asks the database about `version`, apart from the caller.
    fn ask(&self, version: GoVersion) {
        let (database, said) = (Arc::clone(&self.database), Arc::clone(&self.said));
        let _apart = Handle::current().spawn(async move {
            // One that is out of reach is asked again soon.
            let Ok(found) = flaws(&*database, version).await else {
                return;
            };
            if let Some(known) = locked(&said).get_mut(&version) {
                known.good = FRESH;
                known.flaws = Some(found.into());
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// A database with a flaw of the versions before go1.27.6, which is out of
    /// reach at first.
    #[derive(Debug, Default)]
    struct Shelf {
        asked: AtomicUsize,
    }

    impl Pages for Shelf {
        async fn page(&self, url: String) -> io::Result<Vec<u8>> {
            if self.asked.fetch_add(1, Ordering::Relaxed) == 0 {
                return Err(io::Error::other("out of reach"));
            }
            Ok(match url.as_str() {
                flaws::INDEX => br#"[{"path": "stdlib", "vulns": [{"id": "GO-1"}]}]"#.to_vec(),
                "https://vuln.go.dev/ID/GO-1.json" => {
                    br#"{"summary": "Requests", "affected": [{"package": {"name": "stdlib"},
                    "ranges": [{"events": [{"introduced": "0"}, {"fixed": "1.27.6"}]}]}]}"#
                        .to_vec()
                }
                other => return Err(io::Error::other(other.to_owned())),
            })
        }
    }

    async fn settled(makers: &Makers<Shelf>, pages: usize) {
        while makers.database.asked.load(Ordering::Relaxed) < pages {
            tokio::task::yield_now().await;
        }
        tokio::task::yield_now().await;
    }

    #[tokio::test]
    async fn the_database_is_asked_apart_and_not_all_the_time() {
        let makers = Makers::asking(Shelf::default());
        let version = "go1.27.5".parse().unwrap();
        assert_eq!(makers.flaws(version), None);
        settled(&makers, 1).await;
        assert_eq!(makers.flaws(version), None);
        assert_eq!(makers.database.asked.load(Ordering::Relaxed), 1);
        locked(&makers.said).get_mut(&version).unwrap().good = Duration::ZERO;
        assert_eq!(makers.flaws(version), None);
        settled(&makers, 3).await;
        let found = makers.flaws(version).unwrap();
        assert_eq!(found[0].fixed(), "go1.27.6".parse().ok());
        assert_eq!(locked(&makers.said)[&version].good, FRESH);
        assert_eq!(makers.database.asked.load(Ordering::Relaxed), 3);
        let fixed = flaws(&*makers.database, "go1.27.6".parse().unwrap()).await;
        assert_eq!(fixed.unwrap(), []);
    }

    /// An app that says `said` of its build, which the node has at hand.
    fn kept(said: &str) -> (Digest, impl FnOnce()) {
        let mut body = b"\0asm\x0d\0\x01\0".to_vec();
        let named = [&[12], b"oleaph:built".as_slice(), said.as_bytes()].concat();
        body.extend([0, u8::try_from(named.len()).unwrap()]);
        body.extend(named);
        let digest = Digest::component(&body);
        (digest, move || {
            oleaph_storage::keep_module(digest, body.into());
        })
    }

    #[test]
    fn an_app_says_what_it_was_built_with() {
        let makers = Makers::asking(Shelf::default());
        for version in ["go1.27.5", "go1.27.6"] {
            let said = format!(r#"{{"go":"{version}"}}"#);
            let (digest, keep) = kept(&said);
            assert_eq!(makers.of(digest), None);
            keep();
            assert_eq!(makers.of(digest).unwrap().go(), version.parse().ok());
            assert_eq!(makers.of(digest), Makings::read(said.as_bytes()));
        }
        assert_eq!(locked(&makers.apps).len(), 2, "both are remembered");
    }
}
