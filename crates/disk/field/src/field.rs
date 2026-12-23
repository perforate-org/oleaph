//! The file.
//!
//! ```text
//! index len u64
//! index: "OLFD" framed: plots u32, then for each: first key bytes |
//!        last key bytes | hash [32] | leaves u32 | page len u32 |
//!        len of the long contents u64
//! then:  each plot, its page and its long contents, in the same order
//! ```

use std::borrow::Cow;
use std::fmt;
use std::fs::File;
use std::io::{self, BufWriter, Write as _};
use std::os::unix::fs::FileExt as _;
use std::path::{Path, PathBuf};

use oleaph_codec::{DecodeError, Format, Reader, put_bytes};
use oleaph_crypto::merkle::{Digest, Plot, Stand};

use crate::FieldError;
use crate::page::{Held, Leaf, Page, encode, long, plots};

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
        u64::from(self.0) << u32::BITS | u64::from(plot)
    }
}

/// `f7`.
impl fmt::Display for FieldId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "f{}", self.0)
    }
}

/// A plot as the index has it.
struct Entry<'l> {
    stand: Stand<'l>,
    /// How many bytes its page takes, and its long contents after that.
    page: u32,
    long: u64,
}

impl<'l> Entry<'l> {
    fn write(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_bytes(out, self.stand.first())?;
        put_bytes(out, self.stand.last())?;
        out.extend_from_slice(self.stand.hash().as_bytes());
        let leaves = u32::try_from(self.stand.leaves()).map_err(io::Error::other)?;
        out.extend_from_slice(&leaves.to_le_bytes());
        out.extend_from_slice(&self.page.to_le_bytes());
        out.extend_from_slice(&self.long.to_le_bytes());
        Ok(())
    }

    fn read(reader: &mut Reader<'l>) -> Result<Self, DecodeError> {
        let ends = (reader.bytes()?, reader.bytes()?);
        let hash = Digest::new(reader.read()?);
        let leaves = usize::try_from(reader.read::<u32>()?).map_err(|_| DecodeError::Invalid)?;
        Ok(Self {
            stand: Stand::known(ends, leaves, hash),
            page: reader.read()?,
            long: reader.read()?,
        })
    }
}

/// Where a page is in the file.
#[derive(Debug, Clone, Copy)]
struct Spot {
    at: u64,
    len: u32,
}

/// A file of the plots of a range of keys, written once.
#[derive(Debug)]
pub struct Field {
    file: File,
    path: PathBuf,
    id: FieldId,
    spots: Box<[Spot]>,
}

impl Field {
    /// Writes `leaves`, each a key with what it holds, in the order of
    /// their keys, to a new file at `path` as field `id`, and gives it with
    /// its plots, in the same order. The file is on the disk by then; the
    /// name of it in its directory is for the caller to sync.
    ///
    /// # Errors
    ///
    /// [`FieldError::Order`] when the leaves are out of order, and when the
    /// file is there already or cannot be written.
    pub fn write<K: AsRef<[u8]>, C: AsRef<[u8]>>(
        path: &Path,
        id: FieldId,
        leaves: &[(K, C)],
    ) -> Result<(Self, Vec<Plot>), FieldError> {
        let leaves: Vec<Leaf<'_>> = leaves
            .iter()
            .map(|(key, content)| (key.as_ref(), content.as_ref()))
            .collect();
        if !leaves.is_sorted_by(|(before, _), (after, _)| before < after) {
            return Err(FieldError::Order);
        }
        let plots = plots(&leaves);
        let mut pages = Vec::with_capacity(plots.len());
        let mut index = Vec::new();
        for plot in &plots {
            let (page, stand) = encode(plot)?;
            let entry = Entry {
                stand,
                page: u32::try_from(page.len()).map_err(io::Error::other)?,
                long: long(plot).map(|content| size(content.len())).sum(),
            };
            entry.write(&mut index)?;
            pages.push(page);
        }
        let count = u32::try_from(plots.len()).map_err(io::Error::other)?;
        let index = FIELD.write(Vec::new(), |out| {
            out.write_all(&count.to_le_bytes())?;
            out.write_all(&index)
        })?;
        let file = File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(path)?;
        let mut out = BufWriter::new(&file);
        out.write_all(&size(index.len()).to_le_bytes())?;
        out.write_all(&index)?;
        for (plot, page) in plots.iter().zip(&pages) {
            out.write_all(page)?;
            long(plot).try_for_each(|content| out.write_all(content))?;
        }
        out.flush()?;
        drop(out);
        file.sync_all()?;
        Self::index(file, path, id, &index)
    }

