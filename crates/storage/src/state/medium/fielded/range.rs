//! Reading keys in order from fields and from what changed since.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::iter::{Flatten, Peekable};
use std::ops::Bound;
use std::option::IntoIter;

use oleaph_codec::Order;
use oleaph_field::Leaves;

use super::label::key_of;
use crate::state::medium::cow::Range;
use crate::state::medium::paged::decode;
use crate::state::medium::{History, PagedError, Record};
use crate::state::{Version, Versions};

/// The keys of [`Fielded`](super::Fielded) between two bounds.
#[derive(Debug)]
pub struct FieldedRange<'a>(Option<Both<'a>>);

impl<'a> FieldedRange<'a> {
    /// No keys.
    pub(super) const fn empty() -> Self {
        Self(None)
    }

    /// The keys changed and the leaves of fields, if there are fields, up to
    /// `last` in `order`, which both come in, none of their versions newer
    /// than `newest`. None changed is past `last`.
    pub(super) fn new(
        order: Order,
        last: Bound<&[u8]>,
        newest: Version,
        (changed, gathered): (Range<'a, Versions>, Option<Leaves>),
    ) -> Self {
        Self(Some(Both {
            order,
            changed: changed.peekable(),
            gathered: gathered.into_iter().flatten().peekable(),
            last: last.map(<[u8]>::to_vec),
            newest,
        }))
    }
}

impl<'a> Iterator for FieldedRange<'a> {
    type Item = Result<Record<'a>, PagedError>;

    fn next(&mut self) -> Option<Self::Item> {
        let next = self.0.as_mut()?.next().transpose();
        if !matches!(next, Some(Ok(_))) {
            self.0 = None;
        }
        next
    }
}

/// The keys changed and those in fields, side by side: a key in both is
/// what it changed to.
#[derive(Debug)]
struct Both<'a> {
    order: Order,
    changed: Peekable<Range<'a, Versions>>,
    gathered: Peekable<Flatten<IntoIter<Leaves>>>,
    last: Bound<Vec<u8>>,
    newest: Version,
}

impl<'a> Both<'a> {
    /// Which comes next: one changed if less, one in fields if greater, or
    /// both at once. `None` once neither does.
    fn compare(&mut self) -> Option<Ordering> {
        match (self.changed.peek(), self.gathered.peek()) {
            (None, None) => None,
            (Some(_), None) => Some(Ordering::Less),
            (None, Some(_)) | (Some(_), Some(Err(_))) => Some(Ordering::Greater),
            (Some((key, _)), Some(Ok((label, _)))) => {
                let which = (*key).cmp(key_of(label)?);
                Some(match self.order {
                    Order::Ascending => which,
                    Order::Descending => which.reverse(),
                })
            }
        }
    }

    fn next(&mut self) -> Result<Option<Record<'a>>, PagedError> {
        while let Some(which) = self.compare() {
            if which.is_ge()
                && let Some((label, content)) = self.gathered.next().transpose()?
                && which.is_gt()
            {
                return self.record(&label, &content);
            }
            let changed = self.changed.next();
            let changed = changed.map(|(key, versions)| (key, History::from(versions)));
            if let Some((key, versions)) = changed.filter(|(_, versions)| versions.count() > 0) {
                return Ok(Some((Cow::Borrowed(key), versions)));
            }
        }
        Ok(None)
    }

    /// The key of the leaf `label` that holds `content`, unless it is past
    /// the last: then none is left, as none changed is past it.
    fn record(&self, label: &[u8], content: &[u8]) -> Result<Option<Record<'a>>, PagedError> {
        let last = self.last.as_ref().map(Vec::as_slice);
        let inside = |key: &&[u8]| !self.order.is_past(key, last);
        let Some(key) = key_of(label).filter(inside) else {
            return Ok(None);
        };
        let versions = decode(content, self.newest)?;
        Ok(Some((Cow::Owned(key.to_vec()), versions.into())))
    }
}
