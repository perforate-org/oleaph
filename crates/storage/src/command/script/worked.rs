//! Results that the node a call runs on keeps for the calls after it.
//!
//! They are each node's own, as its [index](super::seek) is, and two nodes may
//! keep others. So only a call that nodes run for its caller alone, and that only
//! reads, finds or leaves any. What it comes to, and the fuel that it burns, are
//! the same where a result is kept as where it is not. Only one that has too
//! little to spare to work a result out ends otherwise where it finds it.
//!
//! A call that runs away from its shards reads several, none of which can keep
//! what it works out. Whoever runs it finds its results elsewhere ([`Recalling`]).

use std::fmt;
use std::sync::Arc;

/// Keeps results for as long as working them out again would come to the same.
///
/// One call uses it, which works out one result within another at most, never
/// two side by side.
pub trait Working: Send + Sync + fmt::Debug {
    /// The result for `question` that is right for the call, if one is kept or
    /// another call is about to have it. If there is none, it has
    /// [begun](Recalled::Begun): what the call reads from now on is for it, until
    /// it [ends](Working::end).
    ///
    /// One that was made from other results is right once those come to what they
    /// came to then, and the call may have to work some out
    /// [first](Recalled::First).
    fn recall(&self, question: &[u8]) -> Recalled;

    /// Ends what began last: `worked` is the result, for `question`, and the
    /// fuel it took, or `None` when there is none to keep.
    fn end(&self, question: &[u8], worked: Option<(Arc<[u8]>, u64)>);
}

/// Finds the results that are kept beside the shards for one call, which runs
/// away from them.
pub trait Recalling: Send + Sync + fmt::Debug {
    /// The result for `question`, or that the call does [without](Recalled::Nowhere):
    /// the same however often it runs. `None` when that was not looked for yet.
    fn recall(&self, question: &[u8]) -> Option<Recalled>;
}

/// What finds the results of a call that runs away from its shards, if
/// anything does.
#[derive(Debug, Clone, Default)]
pub(crate) struct Elsewhere(Option<Arc<dyn Recalling>>);

impl Elsewhere {
    /// The same of `question` as [`Recalling::recall`] tells.
    pub(super) fn recall(&self, question: &[u8]) -> Option<Recalled> {
        let recalling = self.0.as_ref();
        recalling.map_or(Some(Recalled::Nowhere), |results| results.recall(question))
    }
}

impl From<Arc<dyn Recalling>> for Elsewhere {
    fn from(recalling: Arc<dyn Recalling>) -> Self {
        Self(Some(recalling))
    }
}

/// Two are the same when one thing finds them.
impl PartialEq for Elsewhere {
    fn eq(&self, other: &Self) -> bool {
        are_one(self.0.as_ref(), other.0.as_ref())
    }
}

impl Eq for Elsewhere {}

/// Whether both are the same thing, or there is neither.
fn are_one<T: ?Sized>(one: Option<&Arc<T>>, other: Option<&Arc<T>>) -> bool {
    match (one, other) {
        (Some(one), Some(other)) => Arc::ptr_eq(one, other),
        (None, None) => true,
        (Some(_), None) | (None, Some(_)) => false,
    }
}

/// Where the results of a call are kept, if anywhere.
#[derive(Debug, Clone, Default)]
pub struct Worked(Option<Arc<dyn Working>>);

impl Worked {
    /// Nowhere.
    pub const NOWHERE: Self = Self(None);

    pub(super) fn working(&self) -> Option<&dyn Working> {
        self.0.as_deref()
    }
}

/// Two are the same when they keep them in one place.
impl PartialEq for Worked {
    fn eq(&self, other: &Self) -> bool {
        are_one(self.0.as_ref(), other.0.as_ref())
    }
}

impl Eq for Worked {}

impl<W: Working + 'static> From<Arc<W>> for Worked {
    fn from(working: Arc<W>) -> Self {
        Self(Some(working))
    }
}

/// What a call learns of the result it asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Recalled {
    /// It is kept, and this is it.
    Kept(Arc<[u8]>),
    /// It is not: the call works it out from now on, until it
    /// [ends](super::Session::end_work).
    Begun,
    /// One is kept that was made from the result for this question, which is not
    /// there any more. The call asks for that first, works it out if it has to,
    /// and then asks again: no more than once for each of those.
    First(Arc<[u8]>),
    /// None is kept for this call: it does what it would without.
    Nowhere,
}