    /// Opens the file at `path`, field `id`, and gives it with its plots,
    /// in the order of their keys.
    ///
    /// # Errors
    ///
    /// When the file cannot be read or is not a field.
    pub fn open(path: &Path, id: FieldId) -> Result<(Self, Vec<Plot>), FieldError> {
        let file = File::open(path)?;
        let mut lead = [0; 8];
        file.read_exact_at(&mut lead, 0)?;
        let len = u64::from_le_bytes(lead);
        if len > file.metadata()?.len() {
            return Err(FieldError::Damaged {
                path: path.to_path_buf(),
                error: DecodeError::Truncated,
            });
        }
        let mut index = vec![0; usize::try_from(len).map_err(io::Error::other)?];
        file.read_exact_at(&mut index, LEAD)?;
        Self::index(file, path, id, &index)
    }

    /// The field in `file`, whose index is `index`.
    fn index(
        file: File,
        path: &Path,
        id: FieldId,
        index: &[u8],
    ) -> Result<(Self, Vec<Plot>), FieldError> {
        let start = LEAD.saturating_add(size(index.len()));
        let (spots, plots) = Self::entries(index, id, start).map_err(|error| {
            let path = path.to_path_buf();
            FieldError::Damaged { path, error }
        })?;
        let path = path.to_path_buf();
        let spots = spots.into_boxed_slice();
        let field = Self {
            file,
            path,
            id,
            spots,
        };
        Ok((field, plots))
    }

    /// The plots `index` has, the first of which is at `start`.
    fn entries(
        index: &[u8],
        id: FieldId,
        start: u64,
    ) -> Result<(Vec<Spot>, Vec<Plot>), DecodeError> {
        let mut reader = FIELD.read(index)?;
        let (mut spots, mut plots) = (Vec::new(), Vec::new());
        let mut at = start;
        for plot in 0..reader.read::<u32>()? {
            let entry = Entry::read(&mut reader)?;
            plots.push(Plot::new(&entry.stand, id.place(plot)));
            spots.push(Spot {
                at,
                len: entry.page,
            });
            let end = at.checked_add(u64::from(entry.page));
            at = end
                .and_then(|end| end.checked_add(entry.long))
                .ok_or(DecodeError::Invalid)?;
        }
        reader.finish()?;
        Ok((spots, plots))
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
        let missing = || FieldError::Missing {
            path: self.path.clone(),
            place,
        };
        if FieldId::holding(place) != self.id {
            return Err(missing());
        }
        let plot = usize::try_from(place & u64::from(u32::MAX)).map_err(io::Error::other)?;
        let spot = self.spots.get(plot).ok_or_else(missing)?;
        let mut page = vec![0; usize::try_from(spot.len).map_err(io::Error::other)?];
        self.file.read_exact_at(&mut page, spot.at)?;
        let after = spot.at.saturating_add(u64::from(spot.len));
        Page::decode(page, after).map_err(|error| FieldError::Damaged {
            path: self.path.clone(),
            error,
        })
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
        let mut content = vec![0; long.size()];
        self.file.read_exact_at(&mut content, long.at())?;
        if Digest::of(&content) != held.digest() {
            return Err(FieldError::Damaged {
                path: self.path.clone(),
                error: DecodeError::Checksum,
            });
        }
        Ok(Cow::Owned(content))
    }
}

/// `len` as a file has it.
fn size(len: usize) -> u64 {
    u64::try_from(len).unwrap_or(u64::MAX)
}
