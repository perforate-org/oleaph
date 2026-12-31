//! Results that the node a call runs on keeps for the calls after it.
//!
//! They are each node's own, as its [index](super::seek) is, and two nodes may
//! keep others. So only a call that nodes run for its caller alone, and that only
//! reads, finds or leaves any. What it comes to, and the fuel that it burns, are
//! the same where a result is kept as where it is not. Only one that has too
//! little to spare to work a result out ends otherwise where it finds it.

use std::fmt;
use std::sync::Arc;

/// Keeps results for as long as working them out again would come to the same.
///
/// One call uses it, which works out one result within another at most, never
/// two side by side.
pub trait Working: Send + Sync + fmt::Debug {
    /// The result for `question` that is right for the call, if one is kept or
    /// another call is about to have it. If there is none, what the call reads
    /// from now on is for it, until it [ends](Working::end).
    fn recall(&self, question: &[u8]) -> Option<Arc<[u8]>>;

    /// Ends what began last: `worked` is the result, for `question`, and the
    /// fuel it took, or `None` when there is none to keep.
    fn end(&self, question: &[u8], worked: Option<(Arc<[u8]>, u64)>);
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
        match (&self.0, &other.0) {
            (Some(one), Some(other)) => Arc::ptr_eq(one, other),
            (None, None) => true,
            (Some(_), None) | (None, Some(_)) => false,
        }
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
    /// None is kept for this call: it does what it would without.
    Nowhere,
}
