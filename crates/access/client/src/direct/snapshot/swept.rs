//! What the shards hold of the indexes, as a query asked for it.

use std::collections::BTreeMap;

use oleaph_codec::Order;
use oleaph_gql::{Beginning, Listing, Mark, Page, Paged, Stretch};
use oleaph_storage::{End, KeyValue, Limit, Span, Window};

use crate::remote::{Look, MOST_SWEPT, Sight};
use crate::shards::Error;

/// All entries of a span that one shard held, in the order they were read.
pub(in crate::direct) type Piece = (Span, Vec<KeyValue>);

/// What the keys of marks held.
pub(in crate::direct) type Marks = BTreeMap<Vec<u8>, Option<Vec<u8>>>;

/// The entries in some stretches, by what the shards were asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::direct) struct Entries {
    marks: Marks,
    /// The pieces of each stretch, one after another.
    stretches: Vec<Vec<Piece>>,
}

impl Entries {
    /// Those of `stretches`, beside `marks`.
    pub(in crate::direct) const fn new(marks: Marks, stretches: Vec<Vec<Piece>>) -> Self {
        Self { marks, stretches }
    }

    /// The keys of the marks that were read.
    pub(in crate::direct) fn marks(&self) -> impl Iterator<Item = &Vec<u8>> {
        self.marks.keys()
    }

    /// The pieces of each stretch.
    pub(in crate::direct) fn into_stretches(self) -> Vec<Vec<Piece>> {
        self.stretches
    }

    /// What was read: all pieces.
    pub(in crate::direct) fn pieces(&self) -> impl Iterator<Item = &Piece> {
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

    /// All of them, in the order they were read.
    pub(in crate::direct) fn into_entries(self) -> Vec<KeyValue> {
        self.whole().flatten().collect()
    }

    /// As a query reads them.
    ///
    /// # Errors
    ///
    /// [`Error::Failed`] when the mark is none.
    pub(in crate::direct) fn listing(self) -> Result<Listing, Error> {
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
    pub(in crate::direct) fn paged(self, pages: &[Page]) -> Result<Vec<Paged>, Error> {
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
    order: Order,
    /// How many more entries are wanted.
    most: u32,
}

/// The span of `stretch`; `None` when it is empty.
fn spanned(stretch: &Stretch) -> Option<Span> {
    Span::new(stretch.start.clone(), End::Before(stretch.end.clone()))
}

/// Stretches on their way to being read, a part after another and all of
/// them at once.
#[derive(Debug)]
pub(in crate::direct) struct Sweeping {
    read: Vec<Vec<Piece>>,
    /// The rest of those that have one.
    unread: Vec<Unread>,
}

impl Sweeping {
    /// The start of reading `stretches`, from the start of each on.
    pub(in crate::direct) fn of(stretches: &[Stretch]) -> Self {
        Self::begun(
            stretches
                .iter()
                .map(|stretch| (spanned(stretch), Order::Ascending, u32::MAX)),
        )
    }

    /// The start of reading the entries of `window`.
    pub(in crate::direct) fn through(window: &Window) -> Self {
        let most = u32::try_from(window.limit().most()).unwrap_or(u32::MAX);
        Self::begun([(Some(window.span().clone()), window.order(), most)].into_iter())
    }

    /// The start of reading `beginnings`.
    pub(super) fn beginnings(beginnings: &[Beginning]) -> Self {
        let each = beginnings.iter();
        Self::begun(each.map(|one| (spanned(&one.stretch), Order::Ascending, one.most)))
    }

    /// The start of reading the first entry of each of `spans`.
    pub(in crate::direct) fn first_of_each(spans: &[Span]) -> Self {
        let spans = spans.iter().cloned();
        Self::begun(spans.map(|span| (Some(span), Order::Ascending, 1)))
    }

    /// The start of reading `pages`.
    pub(in crate::direct) fn paged(pages: &[Page]) -> Self {
        Self::begun(
            pages
                .iter()
                .map(|page| (spanned(&page.stretch), page.order, page.most)),
        )
    }

    /// The start of reading `wanted`: so many of a span at most, from one end
    /// on.
    fn begun(wanted: impl ExactSizeIterator<Item = (Option<Span>, Order, u32)>) -> Self {
        let read = vec![Vec::new(); wanted.len()];
        let unread = wanted
            .enumerate()
            .filter_map(|(place, (span, order, most))| {
                let span = span.filter(|_| most > 0)?;
                Some(Unread {
                    place,
                    span,
                    order,
                    most,
                })
            });
        Self {
            unread: unread.collect(),
            read,
        }
    }

    /// What reads the next part of each that is not read, all of which one
    /// shard may be asked for: each reads its share of what one answers with.
    /// Nothing, once all is read.
    pub(in crate::direct) fn looks(&self) -> Vec<Look> {
        let beside = u64::try_from(self.unread.len()).unwrap_or(u64::MAX);
        let bytes = MOST_SWEPT.checked_div(beside).unwrap_or(MOST_SWEPT).max(1);
        let looks = self.unread.iter().map(|unread| {
            let limit = Limit::entries(unread.most.into()).within(bytes);
            Look::Sweep(Window::new(unread.span.clone(), unread.order, limit))
        });
        looks.collect()
    }

    /// Notes what the [`Sweeping::looks`] found; `None` when it is no answer
    /// to them.
    pub(in crate::direct) fn note(
        &mut self,
        sights: impl ExactSizeIterator<Item = Sight>,
    ) -> Option<()> {
        let asked = std::mem::take(&mut self.unread);
        if asked.len() != sights.len() {
            return None;
        }
        for (mut unread, sight) in asked.into_iter().zip(sights) {
            let Sight::Swept(swept) = sight else {
                return None;
            };
            let (span, held, rest) = swept.of(unread.span, unread.order)?;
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
    pub(in crate::direct) fn finish(self, marks: Marks) -> Entries {
        Entries::new(marks, self.read)
    }
}
