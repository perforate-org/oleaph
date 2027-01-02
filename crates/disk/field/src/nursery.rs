//! The directory of fields, and numbers for new ones.
//!
//! A sheaf stays in it for as long as a field does that has contents in it.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use oleaph_crypto::merkle::Plot;
use oleaph_wal::{disk, sync_dir};
use parking_lot::Mutex;

use crate::FieldError;
use crate::bounds::Bounds;
use crate::field::{Content, Field, FieldId, SUFFIX as SHEAF, Sheaf};
use crate::naming::Naming;
use crate::strip::{Strip, StripName};

/// What the name of a field's file ends with.
const SUFFIX: &str = ".field";

/// The fields whose files in `dir` have names that end with `suffix`.
fn listed(dir: &Path, suffix: &str) -> io::Result<Vec<FieldId>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir)? {
        let name = entry?.file_name();
        let number = name.to_str().and_then(|name| name.strip_suffix(suffix));
        found.extend(number.and_then(|number| u32::from_str_radix(number, 16).ok()));
    }
    Ok(found.into_iter().map(FieldId::new).collect())
}

/// Which fields of a directory have contents in which sheaves.
#[derive(Debug, Default)]
struct Uses {
    /// Those that were there when it was opened, of which it does not know yet.
    unknown: BTreeSet<FieldId>,
    /// The sheaves of each, by the fields that laid them.
    sheaves: BTreeMap<FieldId, Vec<FieldId>>,
    /// The fields that have contents in each sheaf.
    users: BTreeMap<FieldId, BTreeSet<FieldId>>,
}

impl Uses {
    /// Notes that `field` has contents in `sheaves`.
    fn add(&mut self, field: FieldId, sheaves: impl IntoIterator<Item = FieldId>) {
        let _was = self.unknown.remove(&field);
        let sheaves: Vec<FieldId> = sheaves.into_iter().collect();
        for sheaf in &sheaves {
            let _new = self.users.entry(*sheaf).or_default().insert(field);
        }
        let _same = self.sheaves.insert(field, sheaves);
    }

    /// Notes that `field` is gone.
    fn remove(&mut self, field: FieldId) {
        let _unknown = self.unknown.remove(&field);
        for sheaf in self.sheaves.remove(&field).unwrap_or_default() {
            if let Some(users) = self.users.get_mut(&sheaf) {
                let _was = users.remove(&field);
            }
        }
    }

    /// Those of `sheaves` that no field has contents in: none as long as there is
    /// one it does not know of.
    fn stray(&self, mut sheaves: Vec<FieldId>) -> Vec<FieldId> {
        let knows = self.unknown.is_empty();
        sheaves.retain(|id| knows && !self.users.contains_key(id));
        sheaves
    }

    /// Takes out the sheaves that no field has contents in any more, unless there
    /// is one it does not know of.
    fn free(&mut self) -> Vec<FieldId> {
        if !self.unknown.is_empty() {
            return Vec::new();
        }
        let unused = self.users.iter().filter(|(_, users)| users.is_empty());
        let free = unused.map(|(sheaf, _)| *sheaf).collect();
        self.users.retain(|_, users| !users.is_empty());
        free
    }
}

/// Where fields are written: a clone numbers those it writes apart from
/// those of the one it is of.
#[derive(Debug, Clone)]
pub(crate) struct Nursery {
    dir: Arc<Path>,
    /// The number of the next field written.
    next: Arc<AtomicU32>,
    uses: Arc<Mutex<Uses>>,
    naming: Naming,
}

impl Nursery {
    /// The one in `dir`, whose fields are numbered after all in it, and
    /// their contents named by `naming`.
    pub(crate) fn open(dir: &Path, naming: Naming) -> io::Result<Self> {
        let fields = listed(dir, SUFFIX)?;
        // One may have laid a sheaf and not have been written after.
        let all = listed(dir, SHEAF)?.into_iter().chain(fields.clone());
        let last = all.map(FieldId::get).max();
        let next = last.map_or(0, |last| last.saturating_add(1));
        Ok(Self {
            dir: dir.into(),
            next: Arc::new(AtomicU32::new(next)),
            uses: Arc::new(Mutex::new(Uses {
                unknown: fields.into_iter().collect(),
                ..Uses::default()
            })),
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
        leaves: &[(Vec<u8>, Content<'static>)],
    ) -> Result<(Strip, Vec<Plot>), FieldError> {
        let id = FieldId::new(self.next.fetch_add(1, Ordering::Relaxed));
        let (field, plots) = Field::lay((&self.path(id), id), bounds, leaves, self.naming)?;
        self.uses.lock().add(id, field.sheaves());
        Ok((Strip::new(field, bounds.clone()), plots))
    }

    /// Links the file of `strip`, of the directory `from`, here under its
    /// number.
    pub(crate) fn adopt(&self, from: &Self, strip: &Strip) -> Result<Strip, FieldError> {
        let id = strip.id();
        let linked = strip.link(&from.path(id), &self.path(id))?;
        let next = id.get().saturating_add(1);
        let _before = self.next.fetch_max(next, Ordering::Relaxed);
        self.uses.lock().add(id, linked.sheaves());
        Ok(linked)
    }

    /// The strip `name`, whose file is here.
    pub(crate) fn opened(&self, name: &StripName) -> Result<Strip, FieldError> {
        let id = name.field();
        let (field, whole, _) = Field::open(&self.path(id), id, self.naming)?;
        self.uses.lock().add(id, field.sheaves());
        let strip = Strip::new(field, whole).named(name);
        strip.ok_or(FieldError::Order)
    }

    /// Has the names of the files on the disk.
    pub(crate) fn sync(&self) -> io::Result<()> {
        sync_dir(&self.dir)
    }

    /// Takes the files out of the directory of every field but `kept`, and the
    /// sheaves that none of those has contents in.
    pub(crate) fn sweep(&self, kept: &[FieldId]) -> io::Result<()> {
        let listed_fields = listed(&self.dir, SUFFIX)?.into_iter();
        let gone: Vec<FieldId> = listed_fields.filter(|id| !kept.contains(id)).collect();
        self.remove(&gone)?;
        let stray = self.uses.lock().stray(listed(&self.dir, SHEAF)?);
        self.discard(stray)
    }

    /// Takes the files of the fields `gone` out of the directory, and the
    /// sheaves that no other has contents in.
    pub(crate) fn remove(&self, gone: &[FieldId]) -> io::Result<()> {
        gone.iter()
            .try_for_each(|&id| disk::remove_apart(&self.path(id)))?;
        let mut uses = self.uses.lock();
        for id in gone {
            uses.remove(*id);
        }
        for id in uses.unknown.clone() {
            // What one has that does not read nobody knows: no sheaf goes as
            // long as it is there.
            if let Ok(sheaves) = Field::sheaves_of(&self.path(id), id) {
                uses.add(id, sheaves);
            }
        }
        let free = uses.free();
        drop(uses);
        self.discard(free)
    }

    /// Takes the files of `sheaves` out of the directory.
    fn discard(&self, sheaves: Vec<FieldId>) -> io::Result<()> {
        sheaves
            .into_iter()
            .try_for_each(|id| disk::remove_apart(&Sheaf::path(&self.dir, id)))
    }
}
