//! Taking changes in: fields written anew from old ones and what changed
//! since.

use std::ops::Bound;
use std::sync::Arc;

use oleaph_codec::Order;
use oleaph_crypto::merkle::{Plot, between};

use crate::FieldError;
use crate::bounds::Bounds;
use crate::field::{Field, FieldId, Leaf};
use crate::leaves::Leaves;
use crate::nursery::Nursery;

/// How many bytes of keys and contents a field holds at least, unless a
/// merge writes fewer in all; it holds about twice as many at most. Fields
/// are written whole, and put in place of old ones one merge at a time: a
/// small one costs a busy thread little at once.
const FIELD: usize = 2 << 20;

/// Fields to write anew with changes: see [`Fields::merging`].
///
/// [`Fields::merging`]: crate::Fields::merging
#[derive(Debug)]
pub struct Merging {
    nursery: Nursery,
    bounds: Bounds,
    /// The fields it takes the place of, side by side.
    old: Arc<[Arc<Field>]>,
}

impl Merging {
    /// Those to take the place of `old`, which lie side by side: or of
    /// all the keys within `whole`, for none.
    pub(crate) fn new(nursery: Nursery, old: Arc<[Arc<Field>]>, whole: &Bounds) -> Self {
        let bounds = match (old.first(), old.last()) {
            (Some(first), Some(last)) => Bounds::new(
                first.bounds().start().to_vec(),
                last.bounds().end().map(<[u8]>::to_vec),
            ),
            (None, _) | (_, None) => whole.clone(),
        };
        Self {
            nursery,
            bounds,
            old,
        }
    }

    /// The keys whose changes it takes.
    #[must_use]
    pub const fn bounds(&self) -> &Bounds {
        &self.bounds
    }

    /// Writes the fields with `changes`: every key within the bounds that
    /// changed, in order, with what it holds now, or none for one gone.
    ///
    /// # Errors
    ///
    /// When a file cannot be read or written, or the changes are out of
    /// order or of the bounds.
    pub fn write(
        self,
        changes: impl IntoIterator<Item = (Vec<u8>, Option<Vec<u8>>)>,
    ) -> Result<Merged, FieldError> {
        let mut writing = Writing {
            nursery: &self.nursery,
            start: self.bounds.start().to_vec(),
            leaves: Vec::new(),
            size: 0,
            fields: Vec::new(),
            plots: Vec::new(),
        };
        let mut changes = changes.into_iter().peekable();
        for leaf in Leaves::new(Arc::clone(&self.old), Order::Ascending, Bound::Unbounded) {
            let (key, content) = leaf?;
            while let Some((new, held)) = changes.next_if(|(changed, _)| *changed < key) {
                writing.put(new, held)?;
            }
            match changes.next_if(|(changed, _)| *changed == key) {
                Some((_, held)) => writing.put(key, held)?,
                None => writing.put(key, Some(content))?,
            }
        }
        for (new, held) in changes {
            writing.put(new, held)?;
        }
        writing.cut(self.bounds.end().map(<[u8]>::to_vec))?;
        self.nursery.sync()?;
        let Writing { fields, plots, .. } = writing;
        Ok(Merged {
            old: self.old.iter().map(|field| field.id()).collect(),
            bounds: self.bounds,
            fields,
            plots,
        })
    }
}

/// Fields as they are written, one after another.
struct Writing<'m> {
    nursery: &'m Nursery,
    /// The first key of the next field.
    start: Vec<u8>,
    /// Those not written yet.
    leaves: Vec<Leaf>,
    /// How many bytes `leaves` take.
    size: usize,
    fields: Vec<Arc<Field>>,
    plots: Vec<Plot>,
}

impl Writing<'_> {
    /// Adds a leaf, and writes a field once there are enough for two.
    fn put(&mut self, key: Vec<u8>, content: Option<Vec<u8>>) -> Result<(), FieldError> {
        let Some(content) = content else {
            return Ok(());
        };
        let leaf = (key, content);
        self.size = self.size.saturating_add(size(&leaf));
        self.leaves.push(leaf);
        let enough = self.size.checked_sub(FIELD.saturating_mul(2));
        enough.map_or(Ok(()), |_over| self.halve())
    }

    /// Writes the first of the leaves there are, enough for a field, as
    /// one.
    fn halve(&mut self) -> Result<(), FieldError> {
        let mut filled = 0_usize;
        let full = self.leaves.iter().position(|leaf| {
            filled = filled.saturating_add(size(leaf));
            filled >= FIELD
        });
        let after = full.map_or(0, |last| last.saturating_add(1));
        let rest = self.leaves.split_off(after.min(self.leaves.len()));
        if let (Some((last, _)), Some((next, _))) = (self.leaves.last(), rest.first()) {
            self.cut(Some(between(last, next)))?;
            self.leaves.clear();
        }
        self.leaves.extend(rest);
        self.size = self.leaves.iter().map(size).sum();
        Ok(())
    }

    /// Writes the leaves there are as a field, whose keys are before `end`,
    /// and starts another there.
    fn cut(&mut self, end: Option<Vec<u8>>) -> Result<(), FieldError> {
        let next = end.clone().unwrap_or_default();
        let bounds = Bounds::new(std::mem::replace(&mut self.start, next), end);
        let (field, plots) = self.nursery.write(&bounds, &self.leaves)?;
        self.fields.push(Arc::new(field));
        self.plots.extend(plots);
        Ok(())
    }
}

/// How many bytes a leaf takes.
const fn size((key, content): &Leaf) -> usize {
    key.len().saturating_add(content.len())
}

/// Fields written anew: see [`Fields::install`].
///
/// [`Fields::install`]: crate::Fields::install
#[derive(Debug)]
pub struct Merged {
    bounds: Bounds,
    /// The fields they take the place of.
    old: Vec<FieldId>,
    fields: Vec<Arc<Field>>,
    plots: Vec<Plot>,
}

impl Merged {
    /// The keys they are of.
    #[must_use]
    pub const fn bounds(&self) -> &Bounds {
        &self.bounds
    }

    /// Their plots, in the order of their keys: all that the tree held
    /// within the bounds as the merge started.
    #[must_use]
    pub fn plots(&self) -> &[Plot] {
        &self.plots
    }

    /// `held`, all the fields of a state, with them in place of those they
    /// were merged from: unless those are no longer all there.
    pub(crate) fn in_place(&self, held: &[Arc<Field>]) -> Option<Arc<[Arc<Field>]>> {
        let is_old = |field: &&Arc<Field>| self.old.contains(&field.id());
        let start = held.iter().take_while(|field| !is_old(field)).count();
        let (before, from) = held.split_at_checked(start)?;
        let (old, after) = from.split_at_checked(self.old.len())?;
        let same = old
            .iter()
            .map(|field| field.id())
            .eq(self.old.iter().copied());
        let whole = !self.old.is_empty() || held.is_empty();
        (same && whole).then(|| [before, &self.fields, after].concat().into())
    }
}
