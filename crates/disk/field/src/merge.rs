//! Taking changes in: fields written anew from old ones and what changed
//! since.

use std::num::NonZeroUsize;
use std::ops::Bound;
use std::sync::Arc;

use oleaph_codec::Order;
use oleaph_crypto::merkle::{Plot, between};

use crate::FieldError;
use crate::bounds::Bounds;
use crate::field::{Content, Leaf};
use crate::leaves::Leaves;
use crate::nursery::Nursery;
use crate::strip::{Strip, StripName};

/// Fields side by side, in the order of their keys.
type Strips = Arc<[Arc<Strip>]>;

/// How many bytes of keys and contents a field holds at least, long ones
/// [counted](Content::weight) as less, unless a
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
    old: Arc<[Arc<Strip>]>,
    /// The first key it leaves to the last of those, if it leaves any.
    until: Option<Vec<u8>>,
}

impl Merging {
    /// Those to take the place of `old`, which lie side by side: or of
    /// all the keys within `whole`, for none.
    pub(crate) fn new(nursery: Nursery, old: Arc<[Arc<Strip>]>, whole: &Bounds) -> Self {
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
            until: None,
        }
    }

    /// The same of the keys before `at` alone: the last of the fields it was
    /// of keeps those from there on. That is for one with more changes than
    /// are to be taken at once.
    ///
    /// `at` is to be a key that the last of them is of, after its first. It
    /// changes nothing otherwise.
    #[must_use]
    pub fn until(self, at: Vec<u8>) -> Self {
        let last = self.old.last();
        let start = last.map_or_else(|| self.bounds.start(), |last| last.bounds().start());
        let is_within = start < at.as_slice() && self.bounds.end().is_none_or(|end| *at < *end);
        if is_within {
            Self {
                until: Some(at),
                ..self
            }
        } else {
            self
        }
    }

    /// The keys whose changes it takes.
    #[must_use]
    pub fn bounds(&self) -> Bounds {
        self.until.as_ref().map_or_else(
            || self.bounds.clone(),
            |until| Bounds::new(self.bounds.start().to_vec(), Some(until.clone())),
        )
    }

    /// The fields whose keys it writes anew, and what is left of the last.
    fn cut(&self) -> Result<(Strips, Option<Rest>), FieldError> {
        let Some(until) = &self.until else {
            return Ok((Arc::clone(&self.old), None));
        };
        let Some((last, before)) = self.old.split_last() else {
            let end = self.bounds.end().map(<[u8]>::to_vec);
            let bounds = Bounds::new(until.clone(), end);
            let (none, _) = self.nursery.write(&bounds, &[])?;
            let rest = Rest {
                strip: Arc::new(none),
                across: Vec::new(),
            };
            return Ok((Arc::default(), Some(rest)));
        };
        let ([anew, after], across) = last.cut(until)?;
        let rest = Rest {
            strip: Arc::new(after),
            across,
        };
        Ok(([before, &[Arc::new(anew)]].concat().into(), Some(rest)))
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
        let bounds = self.bounds();
        let (anew, rest) = self.cut()?;
        let (rest, mut across) =
            rest.map_or_else(Default::default, |rest| (Some(rest.strip), rest.across));
        let until = self.until.unwrap_or_default();
        let freed = across.split_off(across.partition_point(|(key, _)| *key < until));
        let mut writing = Writing {
            nursery: &self.nursery,
            start: bounds.start().to_vec(),
            leaves: Vec::new(),
            size: 0,
            ready: Vec::new(),
            fields: Vec::new(),
            plots: Vec::new(),
        };
        let mut changes = changes.into_iter().peekable();
        let kept = Leaves::new(anew, (Order::Ascending, Bound::Unbounded), Strip::contents);
        let here = |content: Vec<u8>| Content::Here(content.into());
        for leaf in kept.chain(
            across
                .into_iter()
                .map(|(key, content)| Ok((key, here(content)))),
        ) {
            let (key, content) = leaf?;
            while let Some((new, held)) = changes.next_if(|(changed, _)| *changed < key) {
                writing.put(new, held.map(here))?;
            }
            match changes.next_if(|(changed, _)| *changed == key) {
                Some((_, held)) => writing.put(key, held.map(here))?,
                None => writing.put(key, Some(content))?,
            }
        }
        for (new, held) in changes {
            writing.put(new, held.map(here))?;
        }
        writing.cut(bounds.end().map(<[u8]>::to_vec))?;
        writing.write(NonZeroUsize::MIN)?;
        self.nursery.sync()?;
        let Writing { fields, plots, .. } = writing;
        Ok(Merged {
            old: self.old.iter().map(|strip| strip.name()).collect(),
            bounds,
            fields,
            rest,
            freed,
            plots,
        })
    }
}

