//! Results that apps worked out from several shards, for the calls after.

use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};

use oleaph_client::{Direct, Drawn, Later, Remains, Results, Shards, Work};
use oleaph_watches::{Name, Room};
use parking_lot::Mutex;
use tokio::sync::OnceCell;

use crate::answered::{Keeper, Source};
use crate::listening::Listening;
use crate::rest::{Once, Rest};

/// The bytes that the results take at most, here and where what they were made
/// from is watched.
const MOST_BYTES: usize = 33_554_432;

/// The bytes that one takes at most.
const MOST_RESULT: usize = 1_048_576;

/// The results that a node keeps: each until something it was made from
/// changes, which a [`Keeper`] hears of. Those who ask for one at the same time
/// have it worked out once.
pub struct Worked<S, Q: Source<S>> {
    keeper: Arc<Keeper<S, Q>>,
    kept: Arc<Shelf>,
    /// Those that are worked out now, for as long as someone waits.
    working: Mutex<HashMap<Name, Weak<Turn>>>,
    numbers: AtomicU64,
}

/// The result that all who ask for it at the same time wait for.
type Turn = OnceCell<Option<Drawn>>;

/// What is kept, each told from the others by a number.
type Shelf = Mutex<Room<u64, Drawn>>;

impl<S, Q: Source<S>> fmt::Debug for Worked<S, Q> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let working = self.working.lock().len();
        let mut shown = f.debug_struct("Worked");
        shown.field("working", &working).finish_non_exhaustive()
    }
}

impl<S, Q: Source<S>> Worked<S, Q> {
    /// None yet, of what the shards of `keeper` hold.
    #[must_use]
    pub fn new(keeper: Arc<Keeper<S, Q>>) -> Self {
        Self {
            keeper,
            kept: Arc::new(Mutex::new(Room::new(MOST_BYTES))),
            working: Mutex::default(),
            numbers: AtomicU64::new(0),
        }
    }

    /// Whoever works out the result of `name` now, or is to.
    fn turn(&self, name: &Name) -> Arc<Turn> {
        let mut working = self.working.lock();
        working
            .get(name)
            .and_then(Weak::upgrade)
            .unwrap_or_else(|| {
                working.retain(|_, turn| turn.strong_count() > 0);
                let turn = Arc::default();
                let _over = working.insert(name.clone(), Arc::downgrade(&turn));
                turn
            })
    }
}

impl<S, Q> Worked<S, Q>
where
    S: Shards + Send + 'static,
    Q: Source<S> + 'static,
{
    /// Works out `work`, and keeps what it comes to as `name`: `None` when some
    /// of what that is made from is watched by nobody, or changed meanwhile.
    async fn work(&self, name: &Name, work: Work) -> Option<Drawn> {
        let (worked, rest) = self.keeper.once(&Working(work)).await;
        let ((result, cost), rest) = (worked?, rest?);
        let number = self.numbers.fetch_add(1, Ordering::Relaxed);
        let size = result.len().saturating_add(rest.size());
        let size = Room::<u64, Drawn>::room(name, size);
        let from = Resting {
            keeper: Arc::clone(&self.keeper),
            rest,
            number,
            kept: Arc::downgrade(&self.kept),
        };
        let drawn = Drawn::new(result, Arc::new(from));
        if size <= MOST_RESULT {
            let keeping = (name.clone(), drawn.clone());
            // What goes is dropped once nobody holds the lock.
            let _gone = keep(&mut self.kept.lock(), number, keeping, (size, cost));
        }
        Some(drawn)
    }
}

/// Keeps what is `kept` in `room` as `number`, which takes `size` and was made
/// at `cost`: what goes for it.
fn keep(
    room: &mut Room<u64, Drawn>,
    number: u64,
    kept: (Name, Drawn),
    (size, cost): (usize, u64),
) -> Vec<Drawn> {
    let name = &kept.0;
    let former = room.get(name).map(|(former, _)| former);
    let mut gone: Vec<_> = former
        .and_then(|former| room.let_go(former))
        .into_iter()
        .collect();
    while let Some(least) = room.crowded(name, size) {
        gone.extend(room.let_go(least));
    }
    room.keep(number, kept, (size, cost));
    gone
}

/// What `work` is known by; `None` when it is of no version of an app, or too
/// large to be named.
fn named(work: &Work) -> Option<Name> {
    let owner = [&work.space().get().to_be_bytes(), work.digest()?.bytes()].concat();
    Some(Name::new(owner, work.name()?))
}

impl<S, Q> Results for Worked<S, Q>
where
    S: Shards + Send + 'static,
    Q: Source<S> + 'static,
{
    fn kept(&self, work: &Work) -> Option<Drawn> {
        let name = named(work)?;
        let mut kept = self.kept.lock();
        let found = kept.find(&name, |_, drawn| (!drawn.is_over()).then(|| drawn.clone()));
        if found.is_none()
            && let Some((over, _)) = kept.get(&name)
        {
            let gone = kept.let_go(over);
            drop(kept);
            drop(gone);
        }
        found
    }

    fn drawn(&self, work: Work) -> Later<'_, Option<Drawn>> {
        Box::pin(async move {
            let name = named(&work)?;
            let turn = self.turn(&name);
            let drawn = turn.get_or_init(|| self.work(&name, work)).await;
            drawn.clone()
        })
    }
}

/// Works out a result by what is read as of one moment.
struct Working(Work);

impl<S: Shards> Once<S> for Working {
    type Found = Option<(Arc<[u8]>, u64)>;

    async fn read(&self, shards: &Listening<'_, S>) -> Self::Found {
        Direct::new(shards).draw(&self.0).await
    }
}

/// What a result was made from.
struct Resting<S, Q: Source<S>> {
    keeper: Arc<Keeper<S, Q>>,
    rest: Rest,
    number: u64,
    /// Where the result goes from once some of that changed.
    kept: Weak<Shelf>,
}

impl<S, Q: Source<S>> fmt::Debug for Resting<S, Q> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Resting").field(&self.rest).finish()
    }
}

impl<S, Q> Remains for Resting<S, Q>
where
    S: Shards + Send + 'static,
    Q: Source<S> + 'static,
{
    fn is_over(&self) -> bool {
        self.rest.is_over(self.keeper.now())
    }

    fn remains(&self) -> Later<'_, bool> {
        Box::pin(async move {
            let remains = self.keeper.remains(&self.rest).await;
            if !remains && let Some(kept) = self.kept.upgrade() {
                let gone = kept.lock().let_go(self.number);
                drop(gone);
            }
            remains
        })
    }
}
