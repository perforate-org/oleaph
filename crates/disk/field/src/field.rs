//! The file.
//!
//! ```text
//! index len u64
//! index: "OLFD" framed: start bytes | ended u8 | end bytes if it is 1 |
//!        sheaves u8 | the field that laid each u32 |
//!        plots u32, then for each: first key bytes |
//!        last key bytes | hash [32] | leaves u32 | page len u32 |
//!        len of the page and its long contents before they were packed u64
//! then:  the page of each plot, in the same order
//! last:  the dates of its leaves, as `dates` writes them
//! ```
//!
//! Its long contents are in [sheaves](sheaf), files of their own.

mod dates;
mod sheaf;

use std::borrow::Cow;
use std::fmt;
use std::fs::File;
use std::io::{self, BufWriter, Write as _};
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::slice;

use oleaph_codec::{DecodeError, Format, Reader, put_bytes};
use oleaph_crypto::merkle::{Digest, Plot, Stand};
use oleaph_wal::{Apart, At as _, disk, loss};

use crate::FieldError;
use crate::bounds::Bounds;
use crate::naming::Naming;
use crate::page::{Held, Long, PAGE, Page, encode, find, plots, seal, unseal};

pub use self::dates::Dated;
pub(crate) use self::sheaf::{Content, SUFFIX, Sheaf};
use self::sheaf::{Laying, Sheaves, carry};

const FIELD: Format = Format::new(*b"OLFD", 1);

/// How many bytes the length of the index takes.
const LEAD: u64 = 8;

/// The number of a field among those of a shard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FieldId(u32);

impl FieldId {
    /// Field `number`.
    #[must_use]
    pub const fn new(number: u32) -> Self {
        Self(number)
    }

    /// Its number.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    /// The field that keeps the leaves of a [`Plot`] at `place`.
    #[must_use]
    pub fn holding(place: u64) -> Self {
        Self(u32::try_from(place >> u32::BITS).unwrap_or(u32::MAX))
    }

    /// The place of plot `plot` of it.
    fn place(self, plot: u32) -> u64 {
        (u64::from(self.0) << u32::BITS).saturating_add(u64::from(plot))
    }
}

/// `f7`.
impl fmt::Display for FieldId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "f{}", self.0)
    }
}

/// A leaf: a key and what it holds.
pub type Leaf = (Vec<u8>, Vec<u8>);

/// A plot as the index has it.
struct Entry<'l> {
    stand: Stand<'l>,
    /// How many bytes its page takes in the file.
    page: u32,
    /// How many bytes that and its long contents took before they were packed.
    plain: u64,
}

impl<'l> Entry<'l> {
    fn write(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_bytes(out, self.stand.first())?;
        put_bytes(out, self.stand.last())?;
        out.extend_from_slice(self.stand.hash().as_bytes());
        let leaves = u32::try_from(self.stand.leaves()).map_err(io::Error::other)?;
        out.extend_from_slice(&leaves.to_le_bytes());
        out.extend_from_slice(&self.page.to_le_bytes());
        out.extend_from_slice(&self.plain.to_le_bytes());
        Ok(())
    }

    fn read(reader: &mut Reader<'l>) -> Result<Self, DecodeError> {
        let ends = (reader.bytes()?, reader.bytes()?);
        let hash = Digest::new(reader.read()?);
        let leaves = usize::try_from(reader.read::<u32>()?).map_err(|_| DecodeError::Invalid)?;
        Ok(Self {
            stand: Stand::known(ends, leaves, hash),
            page: reader.read()?,
            plain: reader.read()?,
        })
    }
}

/// Where a page is in the file.
#[derive(Debug, Clone, Copy)]
struct Spot {
    at: u64,
    len: u32,
    /// Where its first key ends among the first keys of all.
    first: u32,
    /// How many bytes all up to its plot's end took before they were packed.
    plain: u64,
}

/// What a field knows of its file.
#[derive(Debug)]
struct Index {
    /// The fields that laid the sheaves its long contents are in.
    sheaves: Vec<FieldId>,
    spots: Box<[Spot]>,
    /// The first key of each page, one after another.
    firsts: Box<[u8]>,
    /// Where the last plot ends, and the dates start.
    end: u64,
}