/// What is left of a field that keeps some of its keys.
struct Rest {
    strip: Arc<Strip>,
    /// The leaves of the plot across the cut.
    across: Vec<Leaf>,
}

/// A leaf to write, whose content may lie somewhere already.
type Laid = (Vec<u8>, Content<'static>);

/// Fields as they are written, one after another.
struct Writing<'m> {
    nursery: &'m Nursery,
    /// The first key of the next field.
    start: Vec<u8>,
    /// Those not written yet.
    leaves: Vec<Laid>,
    /// How many bytes `leaves` take.
    size: usize,
    /// Fields to write yet, side by side.
    ready: Vec<(Bounds, Vec<Laid>)>,
    fields: Vec<Arc<Strip>>,
    plots: Vec<Plot>,
}

impl Writing<'_> {
    /// Adds a leaf, and writes a field once there are enough for two.
    fn put(&mut self, key: Vec<u8>, content: Option<Content<'static>>) -> Result<(), FieldError> {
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
        }
        self.leaves.extend(rest);
        self.size = self.leaves.iter().map(size).sum();
        Ok(())
    }

    /// Has the leaves there are be a field, whose keys are before `end`,
    /// and starts another there.
    fn cut(&mut self, end: Option<Vec<u8>>) -> Result<(), FieldError> {
        let next = end.clone().unwrap_or_default();
        let bounds = Bounds::new(std::mem::replace(&mut self.start, next), end);
        self.ready.push((bounds, std::mem::take(&mut self.leaves)));
        let most = oleaph_hands::most();
        let room = most.get().checked_sub(self.ready.len());
        match room.and_then(NonZeroUsize::new) {
            Some(_) => Ok(()),
            None => self.write(most),
        }
    }

    /// Writes the fields that are ready in `hands` threads: more than one only
    /// where a merge writes many, as those threads are the ones the work of a
    /// shard's heights is split among, and would have that wait for the disk.
    fn write(&mut self, hands: NonZeroUsize) -> Result<(), FieldError> {
        let nursery = self.nursery;
        let ready = std::mem::take(&mut self.ready);
        let written = oleaph_hands::split(ready, hands, |(bounds, leaves)| {
            nursery.write(&bounds, &leaves)
        })?;
        for (field, plots) in written {
            self.fields.push(Arc::new(field));
            self.plots.extend(plots);
        }
        Ok(())
    }
}

/// How many bytes a leaf counts for.
fn size((key, content): &Laid) -> usize {
    key.len().saturating_add(content.weight())
}

/// Fields written anew: see [`Fields::install`].
///
/// [`Fields::install`]: crate::Fields::install
#[derive(Debug)]
pub struct Merged {
    bounds: Bounds,
    /// The fields they take the place of.
    old: Vec<StripName>,
    fields: Vec<Arc<Strip>>,
    /// What is left of the last of those, for the keys after them.
    rest: Option<Arc<Strip>>,
    freed: Vec<Leaf>,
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

    /// The fields, and their plots.
    pub(crate) fn into_fields(self) -> (Vec<Arc<Strip>>, Vec<Plot>) {
        (self.fields, self.plots)
    }

    /// Leaves after their bounds that are in no field any more once they are
    /// installed: those of a plot that keys on both sides belong in, as the
    /// merge read them.
    #[must_use]
    pub fn freed(&self) -> &[Leaf] {
        &self.freed
    }

    /// `held`, all the fields of a state, with them in place of those they
    /// were merged from: unless those are no longer all there.
    pub(crate) fn in_place(&self, held: &[Arc<Strip>]) -> Option<Arc<[Arc<Strip>]>> {
        let is_old = |strip: &&Arc<Strip>| self.old.contains(&strip.name());
        let start = held.iter().take_while(|field| !is_old(field)).count();
        let (before, from) = held.split_at_checked(start)?;
        let (old, after) = from.split_at_checked(self.old.len())?;
        let same = old
            .iter()
            .map(|strip| strip.name())
            .eq(self.old.iter().cloned());
        let whole = !self.old.is_empty() || held.is_empty();
        let rest = self.rest.as_slice();
        (same && whole).then(|| [before, &self.fields, rest, after].concat().into())
    }
}
