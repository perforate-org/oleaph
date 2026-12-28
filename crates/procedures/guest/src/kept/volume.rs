//! Volumes: bytes that an app lays out itself.

use std::ops::Range;

use oleaph_data::Key;

use crate::area::pages::{Pages, Slot};
use crate::call::{Query, Update};
use crate::error::{Error, Refusal};
use crate::kept::path::{Path, ScopeKey, Standard};

/// Bytes that an app lays out itself, in pages of 4 KiB: for a structure
/// that maps do not make well, such as a file of a library's own.
///
/// It is read and written at any byte, as Wasm's memory is, and
/// [grows](Self::grow) by pages, zeros at first. What a call writes is there
/// for its later reads, and applies with all else the call writes, or not at
/// all.
///
/// Each page has a key of its own, so a volume may be as large as its space.
/// A page takes as much as is written in it, up to the zeros it ends in.
///
/// ```
/// use oleaph_procedure::{Error, Update, Volume};
///
/// /// Adds a line to the end of a text: where it begins.
/// fn add(update: &mut Update<'_>, end: u64, line: &str) -> Result<u64, Error> {
///     let text = Volume::named("text");
///     let next = end + line.len() as u64;
///     let needed = next.div_ceil(Volume::PAGE as u64) as u32;
///     let size = text.size(update)?;
///     text.grow(update, needed.saturating_sub(size))?;
///     text.write(update, end, line.as_bytes())?;
///     Ok(end)
/// }
/// ```
#[derive(Debug, Clone)]
pub struct Volume {
    path: Path,
    pages: Pages,
}

/// Which pages a volume has: from the first up to the end.
type Extent = Range<u32>;

impl Volume {
    /// How many bytes a page is.
    pub const PAGE: usize = Pages::SIZE;

    /// The volume `name`.
    #[must_use]
    pub fn named(name: &str) -> Self {
        Self::at(Path::named(name))
    }

    /// The volume at `path`.
    pub(crate) fn at(path: Path) -> Self {
        Self {
            pages: Pages::of(path.holding(Standard::Volume)),
            path,
        }
    }

    /// The volume for `key`, of as many as there are keys. See
    /// [`Scope::of`](crate::Scope::of).
    #[must_use]
    pub fn of<K: ScopeKey + ?Sized>(&self, key: &K) -> Self {
        Self::at(self.path.of(key))
    }

    /// The volume in the plot `plot`. See
    /// [`Scope::in_plot`](crate::Scope::in_plot).
    #[must_use]
    pub fn in_plot<P: Key>(&self, plot: &P) -> Self {
        Self::at(self.path.in_plot(plot))
    }

    /// The bytes that every key of the volume begins with: what a procedure
    /// that reaches it declares.
    #[must_use]
    pub fn prefix(&self) -> &[u8] {
        self.pages.prefix()
    }

    /// How many pages it has, those [dropped](Self::drop_before) included:
    /// none before it [grows](Self::grow).
    ///
    /// # Errors
    ///
    /// When the database refuses it.
    pub fn size(&self, query: &Query<'_>) -> Result<u32, Error> {
        Ok(self.extent(*query)?.end)
    }

    /// Adds `pages` pages of zeros at its end: how many it had.
    ///
    /// # Errors
    ///
    /// [`Error::OutOfBounds`] when it would have more than `u32` counts, and
    /// when the database refuses it.
    pub fn grow(&self, update: &mut Update<'_>, pages: u32) -> Result<u32, Error> {
        let had = self.extent(**update)?;
        if pages != 0 {
            let end = had.end.checked_add(pages).ok_or(Error::OutOfBounds)?;
            self.extend(had.start..end)?;
        }
        Ok(had.end)
    }

    /// Reads the bytes from `offset` on into all of `into`.
    ///
    /// # Errors
    ///
    /// [`Error::OutOfBounds`] when they do not all lie in its pages, and when
    /// the database refuses it.
    pub fn read(&self, query: &Query<'_>, offset: u64, into: &mut [u8]) -> Result<(), Error> {
        let mut rest = into;
        for (page, within) in parts(offset, rest.len(), &self.extent(*query)?)? {
            let (part, after) = rest.split_at_mut_checked(within.len()).unwrap_or_default();
            rest = after;
            let read = self.pages.read(Slot::Page(page), within.start, part);
            read.map_err(Refusal::from)?;
        }
        Ok(())
    }

