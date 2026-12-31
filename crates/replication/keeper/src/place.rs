//! A place that buckets are copied to, and the files of a copy there.

use std::collections::BTreeSet;
use std::io;
use std::str::FromStr;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use oleaph_objects::{Moment, PlaceName};
use oleaph_seal::Keyring;
use oleaph_vault::Ranged;

use crate::name::{FileName, Kind, PageName, Sheet};
use crate::page::Page;
use crate::place::audit::Drawn;
use crate::sealed::{Reading, damaged, frame};

pub(crate) mod audit;
pub(crate) mod pruning;
pub(crate) mod tending;
pub(crate) mod visit;

/// How many bytes are read back at once of a file that was put.
const CHECKED: u64 = 1 << 20;

/// The files of a place, for whoever has no key that opens them.
#[derive(Debug, Clone)]
pub struct Files {
    name: PlaceName,
    vault: Arc<dyn Ranged>,
    /// See [`Self::period`].
    every: Duration,
}

impl Files {
    /// Those of the place called `name`, which `vault` holds.
    #[must_use]
    pub fn new(name: PlaceName, vault: Arc<dyn Ranged>) -> Self {
        Self {
            name,
            vault,
            every: Duration::ZERO,
        }
    }

    /// The same, but a bucket is copied there no more often than once in
    /// `period`: each copy may cost a fee.
    #[must_use]
    pub const fn every(mut self, period: Duration) -> Self {
        self.every = period;
        self
    }

    /// How long after a copy the next one is made there, at the least.
    #[must_use]
    pub const fn period(&self) -> Duration {
        self.every
    }

    /// Whether a bucket that was copied there as of `last` is to be again as
    /// of `now`.
    pub(crate) fn is_due(&self, last: Moment, now: Moment) -> bool {
        let since = now.millis().saturating_sub(last.millis());
        Duration::from_millis(since) >= self.every
    }

    /// The place's name.
    #[must_use]
    pub const fn name(&self) -> &PlaceName {
        &self.name
    }

    /// Where they are.
    pub(crate) fn vault(&self) -> &dyn Ranged {
        self.vault.as_ref()
    }

    /// Returns once everyone finds what was put there, and nothing of what was
    /// removed.
    pub(crate) fn settle(&self) -> io::Result<()> {
        self.vault.settle()
    }

    /// Until when what lies there is paid for, if that is known.
    ///
    /// # Errors
    ///
    /// When the place cannot be asked.
    pub async fn paid(&self) -> io::Result<Option<SystemTime>> {
        let vault = Arc::clone(&self.vault);
        aside(move || vault.paid()).await?
    }

    /// Puts `bytes` as `name` in `folder`, as they are, once everyone finds
    /// them there: a file that is of no copy.
    ///
    /// # Errors
    ///
    /// When the place does not take it, or it is not there as it was put.
    pub async fn leave(&self, folder: String, name: String, bytes: Vec<u8>) -> io::Result<()> {
        let files = self.clone();
        aside(move || {
            files.put(&folder, &name, &bytes)?;
            files.settle()
        })
        .await?
    }