impl Index {
    /// The index that `framed` is, of the file of field `id`, with the
    /// bounds of the field and its plots.
    fn read(framed: &[u8], id: FieldId) -> Result<(Self, Bounds, Vec<Plot>), DecodeError> {
        let mut reader = FIELD.read(framed)?;
        let bounds = Bounds::read(&mut reader)?;
        let sheaves = (0..reader.read::<u8>()?).map(|_| reader.read().map(FieldId::new));
        let sheaves = sheaves.collect::<Result<_, _>>()?;
        let (mut spots, mut firsts, mut plots) = (Vec::new(), Vec::new(), Vec::new());
        let mut at = LEAD.saturating_add(size(framed.len()));
        let mut plain = 0_u64;
        for plot in 0..reader.read::<u32>()? {
            let entry = Entry::read(&mut reader)?;
            plots.push(Plot::new(&entry.stand, id.place(plot)));
            firsts.extend_from_slice(entry.stand.first());
            plain = plain.checked_add(entry.plain).ok_or(DecodeError::Invalid)?;
            spots.push(Spot {
                at,
                len: entry.page,
                first: u32::try_from(firsts.len()).map_err(|_| DecodeError::Invalid)?,
                plain,
            });
            let end = at.checked_add(u64::from(entry.page));
            at = end.ok_or(DecodeError::Invalid)?;
        }
        reader.finish()?;
        let index = Self {
            sheaves,
            spots: spots.into_boxed_slice(),
            firsts: firsts.into_boxed_slice(),
            end: at,
        };
        Ok((index, bounds, plots))
    }

    /// How many plots there are.
    const fn count(&self) -> usize {
        self.spots.len()
    }

    /// Where the page of plot `plot` is, unless there are fewer.
    fn spot(&self, plot: usize) -> Option<Spot> {
        self.spots.get(plot).copied()
    }

    /// The last plot that does not start after `key`.
    fn plot(&self, key: &[u8]) -> Option<usize> {
        let mut among = 0..self.spots.len();
        while !among.is_empty() {
            let middle = among.start.midpoint(among.end);
            if self.first(middle)? <= key {
                among.start = middle.saturating_add(1);
            } else {
                among.end = middle;
            }
        }
        among.start.checked_sub(1)
    }

    /// The first key of plot `plot`.
    fn first(&self, plot: usize) -> Option<&[u8]> {
        let end = |at: usize| usize::try_from(self.spots.get(at)?.first).ok();
        let start = plot.checked_sub(1).map_or(Some(0), end)?;
        self.firsts.get(start..end(plot)?)
    }
}

/// A file of the plots of a range of keys, written once.
#[derive(Debug)]
pub struct Field {
    file: Apart,
    sheaves: Sheaves,
    path: PathBuf,
    id: FieldId,
    index: Index,
    naming: Naming,
}

impl Field {
    /// Writes `leaves`, all that a tree holds within `bounds`, each a key
    /// with what it holds, in the order of their keys, to a new file at
    /// `path` as field `id`, and gives it with its plots, in the same
    /// order. Every plot is a subtree of the tree, whatever that holds
    /// outside of the bounds. Long contents go into another file beside it. Both
    /// are on the disk by then; their
    /// names in the directory are for the caller to sync. The tree has
    /// for each content the digest `naming` gives it.
    ///
    /// # Errors
    ///
    /// [`FieldError::Order`] when the leaves are out of order or of the
    /// bounds, [`FieldError::Unnamed`] when `naming` has no digest for a
    /// content, and when the
    /// file is there already or cannot be written.
    pub fn write<K: AsRef<[u8]>, C: AsRef<[u8]>>(
        path: &Path,
        id: FieldId,
        bounds: &Bounds,
        leaves: &[(K, C)],
        naming: Naming,
    ) -> Result<(Self, Vec<Plot>), FieldError> {
        let each = leaves.iter();
        let each = each.map(|(key, content)| {
            let content = Content::Here(content.as_ref().into());
            (key.as_ref(), content)
        });
        let leaves: Vec<_> = each.collect();
        Self::lay((path, id), bounds, &leaves, naming)
    }

