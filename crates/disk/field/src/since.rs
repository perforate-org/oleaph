//! What changed in a plot since its page was written.
//!
//! ```text
//! note:  how many groups of the page have a change, then for each:
//!          its place among them | the hash of its leaves since [32]
//!        for each key that changed, in order:
//!          key len | key | 1, the digest of what it holds [32], or 0: it is gone
//! ```
//!
//! A length, and a place, is as [`put_len`] writes it. With the hashes, only
//! the groups that change again are hashed again.

use oleaph_codec::{DecodeError, Reader};
use oleaph_crypto::merkle::{Digest, Leaves, Plot, Reach};

use crate::FieldError;
use crate::len::{put_len, read_len};
use crate::over::over;
use crate::page::{Held, Known, Page};

/// A key that was written, with the digest of what it holds since: none for
/// one that holds nothing.
pub type Written = (Vec<u8>, Option<Digest>);

/// When a key of a plot changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum When {
    /// By the time the plot noted what its groups became.
    Before,
    /// After that.
    Now,
}

/// A key that changed, with the digest of what it holds now, and when.
type Changed<'n> = (&'n [u8], (Option<Digest>, When));

/// What changed in a plot since its page was written.
pub(crate) struct Since<'n> {
    /// What the groups of the page with a change became.
    known: Vec<Known>,
    /// The keys that changed, in order, each with what it holds now.
    keys: Vec<Changed<'n>>,
}

impl<'n> Since<'n> {
    /// What `plot` noted.
    pub(crate) fn of(plot: &'n Plot) -> Result<Self, FieldError> {
        let note = plot.note();
        let read = |mut reader: Reader<'n>| {
            let mut known = Vec::new();
            let groups = match note {
                [] => 0,
                _ => read_len(&mut reader)?,
            };
            for _ in 0..groups {
                let group = read_len(&mut reader)?;
                known.push((group, Digest::new(reader.read()?)));
            }
            let mut keys = Vec::new();
            while reader.remaining() > 0 {
                let len = read_len(&mut reader)?;
                let key = reader.take(len)?;
                let digest = match reader.read::<u8>()? {
                    0 => None,
                    1 => Some(Digest::new(reader.read()?)),
                    other => return Err(DecodeError::Tag(other)),
                };
                keys.push((key, (digest, When::Before)));
            }
            Ok(Self { known, keys })
        };
        read(Reader::new(note)).map_err(|_: DecodeError| FieldError::Note)
    }

    /// The same, with `written`, keys in order, after it.
    pub(crate) fn with(self, written: impl IntoIterator<Item = &'n Written>) -> Self {
        let written = written.into_iter();
        let now = written.map(|(key, digest)| (key.as_slice(), (*digest, When::Now)));
        Self {
            keys: over(self.keys, now).collect(),
            ..self
        }
    }

    /// Each key that changed, in order.
    fn keys(&self) -> impl Iterator<Item = (&'n [u8], Option<Digest>)> {
        self.keys.iter().map(|(key, (digest, _))| (*key, *digest))
    }

    /// Those, with the leaves of `page` that no longer belong in `plot` as
    /// gone.
    ///
    /// Keys that went may have left the plot smaller than the page, and
    /// others written where they were since are leaves of their own.
    fn own<'p>(&self, plot: &Plot, page: &'p Page) -> Vec<(&'p [u8], Option<Digest>)>
    where
        'n: 'p,
    {
        let reach = plot.stand().reach();
        let is_out = |(key, _): &(&[u8], Held<'_>)| !reach.takes(key);
        let mut own: Vec<_> = self.keys().collect();
        // What takes the first and the last takes all.
        let mut ends = page.leaves();
        let ends = [ends.next(), ends.next_back()];
        if ends.iter().flatten().any(is_out) {
            let out = page.leaves().filter(is_out);
            own.extend(out.map(|(key, _)| (key, None)));
            own.sort_unstable();
        }
        own
    }

    /// The leaves of `plot`, whose page is `page`.
    pub(crate) fn leaves(&self, plot: &Plot, page: &Page) -> Leaves {
        page.digests(&self.own(plot, page))
    }

    /// What `plot`, whose page is `page`, becomes: none when no leaf is
    /// left. It notes all this.
    pub(crate) fn plot(&self, plot: &Plot, page: &Page) -> Result<Option<Plot>, FieldError> {
        let is_new = |key: &[u8]| {
            let place = self.keys.binary_search_by(|(other, _)| (*other).cmp(key));
            let changed = place.ok().and_then(|at| self.keys.get(at));
            changed.is_some_and(|(_, (_, when))| *when == When::Now)
        };
        let own = self.own(plot, page);
        let Some((stand, known)) = page.goes_on(&own, &self.known, is_new) else {
            return Ok(None);
        };
        let note = self.note(&stand.reach(), &known)?;
        Ok(Some(Plot::new(&stand, plot.place()).noted(note)))
    }

    /// The keys that `reach` takes, for the plot to note, with what the
    /// groups became, `known`.
    fn note(&self, reach: &Reach<'_>, known: &[Known]) -> Result<Box<[u8]>, FieldError> {
        let mut note = Vec::new();
        put_len(&mut note, known.len())?;
        for (group, hash) in known {
            put_len(&mut note, *group)?;
            note.extend_from_slice(hash.as_bytes());
        }
        for (key, digest) in self.keys().filter(|(key, _)| reach.takes(key)) {
            put_len(&mut note, key.len())?;
            note.extend_from_slice(key);
            note.push(u8::from(digest.is_some()));
            if let Some(digest) = digest {
                note.extend_from_slice(digest.as_bytes());
            }
        }
        Ok(note.into())
    }
}