    /// Writes `bytes` from `offset` on.
    ///
    /// # Errors
    ///
    /// As [`Self::read`]: nothing of it is written when a part of it lies
    /// outside.
    pub fn write(&self, update: &mut Update<'_>, offset: u64, bytes: &[u8]) -> Result<(), Error> {
        let mut rest = bytes;
        let mut written = Vec::new();
        for (page, within) in parts(offset, rest.len(), &self.extent(**update)?)? {
            let (part, after) = rest.split_at_checked(within.len()).unwrap_or_default();
            rest = after;
            let slot = Slot::Page(page);
            if part.len() == Self::PAGE {
                written.push((slot, part.to_vec()));
                continue;
            }
            let mut held = self.pages.get(slot).map_err(Refusal::from)?;
            held.resize(held.len().max(within.end), 0);
            if let Some(there) = held.get_mut(within) {
                there.copy_from_slice(part);
            }
            written.push((slot, held));
        }
        Ok(self.pages.put(written, None).map_err(Refusal::from)?)
    }

    /// Drops the pages before `page`, which takes their room: no other page
    /// moves, and no read or write reaches them any more.
    ///
    /// # Errors
    ///
    /// [`Error::OutOfBounds`] when `page` is past its end, and when the
    /// database refuses it.
    pub fn drop_before(&self, update: &mut Update<'_>, page: u32) -> Result<(), Error> {
        let had = self.extent(**update)?;
        if page > had.end {
            return Err(Error::OutOfBounds);
        }
        let dropped = had.start..page;
        if !dropped.is_empty() {
            self.extend(page..had.end)?;
            self.pages.drop_all(&dropped).map_err(Refusal::from)?;
        }
        Ok(())
    }

    /// Which pages it has.
    fn extent(&self, _query: Query<'_>) -> Result<Extent, Error> {
        let mut held = [0; 8];
        let read = self.pages.read(Slot::Extent, 0, &mut held);
        read.map_err(Refusal::from)?;
        let [a, b, c, d, start @ ..] = held;
        Ok(u32::from_le_bytes(start)..u32::from_le_bytes([a, b, c, d]))
    }

    /// Has it have the pages `extent`.
    fn extend(&self, extent: Extent) -> Result<(), Error> {
        let held = [extent.end.to_le_bytes(), extent.start.to_le_bytes()].concat();
        let extended = self.pages.put(vec![(Slot::Extent, held)], None);
        Ok(extended.map_err(Refusal::from)?)
    }
}

/// The parts that the `len` bytes from `offset` on have in each page they
/// reach, of a volume that has the pages `extent`: the page, and which of its
/// bytes.
fn parts(
    offset: u64,
    len: usize,
    extent: &Extent,
) -> Result<impl Iterator<Item = (u32, Range<usize>)> + use<>, Error> {
    let size = u64::try_from(Volume::PAGE).unwrap_or(u64::MAX);
    let start = move |page: u32| u64::from(page).saturating_mul(size);
    let end = u64::try_from(len).map_err(|_| Error::OutOfBounds)?;
    let end = offset.checked_add(end).ok_or(Error::OutOfBounds)?;
    if offset < start(extent.start) || end > start(extent.end) {
        return Err(Error::OutOfBounds);
    }
    let count = |pages: u64| u32::try_from(pages).map_err(|_| Error::OutOfBounds);
    let pages = count(offset.div_euclid(size))?..count(end.div_ceil(size))?;
    // Which byte of `page` the byte `at` of the volume is, or the one next to it.
    let within = move |page, at: u64| {
        let at = at.saturating_sub(start(page));
        usize::try_from(at).map_or(Volume::PAGE, |at| at.min(Volume::PAGE))
    };
    let parts = pages.map(move |page| (page, within(page, offset)..within(page, end)));
    Ok(parts.filter(|(_, part)| !part.is_empty()))
}

#[cfg(test)]
mod tests;
