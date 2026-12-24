//! What changed in a plot since its page was written.
//!
//! ```text
//! note:  how many groups of the page have a change, then for each:
//!          its place among them | how many leaves it has since, one at
//!            least | the hash of those [32]
//!        for each key that changed, in order:
//!          key len | key | 1, the digest of what it holds [32], or 0: it is gone
//! ```
//!
//! A length, a place and a count are as [`put_len`] writes them. With the
//! hashes, only the groups that change again are hashed again.

use std::borrow::Cow;

use oleaph_codec::{DecodeError, Reader};
use oleaph_crypto::merkle::{Digest, Leaves, Plot, Reach};

use crate::FieldError;
use crate::len::{put_len, read_len};
use crate::over::over;
use crate::page::{Change, Held, Known, Page, When};

/// A key that was written, with the digest of what it holds since: none for
/// one that holds nothing.
pub type Written = (Vec<u8>, Option<Digest>);

/// What changed in a plot since its page was written.
pub(crate) struct Since<'n> {
    /// What the groups of the page with a change became.
    known: Vec<Known>,
    /// The keys that changed, in order, each with what it holds now.
    keys: Vec<Change<'n>>,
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
                known.push(Known::read(&mut reader)?);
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

    /// The keys that changed, in order, with the leaves of `page` that no
    /// longer belong in `plot` as gone.
    ///
    /// Keys that went may have left the plot smaller than the page, and
    /// others written where they were since are leaves of their own.
    fn own<'p>(&'p self, plot: &Plot, page: &'p Page) -> Cow<'p, [Change<'p>]> {
        let reach = plot.stand().reach();
        let is_out = |(key, _): &(&[u8], Held<'_>)| !reach.takes(key);
        // What takes the first and the last takes all.
        let mut ends = page.leaves();
        let ends = [ends.next(), ends.next_back()];
        if !ends.iter().flatten().any(is_out) {
            return Cow::Borrowed(&self.keys);
        }
        let out = page.leaves().filter(is_out);
        let out = out.map(|(key, _)| (key, (None, When::Before)));
        let mut own: Vec<Change<'p>> = self.keys.iter().copied().chain(out).collect();
        own.sort_unstable_by_key(|(key, _)| *key);
        Cow::Owned(own)
    }

    /// The leaves of `plot`, whose page is `page`.
    pub(crate) fn leaves(&self, plot: &Plot, page: &Page) -> Leaves {
        let own = self.own(plot, page);
        let own = own.iter().map(|(key, (digest, _))| (*key, *digest));
        page.digests(&own.collect::<Vec<_>>())
    }

    /// What `plot`, whose page is `page`, becomes: none when no leaf is
    /// left. It notes all this.
    pub(crate) fn plot(&self, plot: &Plot, page: &Page) -> Result<Option<Plot>, FieldError> {
        let own = self.own(plot, page);
        let Some((stand, known)) = page.goes_on(&own, &self.known) else {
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
        for of in known {
            of.put(&mut note)?;
        }
        // Those it takes lie side by side.
        let is_out = |(key, _): &&Change<'_>| !reach.takes(key);
        let before = self.keys.iter().take_while(is_out).count();
        let from = self.keys.get(before..).unwrap_or_default();
        let after = from.iter().rev().take_while(is_out).count();
        let within = from.len().saturating_sub(after);
        for (key, (digest, _)) in from.iter().take(within) {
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
