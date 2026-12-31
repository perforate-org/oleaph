//! The directory of fields, and numbers for new ones.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use oleaph_crypto::merkle::Plot;
use oleaph_wal::{disk, sync_dir};

use crate::FieldError;
use crate::bounds::Bounds;
use crate::field::{Field, FieldId, Leaf};
use crate::naming::Naming;
use crate::strip::{Strip, StripName};

/// What the name of a field's file ends with.
const SUFFIX: &str = ".field";

/// The fields whose files are in `dir`.
fn listed(dir: &Path) -> io::Result<Vec<FieldId>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir)? {
        let name = entry?.file_name();
        let number = name.to_str().and_then(|name| name.strip_suffix(SUFFIX));
        found.extend(number.and_then(|number| u32::from_str_radix(number, 16).ok()));
    }
    Ok(found.into_iter().map(FieldId::new).collect())
}

/// Where fields are written: a clone numbers those it writes apart from
/// those of the one it is of.
#[derive(Debug, Clone)]
pub(crate) struct Nursery {
    dir: Arc<Path>,
    /// The number of the next field written.
    next: Arc<AtomicU32>,
    naming: Naming,
}

impl Nursery {
    /// The one in `dir`, whose fields are numbered after all in it, and
    /// their contents named by `naming`.
    pub(crate) fn open(dir: &Path, naming: Naming) -> io::Result<Self> {
        let last = listed(dir)?.into_iter().map(FieldId::get).max();
        let next = last.map_or(0, |last| last.saturating_add(1));
        Ok(Self {
            dir: dir.into(),
            next: Arc::new(AtomicU32::new(next)),
            naming,
        })
    }

    /// The same directory and numbers, for contents that `naming` names.
    pub(crate) fn named(&self, naming: Naming) -> Self {
        Self {
            naming,
            ..self.clone()
        }
    }

    /// How contents are named.
    pub(crate) const fn naming(&self) -> Naming {
        self.naming
    }

    /// The file of field `id`.
    pub(crate) fn path(&self, id: FieldId) -> PathBuf {
        self.dir.join(format!("{:08x}{SUFFIX}", id.get()))
    }

    /// Writes `leaves`, all within `bounds`, as a new field.
    pub(crate) fn write(
        &self,
        bounds: &Bounds,
        leaves: &[Leaf],
    ) -> Result<(Strip, Vec<Plot>), FieldError> {
        let id = FieldId::new(self.next.fetch_add(1, Ordering::Relaxed));
        let (field, plots) = Field::write(&self.path(id), id, bounds, leaves, self.naming)?;
        Ok((Strip::new(field, bounds.clone()), plots))
    }

    /// Links the file of `strip`, of the directory `from`, here under its
    /// number.
    pub(crate) fn adopt(&self, from: &Self, strip: &Strip) -> Result<Strip, FieldError> {
        let id = strip.id();
        let linked = strip.link(&from.path(id), &self.path(id))?;
        let next = id.get().saturating_add(1);
        let _before = self.next.fetch_max(next, Ordering::Relaxed);
        Ok(linked)
    }

    /// The strip `name`, whose file is here.
    pub(crate) fn opened(&self, name: &StripName) -> Result<Strip, FieldError> {
        let id = name.field();
        let (field, whole, _) = Field::open(&self.path(id), id, self.naming)?;
        let strip = Strip::new(field, whole).named(name);
        strip.ok_or(FieldError::Order)
    }

    /// Has the names of the files on the disk.
    pub(crate) fn sync(&self) -> io::Result<()> {
        sync_dir(&self.dir)
    }

    /// Takes the files out of the directory of every field but `kept`.
    pub(crate) fn sweep(&self, kept: &[FieldId]) -> io::Result<()> {
        let listed = listed(&self.dir)?.into_iter();
        let gone: Vec<FieldId> = listed.filter(|id| !kept.contains(id)).collect();
        self.remove(&gone)
    }

    /// Takes the files of the fields `gone` out of the directory.
    pub(crate) fn remove(&self, gone: &[FieldId]) -> io::Result<()> {
        gone.iter()
            .try_for_each(|&id| disk::remove_apart(&self.path(id)))
    }
}
