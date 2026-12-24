//! What the shards hold of the indexes, as a query asked for it.

use oleaph_gql::{Listing, Mark, Stretch};
use oleaph_storage::{End, KeyValue, Span};

use crate::remote::{Look, Sight, Sweep};
use crate::shards::Error;

/// All entries of a span that one shard held.
pub(super) type Piece = (Span, Vec<KeyValue>);

/// The entries in some stretches, by what the shards were asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Entries {
    /// What the key of the mark that a query reads held.
    mark: Option<Vec<u8>>,
    /// The pieces of each stretch, in key order.
    stretches: Vec<Vec<Piece>>,
}

impl Entries {
    /// Those of `stretches`, beside `mark`.
    pub(super) const fn new(mark: Option<Vec<u8>>, stretches: Vec<Vec<Piece>>) -> Self {
        Self { mark, stretches }
    }

    /// What was read: all pieces.
    pub(super) fn pieces(&self) -> impl Iterator<Item = &Piece> {
        self.stretches.iter().flatten()
    }

    /// As a query reads them.
    ///
    /// # Errors
    ///
    /// [`Error::Failed`] when the mark is none.
    pub(super) fn listing(self) -> Result<Listing, Error> {
        let mark = Mark::decode(self.mark.as_deref());
        let whole = |pieces: Vec<Piece>| pieces.into_iter().flat_map(|(_, held)| held).collect();
        Ok(Listing {
            mark: mark.map_err(|error| Error::Failed(error.to_string()))?,
            entries: self.stretches.into_iter().map(whole).collect(),
        })
    }
}

/// Stretches on their way to being read, a part after another and all of
/// them at once.
#[derive(Debug)]
pub(super) struct Sweeping {
    read: Vec<Vec<Piece>>,
    /// The rest of those that have one, each with its place.
    unread: Vec<(usize, Span)>,
}

impl Sweeping {
    /// The start of reading `stretches`. Nothing is read of one that is
    /// empty.
    pub(super) fn of(stretches: &[Stretch]) -> Self {
        let spans = stretches.iter().enumerate().filter_map(|(place, stretch)| {
            let end = End::Before(stretch.end.clone());
            Some((place, Span::new(stretch.start.clone(), end)?))
        });
        Self {
            read: vec![Vec::new(); stretches.len()],
            unread: spans.collect(),
        }
    }

    /// Whether all is read.
    pub(super) const fn is_done(&self) -> bool {
        self.unread.is_empty()
    }

    /// What reads the next part of each that is not read.
    pub(super) fn looks(&self) -> Vec<Look> {
        let beside = self.unread.len();
        let spans = self.unread.iter().map(|(_, span)| span.clone());
        spans
            .map(|span| Look::Sweep(Sweep::new(span, beside)))
            .collect()
    }

    /// Notes what the [`Sweeping::looks`] found; `None` when it is no answer
    /// to them.
    pub(super) fn note(&mut self, sights: impl ExactSizeIterator<Item = Sight>) -> Option<()> {
        let asked = std::mem::take(&mut self.unread);
        if asked.len() != sights.len() {
            return None;
        }
        for ((place, span), sight) in asked.into_iter().zip(sights) {
            let Sight::Swept(swept) = sight else {
                return None;
            };
            let (span, held, rest) = swept.of(span)?;
            self.read.get_mut(place)?.push((span, held));
            self.unread.extend(rest.map(|rest| (place, rest)));
        }
        Some(())
    }

    /// What was read, beside `mark`.
    pub(super) fn finish(self, mark: Option<Vec<u8>>) -> Entries {
        Entries::new(mark, self.read)
    }
}
