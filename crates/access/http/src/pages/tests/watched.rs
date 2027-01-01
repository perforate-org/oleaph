//! Pages that are kept while nothing they read changes.

use std::fmt;

use oleaph_storage::KEPT_WHILE_READ;

use super::*;
use crate::answer::Called;
use crate::pages::watched::{Later, Remains, Watcher};

/// Watches what a shop reads: all of its keys, and its version.
struct Watching {
    shop: Arc<Shop>,
    /// How often it drew.
    drew: Mutex<usize>,
}

/// What the shop's page was drawn from.
struct Read {
    shop: Arc<Shop>,
    was: (BTreeMap<Vec<u8>, Vec<u8>>, u8),
}

impl fmt::Debug for Read {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Read").finish_non_exhaustive()
    }
}

impl Watcher for Watching {
    fn run<'of>(
        &'of self,
        (space, call): (SpaceId, Call),
        tab: &'of Tab,
    ) -> Later<'of, (Called, Option<Arc<dyn Remains>>)> {
        Box::pin(async move {
            {
                let mut drew = self.drew.lock();
                *drew = drew.saturating_add(1);
            }
            let was = self.shop.read();
            let ran = self.shop.call(space, call).await;
            let is_so = was == self.shop.read();
            let read = is_so.then(|| -> Arc<dyn Remains> {
                let shop = Arc::clone(&self.shop);
                Arc::new(Read { shop, was })
            });
            ((None, ran.map(|ran| tab.put(ran))), read)
        })
    }
}

impl Remains for Read {
    fn remains(&self) -> Later<'_, bool> {
        Box::pin(async {
            {
                let mut state = self.shop.state.lock();
                state.checked = state.checked.saturating_add(1);
            }
            let remains = self.was == self.shop.read();
            self.shop.checks.acquire().await.unwrap().forget();
            remains
        })
    }
}

/// A shop whose page is to be kept while nothing it read changes, and what
/// watches that.
fn read() -> (Arc<Shop>, Arc<Watching>) {
    let shop = Shop::new();
    shop.say(&[(KEPT_WHILE, KEPT_WHILE_READ)]);
    let watching = Watching {
        shop: Arc::clone(&shop),
        drew: Mutex::new(0),
    };
    (shop, Arc::new(watching))
}

fn watched_by(watching: &Arc<Watching>, keeping: Keeping) -> Arc<Pages> {
    let watcher: Arc<dyn Watcher> = Arc::<Watching>::clone(watching);
    Arc::new(Pages::new(keeping, Some(watcher)))
}

//= docs/apps.md#kept-pages
//# Before every answer the node checks that the data and the app are still the
//# same, so a change shows on the next view.
#[tokio::test(start_paused = true)]
async fn a_page_is_served_until_anything_it_read_changes() {
    let (shop, watching) = read();
    let pages = watched_by(&watching, Keeping::default());
    assert_eq!(get(&pages, &shop, &[]).await, got(OWN, "5 by 1 for all"));
    settle().await;
    assert_eq!((shop.counts(), *watching.drew.lock()), ((2, 0), 1));
    for _ in 0..2 {
        assert_eq!(get(&pages, &shop, &[]).await, got(HIT, "5 by 1 for all"));
    }
    assert_eq!(shop.counts(), (2, 2));
    shop.charge("6");
    shop.say(&[(KEPT_WHILE, KEPT_WHILE_READ)]);
    for served in [RENEWED, HIT] {
        assert_eq!(get(&pages, &shop, &[]).await, got(served, "6 by 1 for all"));
    }
    shop.install(2);
    let renewed = got(RENEWED, "6 by 2 for all");
    assert_eq!(get(&pages, &shop, &[]).await, renewed);
    // Each was drawn once, with all that it read watched.
    assert_eq!((shop.counts().0, *watching.drew.lock()), (4, 3));
}

#[tokio::test(start_paused = true)]
async fn a_page_whose_app_begins_to_say_so_is_drawn_once_more() {
    let (shop, watching) = read();
    shop.say(&[(CDN_CACHE_CONTROL, "max-age=1")]);
    let pages = watched_by(&watching, Keeping::default());
    let _own = get(&pages, &shop, &[]).await;
    settle().await;
    assert_eq!((shop.counts().0, *watching.drew.lock()), (2, 0));
    shop.say(&[(KEPT_WHILE, KEPT_WHILE_READ)]);
    tokio::time::sleep(Duration::from_secs(1)).await;
    let renewed = got(RENEWED, "5 by 1 for all");
    assert_eq!(get(&pages, &shop, &[]).await, renewed);
    assert_eq!((shop.counts().0, *watching.drew.lock()), (4, 1));
    assert_eq!(get(&pages, &shop, &[]).await, got(HIT, "5 by 1 for all"));
}

#[tokio::test(start_paused = true)]
async fn a_page_is_not_kept_if_nobody_tells_whether_what_it_read_changes() {
    let (shop, _watching) = read();
    let pages = Arc::new(Pages::new(Keeping::default(), None));
    for drawn in 1..=3 {
        assert_eq!(get(&pages, &shop, &[]).await, got(OWN, "5 by 1 for all"));
        settle().await;
        assert_eq!(shop.counts(), (drawn, 0));
    }
    assert_eq!(shop.viewed(), (0, 0, 3), "none was kept");
    let shown = format!("{pages:?}");
    assert!(shown.starts_with("Pages { shelf: Shelf("), "{shown}");
}

#[tokio::test(start_paused = true)]
async fn a_page_is_not_kept_if_what_it_read_changes_each_time_it_is_drawn() {
    let (shop, watching) = read();
    let pages = watched_by(&watching, Keeping::default());
    Shop::hold(&shop.draws);
    let own = come(&pages, &shop);
    settle().await;
    shop.draws.add_permits(1);
    settle().await;
    for price in ["6", "7"] {
        shop.charge(price);
        shop.say(&[(KEPT_WHILE, KEPT_WHILE_READ)]);
        shop.draws.add_permits(1);
        settle().await;
    }
    assert_eq!(own.await.unwrap(), got(OWN, "5 by 1 for all"));
    assert_eq!((shop.counts(), *watching.drew.lock()), ((3, 0), 2));
    shop.draws.add_permits(FREELY);
    assert_eq!(get(&pages, &shop, &[]).await, got(OWN, "7 by 1 for all"));
}

#[tokio::test(start_paused = true)]
async fn a_page_kept_while_what_it_read_is_so_is_not_on_disk() {
    let dir = TempDir::new().unwrap();
    let (shop, watching) = read();
    let keeping = Keeping::in_memory(ROOMY).on_disk(dir.path().join("pages"), ROOMY);
    let pages = watched_by(&watching, keeping);
    assert_eq!(get(&pages, &shop, &[]).await.1, OWN);
    tokio::time::sleep(DONE).await;
    assert_eq!(get(&pages, &shop, &[]).await.1, HIT);
    assert_eq!(files(&dir), [""; 0].map(PathBuf::from));
}

#[tokio::test(start_paused = true)]
async fn a_page_may_last_no_longer_than_it_says_besides() {
    let (shop, watching) = read();
    shop.say(&[
        (KEPT_WHILE, KEPT_WHILE_READ),
        (CDN_CACHE_CONTROL, "max-age=10"),
    ]);
    let pages = watched_by(&watching, Keeping::default());
    let _own = get(&pages, &shop, &[]).await;
    settle().await;
    assert_eq!(get(&pages, &shop, &[]).await.1, HIT);
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert_eq!(get(&pages, &shop, &[]).await.1, RENEWED);
}
