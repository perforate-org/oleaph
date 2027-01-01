//! Volumes: bytes that an app lays out itself.

use std::ops::Range;

use oleaph_data::{Format, Key, Malformed, Map, Path, ScopeKey, Standard, TOGETHER, marked};

use crate::area::pages::{Held, Pages, Slot, Stage};
use crate::call::{Query, Update, handling};
use crate::error::{Error, Refusal};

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
    /// Which formats its bytes were in, as if they were a map's.
    formats: Map<u32, Vec<u8>>,
    /// What makes the bytes of a format of those of the one before it.
    changes: Vec<(Format, Up)>,
}

/// Makes the bytes of a volume what they are since a change.
type Up = fn(&mut Update<'_>, &Volume) -> Result<(), Error>;

/// Whether what a volume holds is only to be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Use {
    Read,
    Write,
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
        let formats: Map<u32, Vec<u8>> = path.holding(Standard::Volume);
        Self {
            pages: Pages::of(formats.clone()),
            path,
            formats,
            changes: Vec::new(),
        }
    }

    /// The same volume at `path`.
    fn over(&self, path: Path) -> Self {
        let at = Self::at(path);
        Self {
            formats: self.formats.moved(at.prefix().to_vec()),
            changes: self.changes.clone(),
            ..at
        }
    }

    /// The same volume, whose bytes the change `number` of the app lays out
    /// another way: `up` makes the new ones of the old ones, in place.
    ///
    /// It gets the volume with what a call has written of it so far, all in
    /// memory, so the volume is to end within its first 16 MiB. The database
    /// has each volume changed while the app runs, and one that was not yet is
    /// changed as it is first read or written: a call that only reads keeps the
    /// outcome to itself.
    ///
    /// There is no way back, as of [`Map::change_for_good`]: the version of the
    /// app from before cannot run once this one does.
    ///
    /// ```
    /// use oleaph_procedure::Volume;
    ///
    /// // A count, of 4 bytes and since the change 2 of 8.
    /// let count = Volume::named("count").rewrite(2, |update, volume| {
    ///     let mut before = [0; 4];
    ///     volume.read(update, 0, &mut before)?;
    ///     volume.write(update, 0, &u64::from(u32::from_le_bytes(before)).to_le_bytes())
    /// });
    /// ```
    ///
    /// A larger one is for the app to change, some of it at a time: a few bytes
    /// at its start that say how far it is, and a [`Timer`](crate::Timer) that
    /// goes on.
    #[must_use]
    pub fn rewrite(mut self, number: u32, up: Up) -> Self {
        self.changes.push((Format::new(number), up));
        Self {
            formats: self.formats.change_for_good(number, |bytes| bytes),
            ..self
        }
    }

    /// The same volume, whose bytes are as the change `number` of the app made
    /// them, or as a later one here does: see [`Map::settled`].
    #[must_use]
    pub fn settled(self, number: u32) -> Self {
        Self {
            formats: self.formats.settled(number),
            ..self
        }
    }

    /// The volume for `key`, of as many as there are keys. See
    /// [`Scope::of`](crate::Scope::of).
    #[must_use]
    pub fn of<K: ScopeKey + ?Sized>(&self, key: &K) -> Self {
        self.over(self.path.of(key))
    }

    /// The volume in the plot `plot`. See
    /// [`Scope::in_plot`](crate::Scope::in_plot).
    #[must_use]
    pub fn in_plot<P: Key>(&self, plot: &P) -> Self {
        self.over(self.path.in_plot(plot))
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
    pub fn size(&self, _query: &Query<'_>) -> Result<u32, Error> {
        Ok(self.extent(Use::Read)?.end)
    }

    /// Adds `pages` pages of zeros at its end: how many it had.
    ///
    /// # Errors
    ///
    /// [`Error::OutOfBounds`] when it would have more than `u32` counts, and
    /// when the database refuses it.
    pub fn grow(&self, _update: &mut Update<'_>, pages: u32) -> Result<u32, Error> {
        let had = self.extent(Use::Write)?;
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
    pub fn read(&self, _query: &Query<'_>, offset: u64, into: &mut [u8]) -> Result<(), Error> {
        let mut rest = into;
        for (page, within) in parts(offset, rest.len(), &self.extent(Use::Read)?)? {
            let (part, after) = rest.split_at_mut_checked(within.len()).unwrap_or_default();
            rest = after;
            self.pages.read(Slot::Page(page), within.start, part)?;
        }
        Ok(())
    }

    /// Writes `bytes` from `offset` on.
    ///
    /// # Errors
    ///
    /// As [`Self::read`]: nothing of it is written when a part of it lies
    /// outside.
    pub fn write(&self, _update: &mut Update<'_>, offset: u64, bytes: &[u8]) -> Result<(), Error> {
        let (format, mut rest) = (self.formats.newest(), bytes);
        let mut written = Vec::new();
        for (page, within) in parts(offset, rest.len(), &self.extent(Use::Write)?)? {
            let (part, after) = rest.split_at_checked(within.len()).unwrap_or_default();
            rest = after;
            let slot = Slot::Page(page);
            if part.len() == Self::PAGE {
                written.push((slot, Held::new(format, part.to_vec())));
                continue;
            }
            let mut held = self.pages.get(slot)?.into_bytes();
            held.resize(held.len().max(within.end), 0);
            if let Some(there) = held.get_mut(within) {
                there.copy_from_slice(part);
            }
            written.push((slot, Held::new(format, held)));
        }
        self.pages.put(written, None)
    }

    /// Drops the pages before `page`, which takes their room: no other page
    /// moves, and no read or write reaches them any more.
    ///
    /// # Errors
    ///
    /// [`Error::OutOfBounds`] when `page` is past its end, and when the
    /// database refuses it.
    pub fn drop_before(&self, _update: &mut Update<'_>, page: u32) -> Result<(), Error> {
        let had = self.extent(Use::Write)?;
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

    /// Which pages it has, for `used`, once its bytes are as the app knows
    /// them.
    fn extent(&self, used: Use) -> Result<Extent, Error> {
        self.renew(used)?;
        self.pages()
    }

    /// Which pages it has, whatever its bytes are.
    fn pages(&self) -> Result<Extent, Error> {
        let [a, b, c, d, start @ ..] = self.pages.beside::<8>()?;
        Ok(u32::from_le_bytes(start)..u32::from_le_bytes([a, b, c, d]))
    }

    /// Has it have the pages `extent`.
    fn extend(&self, extent: Extent) -> Result<(), Error> {
        let held = [extent.end.to_le_bytes(), extent.start.to_le_bytes()].concat();
        self.pages.put_beside(self.formats.newest(), &held)
    }

    /// Has its bytes be as the newest change makes them: in the database, once
    /// they are to be written.
    fn renew(&self, used: Use) -> Result<(), Error> {
        self.formats.said()?;
        let newest = self.formats.newest();
        match (self.pages.copied(), used) {
            // The change itself asks, or a call that only reads knows them.
            (Some(Stage::Changing), _) | (Some(Stage::Changed), Use::Read) => return Ok(()),
            (Some(Stage::Changed), Use::Write) => return self.pages.write_copy(newest),
            (None, _) => {}
        }
        let held = self.pages.get(Slot::Extent)?;
        if held.is_empty() || held.format() == newest {
            return Ok(());
        }
        // It may be in a format that no change here begins with.
        let _known = self.formats.read(&marked(held.format(), Vec::new()))?;
        if self.pages()?.end > TOGETHER {
            return Err(Error::VolumeTooLarge);
        }
        self.pages.copy()?;
        let due = self.changes.iter();
        let mut due = due.filter(|(format, _)| *format > held.format());
        self.pages
            .end_copy(due.try_for_each(|(_, up)| up(&mut handling(), self)))?;
        match used {
            Use::Read => Ok(()),
            Use::Write => self.pages.write_copy(newest),
        }
    }

    /// Which formats its bytes were in, as if they were a map's.
    pub(crate) const fn formats(&self) -> &Map<u32, Vec<u8>> {
        &self.formats
    }

    /// Has what `slot` of the volume holds whose keys begin with `prefix` be as
    /// the newest change makes it.
    pub(crate) fn rewrite_slot(&self, prefix: &[u8], slot: Slot) -> Result<(), Error> {
        let path = Path::to(prefix).ok_or(Malformed::Outside)?;
        let volume = self.over(path);
        volume.renew(Use::Write)?;
        // One that the volume does not have any more is left alone by that.
        let held = volume.pages.get(slot)?;
        let newest = self.formats.newest();
        if held.format() == newest {
            return Ok(());
        }
        let held = Held::new(newest, held.into_bytes());
        volume.pages.put(vec![(slot, held)], None)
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
