//! Long contents, apart from the pages that say where they are.
//!
//! ```text
//! sheaf: each content, packed as `oleaph_packed` says, one after another
//! ```
//!
//! A field that is written lays the long contents that are new in a sheaf of
//! its own number, and goes on naming the others where they are: so what does
//! not change is not written again. Each page has the digests of its own, which
//! say whether a sheaf still holds what was laid in it.

use std::borrow::Cow;
use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::io::{self, BufWriter, Write as _};
use std::path::{Path, PathBuf};
use std::slice;
use std::sync::Arc;

use oleaph_codec::DecodeError;
use oleaph_wal::{Apart, At as _, disk};

use super::{FieldId, size};
use crate::FieldError;
use crate::naming::Naming;
use crate::page::{Held, Long, is_long};

/// What the name of a sheaf's file ends with.
pub(crate) const SUFFIX: &str = ".sheaf";

/// How many sheaves the contents of one field are in at most: reading it from
/// end to end goes back and forth between as many places.
const MOST: usize = 8;

/// A field lays the contents it has in a sheaf anew when they are less than
/// this part of that, in hundredths: the rest of it is held for nothing. Of a
/// field that became two, each has about half.
const WORN: u64 = 40;

/// Has the file at `from`, open as `file`, at `to` too: linked, or copied if
/// its name there is gone.
pub(super) fn carry(file: &Apart, from: &Path, to: &Path) -> io::Result<()> {
    match disk::link(from, to) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let len = usize::try_from(file.get()?.metadata()?.len());
            let mut whole = vec![0; len.map_err(io::Error::other)?];
            file.get()?.read_exact_at(&mut whole, 0)?;
            disk::create(to, |copy| copy.write_all(&whole)).map(drop)
        }
        linked => linked,
    }
}

/// A file of long contents, written once.
#[derive(Debug)]
pub(crate) struct Sheaf {
    file: Apart,
    path: PathBuf,
    id: FieldId,
    len: u64,
}

impl Sheaf {
    /// The file in `dir` of the sheaf that field `id` laid.
    pub(crate) fn path(dir: &Path, id: FieldId) -> PathBuf {
        dir.join(format!("{:08x}{SUFFIX}", id.get()))
    }

    /// The one that field `id` laid in `dir`.
    pub(super) fn open(dir: &Path, id: FieldId) -> io::Result<Self> {
        let path = Self::path(dir, id);
        let file = Apart::open(&path)?;
        let len = file.get()?.metadata()?.len();
        Ok(Self {
            file,
            path,
            id,
            len,
        })
    }

    /// Has it in the directory `dir` too, if it is not.
    pub(super) fn link(&self, dir: &Path) -> io::Result<()> {
        let path = Self::path(dir, self.id);
        if path.exists() {
            return Ok(());
        }
        carry(&self.file, &self.path, &path)
    }

    /// The contents `run`, each of which [starts](Long::meets) where the one
    /// before it ends, as `opened` takes each from what the file has: an error
    /// for one that is not what its page says.
    pub(super) fn read<T>(
        &self,
        run: &[Long],
        opened: impl Fn(&Long, &[u8]) -> Option<T>,
    ) -> Result<Vec<T>, FieldError> {
        let Some(first) = run.first() else {
            return Ok(Vec::new());
        };
        let mut bytes = vec![0; run.iter().map(Long::size).sum()];
        self.file.get()?.read_exact_at(&mut bytes, first.at())?;
        let mut rest = bytes.as_slice();
        let each = run.iter().map(|long| {
            let (packed, after) = rest.split_at_checked(long.size())?;
            rest = after;
            opened(long, packed)
        });
        let damaged = || FieldError::Damaged {
            path: self.path.clone(),
            error: DecodeError::Checksum,
        };
        each.collect::<Option<_>>().ok_or_else(damaged)
    }
}

/// A long content where it was laid before.
#[derive(Debug, Clone)]
pub(crate) struct Laid {
    sheaf: Arc<Sheaf>,
    long: Long,
}

/// What a leaf to write holds.
#[derive(Debug, Clone)]
pub(crate) enum Content<'c> {
    /// This.
    Here(Cow<'c, [u8]>),
    /// What lies there already.
    Laid(Laid),
}

impl Content<'_> {
    /// How many bytes it is.
    fn len(&self) -> usize {
        match self {
            Self::Here(content) => content.len(),
            Self::Laid(laid) => laid.long.len(),
        }
    }

    /// What it counts for when leaves are shared out among fields: one that
    /// lies apart from its page is not written again with that, but fills a
    /// sheaf.
    pub(crate) fn weight(&self) -> usize {
        /// How many bytes a page has of it, about.
        const NAMED: usize = 48;
        match self.len() {
            len if is_long(len) => NAMED.saturating_add(len >> 2),
            len => len,
        }
    }

    /// Where it lies, if it lies anywhere.
    const fn laid(&self) -> Option<&Laid> {
        match self {
            Self::Here(_) => None,
            Self::Laid(laid) => Some(laid),
        }
    }
}

/// The sheaves that the long contents of a field are in, as its pages count
/// them.
#[derive(Debug, Clone, Default)]
pub(crate) struct Sheaves(Vec<Arc<Sheaf>>);

impl Sheaves {
    /// Those that the fields `ids` laid in `dir`.
    pub(super) fn open(dir: &Path, ids: &[FieldId]) -> io::Result<Self> {
        let each = ids.iter().map(|id| Sheaf::open(dir, *id).map(Arc::new));
        each.collect::<io::Result<_>>().map(Self)
    }

    /// The fields that laid them.
    pub(super) fn ids(&self) -> impl Iterator<Item = FieldId> {
        self.0.iter().map(|sheaf| sheaf.id)
    }

