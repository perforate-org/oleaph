//! A place that buckets are copied to, and the files of a copy there.

use std::collections::BTreeSet;
use std::io;
use std::str::FromStr;
use std::sync::Arc;

use oleaph_objects::PlaceName;
use oleaph_seal::Keyring;
use oleaph_vault::{Ranged, Vault};

use crate::name::{FileName, PageName};
use crate::page::Page;
use crate::sealed::{Reading, damaged};

/// How many bytes are read back at once of a file that was put.
const CHECKED: u64 = 1 << 20;

/// What a file of a copy is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// Chunks.
    Bundle,
    /// What the bucket held, and where its chunks lie.
    Page,
    /// Someone is about to remove files.
    Mark,
}

impl Kind {
    /// The folder of such files of the copy in `folder`.
    pub(crate) fn within(self, folder: &str) -> String {
        let kind = match self {
            Self::Bundle => "bundle",
            Self::Page => "page",
            Self::Mark => "mark",
        };
        format!("{folder}/{kind}")
    }
}

/// A place that buckets are copied to, and the keys that seal what is put
/// there.
#[derive(Debug, Clone)]
pub struct Place {
    name: PlaceName,
    vault: Arc<dyn Ranged>,
    ring: Arc<Keyring>,
}

impl Place {
    /// The place called `name`, whose files `vault` holds, sealed with
    /// `ring`.
    #[must_use]
    pub fn new(name: PlaceName, vault: Arc<dyn Ranged>, ring: Arc<Keyring>) -> Self {
        Self { name, vault, ring }
    }

    /// Its name.
    #[must_use]
    pub const fn name(&self) -> &PlaceName {
        &self.name
    }

    /// Where its files are.
    pub(crate) fn vault(&self) -> &dyn Vault {
        self.vault.as_ref()
    }

    /// The keys that seal its files.
    pub(crate) const fn ring(&self) -> &Arc<Keyring> {
        &self.ring
    }

    /// Puts `bytes` as `name` in `folder`, and reads some of it back: all of
    /// a short file, the end and a part anywhere of a long one.
    pub(crate) fn put(&self, folder: &str, name: &str, bytes: &[u8]) -> io::Result<()> {
        self.vault.put(folder, name, bytes)?;
        let whole = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        let end = whole.saturating_sub(CHECKED);
        let mut anywhere = [0; 8];
        getrandom::fill(&mut anywhere).map_err(io::Error::other)?;
        let anywhere = u64::from_le_bytes(anywhere).checked_rem(end).unwrap_or(0);
        for start in BTreeSet::from([anywhere, end]) {
            let there = self.vault.part(folder, name, (start, CHECKED))?;
            let put = usize::try_from(start).ok().and_then(|start| {
                let rest = bytes.get(start..)?;
                let len = usize::try_from(CHECKED).ok()?;
                Some(rest.get(..len).unwrap_or(rest))
            });
            if there.as_deref() != put {
                let place = self.vault.place(folder, name);
                return Err(damaged(format!("{place} is not as it was put")));
            }
        }
        Ok(())
    }
}

/// The files of one bucket's copy at a place.
#[derive(Debug, Clone)]
pub(crate) struct Shelf {
    pub place: Place,
    pub folder: String,
    pub bundles: BTreeSet<FileName>,
    pub pages: BTreeSet<PageName>,
}

impl Shelf {
    /// The files in `folder` of `place` as they are now.
    pub(crate) fn list(place: Place, folder: String) -> io::Result<Self> {
        let pages = names(&place, &Kind::Page.within(&folder))?;
        let bundles = names(&place, &Kind::Bundle.within(&folder))?;
        Ok(Self {
            place,
            folder,
            bundles,
            pages,
        })
    }

    /// What the page `name` says, if it is there.
    pub(crate) fn page(&self, name: &PageName) -> io::Result<Option<Page>> {
        let folder = Kind::Page.within(&self.folder);
        let text = name.to_string();
        let Some(bytes) = self.place.vault.get(&folder, &text)? else {
            return Ok(None);
        };
        let part = |start: u64, len: u64| {
            let end = start.saturating_add(len);
            let range = usize::try_from(start).ok().zip(usize::try_from(end).ok());
            Ok(range.and_then(|(from, to)| Some(bytes.get(from..to)?.to_vec())))
        };
        let at = (folder.as_str(), &name.file());
        let reading = Reading::open(&self.place.ring, at, &part)?
            .ok_or_else(|| damaged("the page is cut short"))?;
        let page = Page::decode(&reading.read(0..reading.len())?).map_err(damaged)?;
        let is_its = page.through == name.through()
            && page.of.folder()? == self.folder
            && page
                .parent
                .is_none_or(|parent| parent.through() < page.through);
        if is_its {
            Ok(Some(page))
        } else {
            Err(damaged("the page says another moment or bucket"))
        }
    }

    /// Reads the bundle `name` with `with`, if it is there.
    pub(crate) fn bundle<T>(
        &self,
        name: &FileName,
        with: impl FnOnce(&Reading<'_>) -> io::Result<T>,
    ) -> io::Result<Option<T>> {
        let folder = Kind::Bundle.within(&self.folder);
        let text = name.to_string();
        let part = |start, len| self.place.vault.part(&folder, &text, (start, len));
        let reading = Reading::open(&self.place.ring, (&folder, name), &part)?;
        reading.map(|reading| with(&reading)).transpose()
    }

    /// The bundle `name` as it lies there, if it is there and whole.
    pub(crate) fn file(&self, name: &FileName) -> io::Result<Option<Vec<u8>>> {
        let folder = Kind::Bundle.within(&self.folder);
        let bytes = self.place.vault.get(&folder, &name.to_string())?;
        Ok(bytes.filter(|bytes| name.names(bytes)))
    }
}

/// The files in `folder` of `place` that are named as they should be: what
/// else lies there is no one's concern.
fn names<T: FromStr + Ord>(place: &Place, folder: &str) -> io::Result<BTreeSet<T>> {
    let names = place.vault.names(folder)?;
    Ok(names.iter().filter_map(|name| name.parse().ok()).collect())
}

/// Runs `work`, which waits for files, aside of the tasks that wait for
/// messages.
pub(crate) async fn aside<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> io::Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(io::Error::other)
}