    /// Writes `leaves` as [`Field::write`] does, some of whose contents may lie
    /// in sheaves of the same directory: most of those stay where they are.
    pub(crate) fn lay<K: AsRef<[u8]>>(
        (path, id): (&Path, FieldId),
        bounds: &Bounds,
        leaves: &[(K, Content<'_>)],
        naming: Naming,
    ) -> Result<(Self, Vec<Plot>), FieldError> {
        let keys = || leaves.iter().map(|(key, _)| key.as_ref());
        // A key that is there twice makes no subtree.
        let is_in = |key: &[u8]| key >= bounds.start() && bounds.end().is_none_or(|end| key < end);
        if !keys().is_sorted()
            || !keys()
                .next()
                .into_iter()
                .chain(keys().next_back())
                .all(is_in)
        {
            return Err(FieldError::Order);
        }
        let mut laying = Laying::new(leaves.iter().map(|(_, content)| content), naming);
        let leaves = leaves
            .iter()
            .map(|(key, content)| Ok((key.as_ref(), laying.held(content)?)))
            .collect::<Result<Vec<_>, FieldError>>()?;
        let plots = plots(&leaves, bounds);
        let mut pages = Vec::with_capacity(plots.len());
        let mut entries = Vec::with_capacity(plots.len());
        for plot in &plots {
            let (page, stand) = encode(plot, naming)?;
            let aside = plot.iter().filter_map(|(_, held)| held.long());
            let aside: usize = aside.map(|long| long.len()).sum();
            let plain = size(page.len().saturating_add(aside));
            let page = seal(&page);
            entries.push(Entry {
                stand,
                page: u32::try_from(page.len()).map_err(io::Error::other)?,
                plain,
            });
            pages.push(page);
        }
        let dates = dates::encode(&leaves, naming)?;
        let dir = path.parent().unwrap_or(path);
        let sheaves = laying.write(dir, id)?;
        let mut index = Vec::new();
        bounds.write(&mut index)?;
        index.push(u8::try_from(sheaves.ids().count()).map_err(io::Error::other)?);
        index.extend(sheaves.ids().flat_map(|id| id.get().to_le_bytes()));
        let count = u32::try_from(plots.len()).map_err(io::Error::other)?;
        index.extend_from_slice(&count.to_le_bytes());
        entries
            .iter()
            .try_for_each(|entry| entry.write(&mut index))?;
        let index = FIELD.write(Vec::new(), |out| out.write_all(&index))?;
        let file = disk::create(path, |file| {
            let mut out = BufWriter::new(file);
            out.write_all(&size(index.len()).to_le_bytes())?;
            out.write_all(&index)?;
            pages.iter().try_for_each(|page| out.write_all(page))?;
            out.write_all(&dates)?;
            out.flush()
        })?;
        let (index, _, named) = read(&index, (path, id))?;
        let field = Self {
            file: Apart::new(file),
            sheaves,
            path: path.to_path_buf(),
            id,
            index,
            naming,
        };
        Ok((field, named))
    }

    /// Opens the file at `path`, field `id`, whose contents `naming` names as
    /// when it was written, and gives it with the bounds it was written for and
    /// its plots, in the order of their keys.
    ///
    /// # Errors
    ///
    /// When the file cannot be read or is not a field.
    pub fn open(
        path: &Path,
        id: FieldId,
        naming: Naming,
    ) -> Result<(Self, Bounds, Vec<Plot>), FieldError> {
        let file = Apart::open(path)?;
        let (index, bounds, plots) = read(&framed(file.get()?, path)?, (path, id))?;
        let sheaves = Sheaves::open(path.parent().unwrap_or(path), &index.sheaves)?;
        let field = Self {
            file,
            sheaves,
            path: path.to_path_buf(),
            id,
            index,
            naming,
        };
        Ok((field, bounds, plots))
    }

    /// The fields that laid the sheaves that field `id`, the file at `path`,
    /// has contents in.
    pub(crate) fn sheaves_of(path: &Path, id: FieldId) -> Result<Vec<FieldId>, FieldError> {
        let file = Apart::open(path)?;
        let (index, ..) = read(&framed(file.get()?, path)?, (path, id))?;
        Ok(index.sheaves)
    }

    /// The fields that laid the sheaves it has contents in.
    pub(crate) fn sheaves(&self) -> impl Iterator<Item = FieldId> {
        self.sheaves.ids()
    }

    /// Its plots, in the order of their keys: it reads them again.
    ///
    /// # Errors
    ///
    /// As [`Field::open`].
    pub fn plots(&self) -> Result<Vec<Plot>, FieldError> {
        let framed = framed(self.file.get()?, &self.path)?;
        let (_, _, plots) = read(&framed, (&self.path, self.id))?;
        Ok(plots)
    }

    /// The keys of its leaves that `naming` gave a date as it was written, in
    /// order, each with its date: it reads no page.
    ///
    /// # Errors
    ///
    /// When the file cannot be read or is damaged there.
    pub fn dated(&self) -> Result<Vec<Dated>, FieldError> {
        let len = self
            .file
            .get()?
            .metadata()?
            .len()
            .checked_sub(self.index.end);
        let len = len.ok_or_else(|| self.damaged(DecodeError::Truncated))?;
        let mut framed = vec![0; usize::try_from(len).map_err(io::Error::other)?];
        self.file
            .get()?
            .read_exact_at(&mut framed, self.index.end)?;
        dates::decode(&framed).map_err(|error| self.damaged(error))
    }

    /// Has the same file at `path`, under its number, and its sheaves beside it:
    /// linked from `from`, or copied if its name there is gone.
    pub(crate) fn link(&self, from: &Path, path: &Path) -> Result<Self, FieldError> {
        self.sheaves.link(path.parent().unwrap_or(path))?;
        carry(&self.file, from, path)?;
        Ok(Self::open(path, self.id, self.naming)?.0)
    }

    /// How many plots it has.
    pub(crate) const fn count(&self) -> usize {
        self.index.count()
    }

    /// The leaves of its plot `plot`, counted from 0, each a key with what
    /// it holds.
    pub(crate) fn leaves(&self, plot: usize) -> Result<Vec<Leaf>, FieldError> {
        let plot = u32::try_from(plot).map_err(io::Error::other)?;
        let page = self.read(self.id.place(plot))?;
        let aside: Vec<Long> = page.leaves().filter_map(|(_, held)| held.long()).collect();
        let mut aside = self.apart(&aside)?.into_iter();
        let leaves = page.leaves().map(|(key, held)| {
            let content = match held {
                Held::Short(content) => Some(content.to_vec()),
                Held::Long(_) => aside.next(),
            };
            Some((key.to_vec(), content?))
        });
        let leaves = leaves.collect::<Option<_>>();
        leaves.ok_or_else(|| self.damaged(DecodeError::Invalid))
    }

    /// The leaves of its plot `plot`, counted from 0, each a key with what it
    /// holds, for another field: it reads no long content.
    pub(crate) fn contents(
        &self,
        plot: usize,
    ) -> Result<Vec<(Vec<u8>, Content<'static>)>, FieldError> {
        let plot = u32::try_from(plot).map_err(io::Error::other)?;
        let page = self.read(self.id.place(plot))?;
        let leaves = page.leaves().map(|(key, held)| {
            let content = match held {
                Held::Short(content) => Content::Here(content.to_vec().into()),
                Held::Long(long) => Content::Laid(self.sheaves.laid(long)?),
            };
            Ok((key.to_vec(), content))
        });
        leaves.collect()
    }

    /// The contents `all` of its pages, in their order.
    fn apart(&self, all: &[Long]) -> Result<Vec<Vec<u8>>, FieldError> {
        let read = self.sheaves.read(all, self.naming);
        read.map_err(|error| self.told(error))
    }

    /// The leaves of its plot `plot`, counted from 0, each a key with the
    /// digest of what it holds.
    pub(crate) fn digests(&self, plot: usize) -> Result<Vec<(Vec<u8>, Digest)>, FieldError> {
        let plot = u32::try_from(plot).map_err(io::Error::other)?;
        let page = self.read(self.id.place(plot))?;
        let leaves = page.leaves();
        Ok(leaves
            .map(|(key, held)| (key.to_vec(), held.digest(self.naming)))
            .collect())
    }

    /// About how many bytes its plots `plots` took before they were packed,
    /// what long contents of the last took aside.
    pub(crate) fn extent(&self, plots: RangeInclusive<usize>) -> u64 {
        let upto = |plot| self.index.spot(plot).map_or(0, |spot| spot.plain);
        let before = |plot: &usize| plot.checked_sub(1).map_or(0, upto);
        let last = before(plots.end());
        let page = upto(*plots.end()).saturating_sub(last).min(size(PAGE));
        last.saturating_add(page)
            .saturating_sub(before(plots.start()))
    }

    /// How many bytes its pages take in the file: about what writing it anew
    /// takes, whatever changes.
    pub(crate) const fn size(&self) -> u64 {
        self.index.end
    }

    /// The first key of its plot `plot`, counted from 0.
    pub(crate) fn first(&self, plot: usize) -> Option<&[u8]> {
        self.index.first(plot)
    }

    /// Which plot holds `key`, if any does, counted from 0: the last that
    /// does not start after it.
    pub(crate) fn plot(&self, key: &[u8]) -> Option<usize> {
        self.index.plot(key)
    }

    /// What it holds under `key`.
    ///
    /// # Errors
    ///
    /// When the file cannot be read or is damaged there.
    pub fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>, FieldError> {
        self.plot(key)
            .map_or(Ok(None), |plot| self.within(plot, key))
    }

    /// What its plot `plot`, counted from 0, holds under `key`.
    pub(crate) fn within(&self, plot: usize, key: &[u8]) -> Result<Option<Vec<u8>>, FieldError> {
        let plot = u32::try_from(plot).map_err(io::Error::other)?;
        let page = self.page(self.id.place(plot))?;
        let held = find(&page, key).map_err(|error| self.damaged(error))?;
        held.map(|held| Ok(self.content(held)?.into_owned()))
            .transpose()
    }

    /// Its number.
    #[must_use]
    pub const fn id(&self) -> FieldId {
        self.id
    }

    /// Reads the page of the plot at `place`, which a [`Plot`] of this
    /// field says.
    ///
    /// # Errors
    ///
    /// When the file cannot be read, is damaged there, or has no such plot.
    pub fn read(&self, place: u64) -> Result<Page, FieldError> {
        let page = self.page(place)?;
        Page::decode(page, self.naming).map_err(|error| self.damaged(error))
    }

    /// What there is to say of `error` in the file.
    fn damaged(&self, error: DecodeError) -> FieldError {
        self.told(FieldError::Damaged {
            path: self.path.clone(),
            error,
        })
    }

    /// What there is to say of `error`, with which a read of the file failed.
    fn unread(&self, error: io::Error) -> FieldError {
        self.told(error.into())
    }

    /// `error`, which whoever opens the file next is to know of if the disk
    /// lost a part of it.
    fn told(&self, error: FieldError) -> FieldError {
        if error.is_loss() {
            loss::spoil(&self.path);
        }
        error
    }

    /// The page of the plot at `place`.
    fn page(&self, place: u64) -> Result<Vec<u8>, FieldError> {
        let missing = || FieldError::Missing {
            path: self.path.clone(),
            place,
        };
        if FieldId::holding(place) != self.id {
            return Err(missing());
        }
        let plot = usize::try_from(place & u64::from(u32::MAX)).map_err(io::Error::other)?;
        let spot = self.index.spot(plot).ok_or_else(missing)?;
        let mut page = vec![0; usize::try_from(spot.len).map_err(io::Error::other)?];
        let read = self.file.get()?.read_exact_at(&mut page, spot.at);
        read.map_err(|error| self.unread(error))?;
        unseal(&page).map_err(|error| self.damaged(error))
    }

    /// The content that `held`, of a page of this field, names.
    ///
    /// # Errors
    ///
    /// When the file cannot be read or is damaged there.
    pub fn content<'p>(&self, held: Held<'p>) -> Result<Cow<'p, [u8]>, FieldError> {
        let long = match held {
            Held::Short(content) => return Ok(Cow::Borrowed(content)),
            Held::Long(long) => long,
        };
        let mut read = self.apart(slice::from_ref(&long))?.into_iter();
        let content = read.next();
        let content = content.ok_or_else(|| self.damaged(DecodeError::Invalid))?;
        Ok(Cow::Owned(content))
    }
}

/// What `framed`, the index of field `id`, the file at `path`, says.
fn read(
    framed: &[u8],
    (path, id): (&Path, FieldId),
) -> Result<(Index, Bounds, Vec<Plot>), FieldError> {
    Index::read(framed, id).map_err(|error| FieldError::Damaged {
        path: path.to_path_buf(),
        error,
    })
}

/// The index of the field in `file`, at `path`, framed.
fn framed(file: &File, path: &Path) -> Result<Vec<u8>, FieldError> {
    let mut lead = [0; 8];
    file.read_exact_at(&mut lead, 0)?;
    let len = u64::from_le_bytes(lead);
    if file.metadata()?.len().checked_sub(len).is_none() {
        return Err(FieldError::Damaged {
            path: path.to_path_buf(),
            error: DecodeError::Truncated,
        });
    }
    let mut index = vec![0; usize::try_from(len).map_err(io::Error::other)?];
    file.read_exact_at(&mut index, LEAD)?;
    Ok(index)
}

/// `len` as a file has it.
fn size(len: usize) -> u64 {
    u64::try_from(len).unwrap_or(u64::MAX)
}
