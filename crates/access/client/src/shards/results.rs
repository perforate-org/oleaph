//! Results that apps work out from more than one shard, kept beside the shards.
//!
//! No shard can tell alone whether such a result is still right, so whoever
//! runs calls across shards may keep some itself ([`Results`]). A call that only
//! reads takes what is kept as it runs, without asking whether it is right. Once
//! the call is done, and all else that it read stood at one moment, it asks
//! whether what each result was made from has changed ([`Remains`]). If none
//! did, all of them were right at that moment too: each was made before it, and
//! stood after it. That is `specs/results/across.qnt`.

use std::collections::BTreeMap;
use std::fmt;
use std::pin::Pin;
use std::sync::Arc;

use futures_util::future::join_all;
use oleaph_shard::SpaceId;
use oleaph_storage::{Access, Call, Digest, Kept, Recalled, Recalling};
use parking_lot::Mutex;

/// A future that borrows what it is of.
pub type Later<'of, T> = Pin<Box<dyn Future<Output = T> + Send + 'of>>;

/// Keeps results that apps work out from more than one shard.
pub trait Results: fmt::Debug + Send + Sync {
    /// The result of `work` that is kept, which may be right no more.
    fn kept(&self, work: &Work) -> Option<Drawn>;

    /// The result of `work`, which is worked out now, or by another who waits
    /// for it: `None` when there is none that others may have too.
    fn drawn(&self, work: Work) -> Later<'_, Option<Drawn>>;
}

/// What a result was made from, all of which is watched for as long as this is
/// there.
pub trait Remains: fmt::Debug + Send + Sync {
    /// Whether some of it is known to have changed, without asking.
    fn is_over(&self) -> bool;

    /// Whether none of it changed: whoever asks misses no change that was
    /// answered before.
    fn remains(&self) -> Later<'_, bool>;
}

/// A result, and what it was made from.
#[derive(Debug, Clone)]
pub struct Drawn {
    result: Arc<[u8]>,
    from: Arc<dyn Remains>,
}

impl Drawn {
    /// `result`, which was made from `from`.
    #[must_use]
    pub fn new(result: Arc<[u8]>, from: Arc<dyn Remains>) -> Self {
        Self { result, from }
    }

    /// Whether something it was made from is known to have changed.
    #[must_use]
    pub fn is_over(&self) -> bool {
        self.from.is_over()
    }
}

/// What works a result out.
#[derive(Debug, Clone)]
pub struct Work {
    space: SpaceId,
    call: Call,
    kept: Kept,
}

impl Work {
    /// What works out the result for `question` that `call` of an app of
    /// `space` asks for as it runs with `kept`; `None` when it is of no app.
    fn of((space, call): (SpaceId, &Call), kept: &Kept, question: &[u8]) -> Option<Self> {
        Some(Self {
            space,
            call: call.working_out(question.to_vec())?,
            kept: kept.clone(),
        })
    }

    /// The space whose app works it out.
    #[must_use]
    pub const fn space(&self) -> SpaceId {
        self.space
    }

    /// The version of the app that works it out.
    #[must_use]
    pub fn digest(&self) -> Option<Digest> {
        self.kept.digest()
    }

    /// What tells the result from the others of that version, but for what may
    /// change ([`Remains`]); `None` when it is too large to be written down.
    #[must_use]
    pub fn name(&self) -> Option<Vec<u8>> {
        self.call.told()
    }

    /// The call that works it out.
    pub(crate) const fn call(&self) -> &Call {
        &self.call
    }

    /// What it runs with.
    pub(crate) const fn kept(&self) -> &Kept {
        &self.kept
    }
}

/// The results that one call asked for, as it runs again and again.
#[derive(Debug)]
pub(crate) struct Finds {
    results: Arc<dyn Results>,
    space: SpaceId,
    call: Call,
    kept: Kept,
    /// What was found for each question: `None` where the call does without.
    found: Mutex<BTreeMap<Vec<u8>, Option<Drawn>>>,
}

impl Finds {
    /// None yet, of `call` of an app of `space`, which runs with `kept` and finds
    /// them in `results`: nothing for a call that may write, which is to work out
    /// everything on what it may change.
    pub(crate) fn of(
        results: Option<&Arc<dyn Results>>,
        (space, call): (SpaceId, &Call),
        kept: &Kept,
    ) -> Option<Arc<Self>> {
        let results = results.filter(|_| call.access() == Access::Read)?;
        Some(Arc::new(Self {
            results: Arc::clone(results),
            space,
            call: call.clone(),
            kept: kept.clone(),
            found: Mutex::default(),
        }))
    }

    fn work(&self, question: &[u8]) -> Option<Work> {
        Work::of((self.space, &self.call), &self.kept, question)
    }

    /// Has the result for `question` worked out, which the call stopped at.
    pub(crate) async fn find(&self, question: Vec<u8>) {
        let drawn = match self.work(&question) {
            Some(work) => self.results.drawn(work).await,
            None => None,
        };
        let _none = self.found.lock().insert(question, drawn);
    }

    /// What each result that the call used was made from.
    fn used(&self) -> Vec<Arc<dyn Remains>> {
        let found = self.found.lock();
        let used = found.values().flatten();
        let used = used.map(|drawn| Arc::clone(&drawn.from)).collect();
        drop(found);
        used
    }

    /// Whether the call used any.
    pub(crate) fn is_used(&self) -> bool {
        !self.used().is_empty()
    }

    /// Whether all that the call used is right still.
    pub(crate) async fn remain(&self) -> bool {
        let used = self.used();
        let remain = join_all(used.iter().map(|from| from.remains())).await;
        remain.into_iter().all(|remains| remains)
    }
}

impl Recalling for Finds {
    fn recall(&self, question: &[u8]) -> Option<Recalled> {
        let mut found = self.found.lock();
        if let Some(drawn) = found.get(question) {
            let result = drawn.as_ref().map(|drawn| Arc::clone(&drawn.result));
            return Some(result.map_or(Recalled::Nowhere, Recalled::Kept));
        }
        let drawn = self.results.kept(&self.work(question)?)?;
        let result = Arc::clone(&drawn.result);
        let _none = found.insert(question.to_vec(), Some(drawn));
        drop(found);
        Some(Recalled::Kept(result))
    }
}
