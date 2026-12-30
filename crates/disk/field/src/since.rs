//! What changed in a plot since its page was written.
//!
//! ```text
//! note:  how many keys of the page are gone, then for each:
//!          key len | key
//!        a sketch of the plot, as Sketch::put writes it: it shows the
//!          leaves that changed
//! ```
//!
//! A length and a count are as [`put_len`] writes them. The sketch has the
//! hashes beside the paths to the leaves it shows. So a write to one of
//! those, as to a key written often, takes no page; any other write takes
//! the page, and hashes only what is close to it.

use std::ops::Range;

use oleaph_codec::{DecodeError, Reader};
use oleaph_crypto::merkle::len::{put_len, read_len};
use oleaph_crypto::merkle::{Digest, Leaves, Plot, Reach, Sketch, Stand, Written};

use crate::FieldError;
use crate::page::Page;

use self::drawing::{Change, Drawing, Kept};
use self::over::over;

mod drawing;
mod over;

/// Where the digest of a leaf's content is.
#[derive(Debug, Clone, Copy)]
enum Named {
    /// The leaf is that of the page at this place.
    Page(usize),
    /// It changed since.
    Since(Digest),
}

/// What changed in a plot since its page was written.
#[derive(Debug, Default)]
pub(crate) struct Since<'n> {
    /// The plot with the leaves that changed shown, unless nothing did.
    sketch: Option<Sketch<'n>>,
    /// The keys of the page that are gone, in order.
    gone: Vec<&'n [u8]>,
}

impl<'n> Since<'n> {
    /// What `plot` noted.
    pub(crate) fn of(plot: &'n Plot) -> Result<Self, FieldError> {
        let read = |mut reader: Reader<'n>| {
            let mut gone = Vec::new();
            for _ in 0..read_len(&mut reader)? {
                let len = read_len(&mut reader)?;
                gone.push(reader.take(len)?);
            }
            let sketch = Some(Sketch::read(&mut reader)?);
            reader.finish()?;
            Ok(Self { sketch, gone })
        };
        match plot.note() {
            [] => Ok(Self::default()),
            note => read(Reader::new(note)).map_err(|_: DecodeError| FieldError::Note),
        }
    }

    /// The keys that changed, in order.
    fn changes(&self) -> impl Iterator<Item = Change<'n>> {
        let shown = self.sketch.iter().flat_map(Sketch::leaves);
        let gone = self.gone.iter().map(|key| (*key, None));
        over(shown.map(|(key, digest)| (key, Some(digest))), gone)
    }

    /// The leaves of `plot`, whose page is `page`.
    pub(crate) fn leaves(&self, plot: &Plot, page: &Page) -> Leaves {
        leaves(page, own(page, &plot.stand().reach()), self.changes())
    }

    /// What `plot` becomes when `written`, keys in order, are written to
    /// it: none when that takes its page.
    pub(crate) fn turned(
        &self,
        plot: &Plot,
        written: &[Written],
    ) -> Result<Option<Plot>, FieldError> {
        let sketch = self.sketch.as_ref();
        let Some((sketch, hash)) = sketch.and_then(|sketch| sketch.update(written)) else {
            return Ok(None);
        };
        let was = plot.stand();
        let stand = Stand::known((was.first(), was.last()), was.leaves(), hash);
        noted(&stand, plot.place(), (&self.gone, &sketch)).map(Some)
    }

    /// What `plot`, whose page is `page`, becomes when `written`, keys in
    /// order, are written to it: none when no leaf is left.
    pub(crate) fn redrawn(
        &self,
        plot: &Plot,
        page: &Page,
        written: &[Written],
    ) -> Result<Option<Plot>, FieldError> {
        let written = written
            .iter()
            .map(|(key, digest)| (key.as_slice(), *digest));
        let absent = self.gone.iter().filter_map(|key| page.place(key));
        let absent: Vec<usize> = absent.collect();
        let mut kept = Kept::new(page, own(page, &plot.stand().reach()), &absent);
        let mut drawing = Drawing::new(written.clone());
        let known = if let Some(sketch) = &self.sketch {
            drawing.sketch(sketch, &mut kept)?
        } else {
            drawing.leaves(&kept)?;
            Vec::new()
        };
        let parts = drawing.finish();
        if parts.is_empty() {
            return Ok(None);
        }
        let (sketch, stand) = Sketch::draw(&parts, known).ok_or(FieldError::Order)?;
        let gone = self.gone.iter().map(|key| (*key, None));
        let gone = over(gone, written).filter(|(_, held)| held.is_none());
        // Those that no longer belong in the plot are not its to note.
        let reach = stand.reach();
        let is_its = |key: &&[u8]| reach.takes(key) && page.place(key).is_some();
        let gone: Vec<&[u8]> = gone.map(|(key, _)| key).filter(is_its).collect();
        noted(&stand, plot.place(), (&gone, &sketch)).map(Some)
    }
}

/// The leaves of `page` that belong in a plot of `reach`, by their places:
/// keys that went may have left it smaller than the page, and others written
/// where they were since are leaves of their own.
fn own(page: &Page, reach: &Reach<'_>) -> Range<usize> {
    let is_in = |at: &usize| page.leaf(*at).is_some_and(|(key, _)| reach.takes(key));
    let mut places = page.places().filter(is_in);
    // They lie side by side.
    places.next().map_or(0..0, |first| {
        let last = places.next_back().unwrap_or(first);
        first..last.saturating_add(1)
    })
}

/// The keys of `all` that hold something.
fn held<'a, T>(
    all: impl Iterator<Item = (&'a [u8], Option<T>)>,
) -> impl Iterator<Item = (&'a [u8], T)> {
    all.filter_map(|(key, held)| Some((key, held?)))
}

/// The leaves of `page` at `own` with `changes`.
fn named<'a>(
    page: &'a Page,
    own: Range<usize>,
    changes: impl Iterator<Item = Change<'a>>,
) -> impl Iterator<Item = (&'a [u8], Named)> {
    let under = own.filter_map(|at| Some((page.leaf(at)?.0, Some(Named::Page(at)))));
    held(over(
        under,
        changes.map(|(key, digest)| (key, digest.map(Named::Since))),
    ))
}

/// The leaves of `page` at `own` with `changes`, each with the digest of
/// its content.
fn leaves<'a>(
    page: &'a Page,
    own: Range<usize>,
    changes: impl Iterator<Item = Change<'a>>,
) -> Leaves {
    let digest = |named| match named {
        Named::Page(at) => page.digest(at),
        Named::Since(digest) => Some(digest),
    };
    named(page, own, changes)
        .filter_map(|(key, named)| Some((key.to_vec(), digest(named)?)))
        .collect()
}

/// The plot `stand`, whose page is at `place`, with a note of the keys of
/// its page that are gone and a sketch of it.
fn noted(
    stand: &Stand<'_>,
    place: u64,
    (gone, sketch): (&[&[u8]], &Sketch<'_>),
) -> Result<Plot, FieldError> {
    let mut note = Vec::new();
    put_len(&mut note, gone.len())?;
    for key in gone {
        put_len(&mut note, key.len())?;
        note.extend_from_slice(key);
    }
    sketch.put(&mut note)?;
    Ok(Plot::new(stand, place).noted(note.into()))
}