    /// Has them in the directory `dir` too.
    pub(super) fn link(&self, dir: &Path) -> io::Result<()> {
        self.0.iter().try_for_each(|sheaf| sheaf.link(dir))
    }

    /// The one that `long` is in.
    fn of(&self, long: &Long) -> io::Result<&Arc<Sheaf>> {
        let sheaf = self.0.get(usize::from(long.sheaf()));
        sheaf.ok_or_else(|| io::Error::other("a page names a sheaf that its field has not"))
    }

    /// The contents `all`, in their order.
    pub(super) fn read(&self, all: &[Long], naming: Naming) -> Result<Vec<Vec<u8>>, FieldError> {
        let mut read = Vec::with_capacity(all.len());
        for run in all.chunk_by(Long::meets) {
            let Some(first) = run.first() else {
                continue;
            };
            let sheaf = self.of(first)?;
            read.extend(sheaf.read(run, |long, packed| long.open(packed, naming))?);
        }
        Ok(read)
    }

    /// `long`, for another field to go on naming.
    pub(super) fn laid(&self, long: Long) -> io::Result<Laid> {
        let sheaf = Arc::clone(self.of(&long)?);
        Ok(Laid { sheaf, long })
    }
}

/// The long contents of a field that is written, as they are laid.
#[derive(Debug)]
pub(super) struct Laying {
    naming: Naming,
    /// The sheaves that what lies in them stays in.
    stay: Vec<Arc<Sheaf>>,
    /// What goes into a new one, packed, and how many bytes that is.
    new: Vec<Vec<u8>>,
    end: u64,
}

impl Laying {
    /// That of a field of `contents`, which `naming` names.
    pub(super) fn new<'a>(
        contents: impl Iterator<Item = &'a Content<'a>> + Clone,
        naming: Naming,
    ) -> Self {
        let mut held: BTreeMap<FieldId, (&Arc<Sheaf>, u64)> = BTreeMap::new();
        for Laid { sheaf, long } in contents.clone().filter_map(Content::laid) {
            let (_, bytes) = held.entry(sheaf.id).or_insert((sheaf, 0));
            *bytes = bytes.saturating_add(size(long.size()));
        }
        let some = held.len();
        let is_worth = |(sheaf, bytes): &(&Arc<Sheaf>, u64)| {
            bytes.saturating_mul(100) >= sheaf.len.saturating_mul(WORN)
        };
        let mut stay: Vec<_> = held.into_values().filter(is_worth).collect();
        stay.sort_by_key(|(_, bytes)| Reverse(*bytes));
        let mut here = contents.filter(|content| content.laid().is_none());
        let is_one_new = stay.len() < some || here.any(|content| is_long(content.len()));
        if stay.len().saturating_add(usize::from(is_one_new)) > MOST {
            // The smallest become one, so that large ones are seldom laid anew.
            stay.truncate(MOST >> 1);
        }
        Self {
            naming,
            stay: stay
                .into_iter()
                .map(|(sheaf, _)| Arc::clone(sheaf))
                .collect(),
            new: Vec::new(),
            end: 0,
        }
    }

    /// `content`, as a page of the field holds it.
    pub(super) fn held<'c>(&mut self, content: &'c Content<'_>) -> Result<Held<'c>, FieldError> {
        let long = match content {
            Content::Here(content) if is_long(content.len()) => {
                let digest = self.naming.digest(content).ok_or(FieldError::Unnamed)?;
                let named = Long::new(content.len(), digest, self.naming.date(content));
                self.add(named, oleaph_packed::pack_close(content))?
            }
            Content::Here(content) => return Ok(Held::Short(content)),
            Content::Laid(laid) => self.again(laid)?,
        };
        Ok(Held::Long(long))
    }

    /// What `laid` is for this field: it goes into the new sheaf unless its own
    /// stays.
    fn again(&mut self, laid: &Laid) -> Result<Long, FieldError> {
        let Laid { sheaf, long } = laid;
        if let Some(at) = self.stay.iter().position(|stays| stays.id == sheaf.id) {
            return Ok(long.within(number(at)?));
        }
        let same = |named: &Long, packed: &[u8]| {
            let opened = named.open(packed, self.naming);
            opened.map(|_| packed.to_vec())
        };
        let packed = sheaf.read(slice::from_ref(long), same)?;
        Ok(self.add(*long, packed.concat())?)
    }

    /// Has `packed` go into the new sheaf, and says where it is there.
    fn add(&mut self, long: Long, packed: Vec<u8>) -> io::Result<Long> {
        let (at, len) = (self.end, packed.len());
        self.end = at.saturating_add(size(len));
        self.new.push(packed);
        Ok(long.within(number(self.stay.len())?).placed(at, len))
    }

    /// Writes the new sheaf, if there is one, as the one that field `id` laid
    /// in `dir`, and gives all that the field has. It is on the disk by then,
    /// but for its name.
    pub(super) fn write(self, dir: &Path, id: FieldId) -> io::Result<Sheaves> {
        let mut sheaves = self.stay;
        if !self.new.is_empty() {
            let path = Sheaf::path(dir, id);
            let file = disk::create(&path, |file| {
                let mut out = BufWriter::new(file);
                self.new
                    .iter()
                    .try_for_each(|packed| out.write_all(packed))?;
                out.flush()
            })?;
            sheaves.push(Arc::new(Sheaf {
                file: Apart::new(file),
                path,
                id,
                len: self.end,
            }));
        }
        Ok(Sheaves(sheaves))
    }
}

/// `at` as a page counts the sheaves of its field.
fn number(at: usize) -> io::Result<u8> {
    u8::try_from(at).map_err(io::Error::other)
}

#[cfg(test)]
mod tests;