    /// The file `sheet` in `folder`, that of a copy, as it lies there: `None`
    /// unless it is there and whole.
    pub(crate) fn whole(&self, folder: &str, sheet: &Sheet) -> io::Result<Option<Vec<u8>>> {
        let folder = sheet.kind().within(folder);
        let bytes = match self.vault.get(&folder, &sheet.to_string()) {
            Err(error) if error.kind() == io::ErrorKind::InvalidData => None,
            read => read?,
        };
        Ok(bytes.filter(|bytes| sheet.file().names(bytes)))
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

/// A place that buckets are copied to, and the keys that seal what is put
/// there.
#[derive(Debug, Clone)]
pub struct Place {
    files: Files,
    ring: Arc<Keyring>,
}

impl Place {
    /// The place that has `files`, sealed with `ring`.
    #[must_use]
    pub const fn new(files: Files, ring: Arc<Keyring>) -> Self {
        Self { files, ring }
    }

    /// Its name.
    #[must_use]
    pub const fn name(&self) -> &PlaceName {
        self.files.name()
    }

    /// Its files.
    #[must_use]
    pub const fn files(&self) -> &Files {
        &self.files
    }

    /// The keys that seal its files.
    pub(crate) const fn ring(&self) -> &Arc<Keyring> {
        &self.ring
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
        // A bundle is put before the pages that name it.
        let pages = names(&place.files, &Kind::Page.within(&folder))?;
        let bundles = names(&place.files, &Kind::Bundle.within(&folder))?;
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
        let Some(bytes) = self.place.files.vault.get(&folder, &text)? else {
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
        if page.through == name.through() && page.of.folder()? == self.folder {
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
        let part = |start, len| self.place.files.vault.part(&folder, &text, (start, len));
        let reading = Reading::open(&self.place.ring, (&folder, name), &part)?;
        reading.map(|reading| with(&reading)).transpose()
    }

    /// The bundle `name` as it lies there, if it is there and whole.
    pub(crate) fn file(&self, name: &FileName) -> io::Result<Option<Vec<u8>>> {
        self.place.files.whole(&self.folder, &Sheet::Bundle(*name))
    }

    /// The files that a reading back, `drawn` from them, finds other than
    /// they were put, or gone. They count as there no more.
    pub(crate) fn audit(&mut self, drawn: &Drawn) -> io::Result<Vec<Sheet>> {
        let mut bad = BTreeSet::new();
        for (sheet, number) in drawn.of(&self.sheets())? {
            if !bad.contains(&sheet) && !self.is_sound(&sheet, number)? {
                let _new = bad.insert(sheet);
            }
        }
        self.bundles
            .retain(|name| !bad.contains(&Sheet::Bundle(*name)));
        self.pages.retain(|name| !bad.contains(&Sheet::Page(*name)));
        Ok(bad.into_iter().collect())
    }

    /// Its bundles and pages.
    fn sheets(&self) -> impl Iterator<Item = Sheet> + Clone {
        let bundles = self.bundles.iter().copied().map(Sheet::Bundle);
        bundles.chain(self.pages.iter().copied().map(Sheet::Page))
    }

    /// Whether the frame `number` of `sheet` is there as it was put.
    fn is_sound(&self, sheet: &Sheet, number: u64) -> io::Result<bool> {
        let folder = sheet.kind().within(&self.folder);
        let text = sheet.to_string();
        let part = |start, len| self.place.files.vault.part(&folder, &text, (start, len));
        match frame(&self.place.ring, (&folder, &sheet.file()), &part, number) {
            Ok(found) => Ok(found.is_some()),
            Err(error) if error.kind() == io::ErrorKind::InvalidData => Ok(false),
            Err(error) => Err(error),
        }
    }
}

/// Those of `files` in `folder` that are named as they should be: what
/// else lies there is no one's concern.
pub(crate) fn names<T: FromStr + Ord>(files: &Files, folder: &str) -> io::Result<BTreeSet<T>> {
    let names = files.vault.names(folder)?;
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

#[cfg(test)]
mod tests {
    use std::io;
    use std::sync::Arc;
    use std::time::SystemTime;

    use oleaph_vault::{Directory, Ranged, Vault};

    use super::{CHECKED, Files, Place, Shelf};
    use crate::name::{FileName, Sheet};

    /// A place whose disk changes the byte at `.1` of every file, and that finds
    /// out by itself that what lies in `damaged` is, and does not give what
    /// lies in `refused`.
    #[derive(Debug)]
    struct Failing(Directory, usize);

    /// Whether a [`Failing`] gives what lies in `folder`.
    fn gives(folder: &str) -> io::Result<()> {
        match folder.split_once('/') {
            Some(("damaged", _)) => Err(io::ErrorKind::InvalidData.into()),
            Some(("refused", _)) => Err(io::ErrorKind::PermissionDenied.into()),
            _ => Ok(()),
        }
    }

    impl Vault for Failing {
        fn put(&self, folder: &str, name: &str, bytes: &[u8]) -> io::Result<()> {
            let mut there = bytes.to_vec();
            if let Some(byte) = there.get_mut(self.1) {
                *byte ^= 1;
            }
            self.0.put(folder, name, &there)
        }

        fn get(&self, folder: &str, name: &str) -> io::Result<Option<Vec<u8>>> {
            gives(folder)?;
            self.0.get(folder, name)
        }

        fn holds(&self, folder: &str, name: &str) -> io::Result<bool> {
            self.0.holds(folder, name)
        }

        fn names(&self, folder: &str) -> io::Result<Vec<String>> {
            self.0.names(folder)
        }

        fn dated(&self, folder: &str) -> io::Result<Vec<(String, SystemTime)>> {
            self.0.dated(folder)
        }

        fn remove(&self, folder: &str, name: &str) -> io::Result<()> {
            self.0.remove(folder, name)
        }

        fn place(&self, folder: &str, name: &str) -> String {
            self.0.place(folder, name)
        }
    }

    impl Ranged for Failing {
        fn part(&self, folder: &str, name: &str, range: (u64, u64)) -> io::Result<Option<Vec<u8>>> {
            gives(folder)?;
            self.0.part(folder, name, range)
        }

        fn settle(&self) -> io::Result<()> {
            self.0.settle()
        }
    }

    #[test]
    fn what_is_put_is_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let put = |at: usize, len: usize| {
            let vault = Failing(Directory::new(dir.path().to_owned()), at);
            let files = Files::new("here".parse().unwrap(), Arc::new(vault));
            files.put("bucket", "file", &vec![0; len])
        };
        let checked = usize::try_from(CHECKED).unwrap();
        for len in [0, 1, checked, checked + 1, 3 * checked] {
            put(len, len).unwrap();
        }
        for (at, len) in [(0, 1), (0, checked), (checked, checked + 1)] {
            let error = put(at, len).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{at} of {len}");
        }
        let error = put(2 * checked, 3 * checked).unwrap_err();
        assert!(error.to_string().contains("file"), "{error}");
    }

    #[test]
    fn only_a_file_that_was_read_is_damaged() {
        let dir = tempfile::tempdir().unwrap();
        let vault = Failing(Directory::new(dir.path().to_owned()), usize::MAX);
        let files = Files::new("here".parse().unwrap(), Arc::new(vault));
        let sheet = Sheet::Bundle(FileName::of([7; 16], b"whole"));
        let whole = |folder: &str| files.whole(folder, &sheet).map_err(|error| error.kind());
        assert_eq!(whole("copy"), Ok(None));
        for bytes in [b"whole", b"other"] {
            files.put("copy/bundle", &sheet.to_string(), bytes).unwrap();
            let kept = (bytes == b"whole").then(|| bytes.to_vec());
            assert_eq!(whole("copy"), Ok(kept));
        }
        assert_eq!(whole("damaged"), Ok(None));
        assert_eq!(whole("refused"), Err(io::ErrorKind::PermissionDenied));

        let ring = Arc::new("01".repeat(32).parse().unwrap());
        let sound = |folder: &str| {
            let place = Place::new(files.clone(), Arc::clone(&ring));
            let shelf = Shelf::list(place, folder.to_owned()).unwrap();
            shelf.is_sound(&sheet, 0).map_err(|error| error.kind())
        };
        assert_eq!(sound("copy"), Ok(false), "no key sealed it");
        assert_eq!(sound("damaged"), Ok(false));
        assert_eq!(sound("refused"), Err(io::ErrorKind::PermissionDenied));
    }
}
