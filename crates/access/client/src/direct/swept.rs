//! What the shards hold of the indexes, as a query asked for it.

use std::collections::BTreeMap;

use oleaph_codec::Way;
use oleaph_gql::{Listing, Mark, Page, Paged, Stretch};
use oleaph_storage::{End, KeyValue, Span};

use crate::remote::{Look, Sight, Sweep};
use crate::shards::Error;

/// All entries of a span that one shard held, the way round they were read.
pub(super) type Piece = (Span, Vec<KeyValue>);

/// What the keys of marks held.
pub(super) type Marks = BTreeMap<Vec<u8>, Option<Vec<u8>>>;

/// The entries in some stretches, by what the shards were asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Entries {
    marks: Marks,
    /// The pieces of each stretch, one after another.
    stretches: Vec<Vec<Piece>>,
}

impl Entries {
    /// Those of `stretches`, beside `marks`.
    pub(super) const fn new(marks: Marks, stretches: Vec<Vec<Piece>>) -> Self {
        Self { marks, stretches }
    }

    /// The keys of the marks that were read.
    pub(super) fn marks(&self) -> impl Iterator<Item = &Vec<u8>> {
        self.marks.keys()
    }

    /// What was read: all pieces.
    pub(super) fn pieces(&self) -> impl Iterator<Item = &Piece> {
        self.stretches.iter().flatten()
    }

    /// The mark that `key` held.
    fn mark(&self, key: &[u8]) -> Result<Mark, Error> {
        let mark = Mark::decode(self.marks.get(key).and_then(Option::as_deref));
        mark.map_err(|error| Error::Failed(error.to_string()))
    }

    /// The entries of each stretch.
    fn whole(self) -> impl Iterator<Item = Vec<KeyValue>> {
        let whole = |pieces: Vec<Piece>| pieces.into_iter().flat_map(|(_, held)| held).collect();
        self.stretches.into_iter().map(whole)
    }

    /// As a query reads them.
    ///
    /// # Errors
    ///
    /// [`Error::Failed`] when the mark is none.
    pub(super) fn listing(self) -> Result<Listing, Error> {
        Ok(Listing {
            mark: self.mark(&Mark::read_key())?,
            entries: self.whole().collect(),
        })
    }

    /// As a query reads `pages`, which it asked for.
    ///
    /// # Errors
    ///
    /// As [`Entries::listing`].
    pub(super) fn paged(self, pages: &[Page]) -> Result<Vec<Paged>, Error> {
        let marks = pages
            .iter()
            .map(|page| self.mark(&Mark::key(page.partition)));
        let marks: Vec<_> = marks.collect::<Result<_, _>>()?;
        let found = marks.into_iter().zip(self.whole());
        Ok(found
            .map(|(mark, entries)| Paged { mark, entries })
            .collect())
    }
}

/// The rest of a stretch.
#[derive(Debug, Clone)]
struct Unread {
    /// Which it is.
    place: usize,
    span: Span,
    way: Way,
    /// How many more entries are wanted.
    most: u32,
}

/// Stretches on their way to being read, a part after another and all of
/// them at once.
#[derive(Debug)]
pub(super) struct Sweeping {
    read: Vec<Vec<Piece>>,
    /// The rest of those that have one.
    unread: Vec<Unread>,
}

impl Sweeping {
    /// The start of reading `stretches`, from the start of each on.
    pub(super) fn of(stretches: &[Stretch]) -> Self {
        Self::begun(stretches.iter().map(|stretch| (stretch, Way::Up, u32::MAX)))
    }

    /// The start of reading `pages`.
    pub(super) fn paged(pages: &[Page]) -> Self {
        Self::begun(
            pages
                .iter()
                .map(|page| (&page.stretch, page.way, page.most)),
        )
    }

    /// The start of reading `wanted`: so many of a stretch at most, from one
    /// end on. Nothing is read of one that is empty.
    fn begun<'w>(wanted: impl ExactSizeIterator<Item = (&'w Stretch, Way, u32)>) -> Self {
        let read = vec![Vec::new(); wanted.len()];
        let unread = wanted
            .enumerate()
            .filter_map(|(place, (stretch, way, most))| {
                let end = End::Before(stretch.end.clone());
                let span = Span::new(stretch.start.clone(), end)?;
                (most > 0).then_some(Unread {
                    place,
                    span,
                    way,
                    most,
                })
            });
        Self {
            unread: unread.collect(),
            read,
        }
    }

    /// Whether all is read.
    pub(super) const fn is_done(&self) -> bool {
        self.unread.is_empty()
    }

    /// What reads the next part of each that is not read.
    pub(super) fn looks(&self) -> Vec<Look> {
        let beside = self.unread.len();
        let looks = self.unread.iter().map(|unread| {
            let sweep = Sweep::new(unread.span.clone(), beside);
            Look::Sweep(sweep.first(unread.way, unread.most))
        });
        looks.collect()
    }

    /// Notes what the [`Sweeping::looks`] found; `None` when it is no answer
    /// to them.
    pub(super) fn note(&mut self, sights: impl ExactSizeIterator<Item = Sight>) -> Option<()> {
        let asked = std::mem::take(&mut self.unread);
        if asked.len() != sights.len() {
            return None;
        }
        for (mut unread, sight) in asked.into_iter().zip(sights) {
            let Sight::Swept(swept) = sight else {
                return None;
            };
            let (span, held, rest) = swept.of(unread.span, unread.way)?;
            let most = unread.most.checked_sub(u32::try_from(held.len()).ok()?)?;
            self.read.get_mut(unread.place)?.push((span, held));
            if let Some(rest) = rest
                && most > 0
            {
                unread.span = rest;
                unread.most = most;
                self.unread.push(unread);
            }
        }
        Some(())
    }

    /// What was read, beside `marks`.
    pub(super) fn finish(self, marks: Marks) -> Entries {
        Entries::new(marks, self.read)
    }
}
