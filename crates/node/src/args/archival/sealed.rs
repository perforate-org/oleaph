//! An archive whose files are sealed on this side of where they are kept.

use std::fmt;
use std::io;
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};

use oleaph_raft::{Archive, Vault};
use oleaph_seal::{COPIES, Hidden, Keyring};

/// The files of `files`, each sealed with `ring` for its place there. The
/// hash that a name ends in, that of what it names, is sealed too.
#[derive(Debug)]
pub(super) struct Sealed {
    files: Archive,
    ring: Keyring,
    /// Set once the keys have their copies in [`COPIES`].
    copied: OnceLock<()>,
}

/// What became of the files of an archive that the first key was to seal.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Resealed {
    anew: u64,
    already: u64,
    fresh: u64,
}

/// What became of one of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fate {
    /// The first key seals it now, and did not before.
    Anew,
    /// The first key had sealed it.
    Already,
    /// It was put too lately to touch.
    Fresh,
}

/// How long nobody put a file for it to be sealed anew: a node may be about
/// to put another in its place, which must not be undone.
const SETTLED: Duration = Duration::from_secs(600);

impl Resealed {
    /// Counts one, unless it is gone.
    const fn count(&mut self, fate: Option<Fate>) {
        let count = match fate {
            Some(Fate::Anew) => &mut self.anew,
            Some(Fate::Already) => &mut self.already,
            Some(Fate::Fresh) => &mut self.fresh,
            None => return,
        };
        *count = count.saturating_add(1);
    }
}

impl fmt::Display for Resealed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            anew,
            already,
            fresh,
        } = self;
        writeln!(
            f,
            "the first key sealed {anew} files anew, and had sealed {already}"
        )?;
        if *fresh == 0 {
            f.write_str("it opens every file: the other keys can go")
        } else {
            write!(
                f,
                "another key sealed {fresh} files less than 10 minutes ago: run this again later"
            )
        }
    }
}

/// A name whose end is a hash: what is before it, and its digits.
///
/// Digits of a hidden one are those of a [`Hidden`], of 40 bytes.
fn ending<const N: usize>(name: &str) -> Option<(&str, [u8; N])> {
    let digits = N.checked_mul(2)?;
    let (before, digits) = name.split_at_checked(name.len().checked_sub(digits)?)?;
    let is_apart = before.is_empty() || before.ends_with('-');
    if !is_apart {
        return None;
    }
    let mut digits = digits.chars().map(|digit| {
        let is_lower = !digit.is_ascii_uppercase();
        digit.to_digit(16).filter(|_| is_lower)
    });
    let mut bytes = [0; N];
    for byte in &mut bytes {
        let (high, low) = (digits.next()??, digits.next()??);
        *byte = u8::try_from(high.checked_mul(16)?.checked_add(low)?).ok()?;
    }
    Some((before, bytes))
}

/// `before`, then the digits of `hidden`.
fn with(before: &str, hidden: &Hidden) -> String {
    hidden.iter().fold(before.to_owned(), |mut name, byte| {
        use fmt::Write as _;
        let _digits = write!(name, "{byte:02x}");
        name
    })
}

/// `name` in `folder`.
fn at(folder: &str, name: &str) -> String {
    if folder.is_empty() {
        name.to_owned()
    } else {
        format!("{folder}/{name}")
    }
}

impl Sealed {
    pub(super) const fn new(files: Archive, ring: Keyring) -> Self {
        Self {
            files,
            ring,
            copied: OnceLock::new(),
        }
    }

    /// Leaves a copy of each key for each recovery key, unless it is there.
    fn copy(&self) -> io::Result<()> {
        if self.copied.get().is_some() {
            return Ok(());
        }
        self.ring.leave_copies(self.files.vault())?;
        let _set = self.copied.set(());
        Ok(())
    }

    /// The name that a file called `name` is put under.
    fn hide(&self, folder: &str, name: &str) -> io::Result<String> {
        let Some((before, hash)) = ending(name) else {
            return Ok(name.to_owned());
        };
        let hidden = self.ring.hide(&at(folder, before), &hash);
        Ok(with(before, &hidden.map_err(io::Error::other)?))
    }

    /// The names that a file called `name` may be under, the one it is put
    /// under first.
    fn hides(&self, folder: &str, name: &str) -> io::Result<Vec<String>> {
        let mut names = vec![self.hide(folder, name)?];
        if let Some((before, hash)) = ending(name) {
            let older = self.ring.hidden_before(&at(folder, before), &hash);
            let older = older.map_err(io::Error::other)?;
            names.extend(older.iter().map(|hidden| with(before, hidden)));
        }
        Ok(names)
    }

    /// What the file under the name `hidden` is called.
    fn show(&self, folder: &str, hidden: String) -> io::Result<String> {
        let Some((before, hash)) = ending(&hidden) else {
            return Ok(hidden);
        };
        let hash = self.ring.find(&at(folder, before), &hash).ok_or_else(|| {
            let place = self.files.vault().place(folder, &hidden);
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("the name of {place} was sealed with another key"),
            )
        })?;
        Ok(format!("{before}{}", blake3::Hash::from_bytes(hash)))
    }

    /// Seals with the first key what another had sealed, as of `now`.
    ///
    /// # Errors
    ///
    /// When a file cannot be read or written, or no key opens it. When
    /// nothing is there: of an archive elsewhere, that says nothing about
    /// which keys can go.
    pub(super) fn reseal(&self, now: SystemTime) -> io::Result<Resealed> {
        if self.files.vault().names("")?.is_empty() {
            return Err(io::Error::new(io::ErrorKind::NotFound, "no archive there"));
        }
        self.copy()?;
        let mut resealed = Resealed::default();
        let mut folders = vec![String::new()];
        while let Some(folder) = folders.pop() {
            let files = self.files.vault().dated(&folder)?;
            let names = self.files.vault().names(&folder)?.into_iter();
            let inner = names.filter(|name| !files.iter().any(|(file, _)| file == name));
            let inner = inner.map(|name| at(&folder, &name));
            folders.extend(inner.filter(|name| name != COPIES));
            for file in &files {
                resealed.count(self.renew(&folder, file, now)?);
            }
        }
        Ok(resealed)
    }

    /// Seals the file under the name `hidden`, put at `put`, with the first
    /// key, unless that did or it is not settled `now`: `None` when it is
    /// gone.
    fn renew(
        &self,
        folder: &str,
        (hidden, put): &(String, SystemTime),
        now: SystemTime,
    ) -> io::Result<Option<Fate>> {
        let Some(sealed) = self.files.vault().get(folder, hidden)? else {
            return Ok(None);
        };
        let name = self.show(folder, hidden.clone())?;
        let wanted = self.hide(folder, &name)?;
        if wanted == *hidden && self.ring.is_by_first(&at(folder, &name), &sealed) {
            return Ok(Some(Fate::Already));
        }
        if now.duration_since(*put).is_ok_and(|age| age >= SETTLED) {
            self.put(folder, &name, &self.open(folder, &name, &sealed)?)?;
            if wanted != *hidden {
                self.files.vault().remove(folder, hidden)?;
            }
            return Ok(Some(Fate::Anew));
        }
        Ok(Some(Fate::Fresh))
    }

    fn open(&self, folder: &str, name: &str, sealed: &[u8]) -> io::Result<Vec<u8>> {
        let opened = self.ring.open(&at(folder, name), sealed);
        opened.map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    }
}

impl Vault for Sealed {
    fn put(&self, folder: &str, name: &str, bytes: &[u8]) -> io::Result<()> {
        // Before the first file: nothing is there that no copy opens.
        self.copy()?;
        let sealed = self.ring.seal(&at(folder, name), bytes);
        let sealed = sealed.map_err(io::Error::other)?;
        self.files
            .vault()
            .put(folder, &self.hide(folder, name)?, &sealed)
    }

    fn get(&self, folder: &str, name: &str) -> io::Result<Option<Vec<u8>>> {
        let names = self.hides(folder, name)?;
        // The first again: another may have sealed it anew meanwhile.
        let again = names.first().filter(|_| names.len() > 1);
        for hidden in names.iter().chain(again) {
            if let Some(sealed) = self.files.vault().get(folder, hidden)? {
                return self.open(folder, name, &sealed).map(Some);
            }
        }
        Ok(None)
    }

    fn holds(&self, folder: &str, name: &str) -> io::Result<bool> {
        for hidden in self.hides(folder, name)? {
            if self.files.vault().holds(folder, &hidden)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn names(&self, folder: &str) -> io::Result<Vec<String>> {
        let hidden = self.files.vault().names(folder)?.into_iter();
        // The copies of the keys are of the seal, not of what is sealed.
        let hidden = hidden.filter(|name| at(folder, name) != COPIES);
        let mut names = hidden
            .map(|name| self.show(folder, name))
            .collect::<io::Result<Vec<_>>>()?;
        names.sort_unstable();
        // Two keys may have sealed one.
        names.dedup();
        Ok(names)
    }

    fn dated(&self, folder: &str) -> io::Result<Vec<(String, SystemTime)>> {
        let hidden = self.files.vault().dated(folder)?.into_iter();
        let mut dated = hidden
            .map(|(name, put)| Ok((self.show(folder, name)?, put)))
            .collect::<io::Result<Vec<_>>>()?;
        // The later of two that are one.
        dated.sort_unstable_by(|one, other| (&one.0, other.1).cmp(&(&other.0, one.1)));
        dated.dedup_by(|later, first| later.0 == first.0);
        Ok(dated)
    }

    fn remove(&self, folder: &str, name: &str) -> io::Result<()> {
        for hidden in self.hides(folder, name)? {
            self.files.vault().remove(folder, &hidden)?;
        }
        Ok(())
    }

    fn place(&self, folder: &str, name: &str) -> String {
        let hidden = self.hide(folder, name);
        self.files
            .vault()
            .place(folder, hidden.as_deref().unwrap_or(name))
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::{self, ErrorKind};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, SystemTime};

    use oleaph_raft::{Archive, Vault};

    use super::{Resealed, SETTLED, Sealed};

    /// The files under `root`, sealed with `keys`.
    fn sealed(root: &Path, keys: &[&str]) -> Sealed {
        let lines: Vec<String> = keys.iter().map(|digits| digits.repeat(32)).collect();
        let ring = lines.join("\n").parse().unwrap();
        Sealed::new(Archive::new(root.to_owned()), ring)
    }

    /// The name that the hash of `contents` gives it.
    fn named(contents: &[u8]) -> String {
        format!("0001-{}", blake3::hash(contents))
    }

    /// The names in the directory `folder`.
    fn there(folder: &Path) -> Vec<String> {
        let entries = fs::read_dir(folder).unwrap();
        let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
        names.collect()
    }

    //= docs/backup.md#seal-the-archive
    //# Whoever keeps the archive cannot read it, and changes show when it is
    //# checked or restored.
    #[test]
    fn whoever_keeps_the_files_sees_neither_what_they_hold_nor_its_hash() {
        let root = tempfile::tempdir().unwrap();
        let vault = sealed(root.path(), &["01"]);
        let (body, name) = (b"a body of an object", named(b"a body of an object"));
        let bare = blake3::hash(body).to_string();
        vault.put("held", &name, body).unwrap();
        vault.put("held", &name, body).unwrap();
        vault.put("chunk", &bare, body).unwrap();
        vault.put("log", "0002", body).unwrap();

        for (folder, called) in [("held", &*name), ("chunk", &*bare), ("log", "0002")] {
            assert_eq!(vault.names(folder).unwrap(), [called]);
            assert_eq!(vault.dated(folder).unwrap()[0].0, called);
            assert!(vault.holds(folder, called).unwrap());
            assert_eq!(vault.get(folder, called).unwrap().unwrap(), body);
            let [kept] = &*there(&root.path().join(folder)) else {
                panic!("one file, put twice or not");
            };
            assert!(!kept.contains(&bare), "{kept}");
            let place = root.path().join(folder).join(kept);
            assert_eq!(vault.place(folder, called), place.display().to_string());
            let bytes = fs::read(place).unwrap();
            assert!(!bytes.windows(4).any(|part| part == b"body"));
        }
        let other = named(b"another");
        assert!(!vault.holds("held", &other).unwrap());
        assert_eq!(vault.get("held", &other).unwrap(), None);
        vault.remove("held", &name).unwrap();
        assert_eq!(there(&root.path().join("held")), [""; 0]);
    }

    //= docs/backup.md#seal-the-archive
    //# Whoever keeps the archive cannot read it, and changes show when it is
    //# checked or restored.
    //= docs/backup.md#seal-the-archive
    //# An archive that was started without a seal cannot be sealed later.
    #[test]
    fn a_file_that_was_changed_moved_or_never_sealed_is_damaged() {
        let root = tempfile::tempdir().unwrap();
        let vault = sealed(root.path(), &["01"]);
        vault.put("log", "1", b"one").unwrap();
        vault.put("log", "2", b"two").unwrap();
        let log = root.path().join("log");
        let refused = |name| vault.get("log", name).unwrap_err().kind();
        let _bytes = fs::copy(log.join("1"), log.join("2")).unwrap();
        assert_eq!(refused("2"), ErrorKind::InvalidData, "moved");
        fs::write(log.join("2"), "two").unwrap();
        assert_eq!(refused("2"), ErrorKind::InvalidData, "never sealed");
        assert_eq!(vault.get("log", "1").unwrap().unwrap(), b"one");

        vault.put("held", &named(b"it"), b"it").unwrap();
        let other = sealed(root.path(), &["02"]);
        let unknown = other.names("held").unwrap_err();
        assert_eq!(unknown.kind(), ErrorKind::InvalidData);
        assert!(unknown.to_string().contains("another key"), "{unknown}");
    }

    //= docs/backup.md#change-the-sealing-key
    //# which seals the older files with the new key
    #[test]
    fn a_new_key_takes_over_from_an_old_one() {
        let root = tempfile::tempdir().unwrap();
        let (one, two) = (named(b"one"), named(b"two"));
        let old = sealed(root.path(), &["01"]);
        old.put("held", &one, b"one").unwrap();
        old.put("held", &two, b"two").unwrap();
        old.put("bft/1/page", "3", b"three").unwrap();

        let both = sealed(root.path(), &["02", "01"]);
        both.put("held", &one, b"one").unwrap();
        assert_eq!(there(&root.path().join("held")).len(), 3, "one, twice");
        let mut names = [one.clone(), two.clone()];
        names.sort_unstable();
        assert_eq!(both.names("held").unwrap(), names);
        let dated = both.dated("held").unwrap();
        assert!(dated.iter().map(|(name, _)| name).eq(&names));
        assert!(both.holds("held", &two).unwrap());
        assert_eq!(both.get("held", &two).unwrap().unwrap(), b"two");

        let (_, now) = both.dated("bft/1/page").unwrap().remove(0);
        let count = |anew, already, fresh| Resealed {
            anew,
            already,
            fresh,
        };
        assert_eq!(both.reseal(now).unwrap(), count(0, 1, 3), "too new");
        let later = now + SETTLED + Duration::from_secs(60);
        assert_eq!(both.reseal(later).unwrap(), count(3, 1, 0));
        let done = both.reseal(later).unwrap();
        assert_eq!(done, count(0, 3, 0));
        assert!(done.to_string().contains("the other keys can go"));
        assert!(count(0, 1, 3).to_string().contains("run this again"));

        let new = sealed(root.path(), &["02"]);
        assert_eq!(new.names("held").unwrap(), names);
        assert_eq!(new.get("held", &two).unwrap().unwrap(), b"two");
        assert_eq!(new.get("bft/1/page", "3").unwrap().unwrap(), b"three");
        assert!(old.names("held").is_err());

        both.remove("held", &one).unwrap();
        old.put("held", &two, b"two").unwrap();
        both.remove("held", &two).unwrap();
        assert_eq!(there(&root.path().join("held")), [""; 0], "under each key");
    }

    /// The files under a directory, which another node seals anew once this
    /// one has looked for the first.
    #[derive(Debug)]
    struct Overtaken {
        root: PathBuf,
        files: Archive,
        /// How many this one has looked for.
        looks: Arc<AtomicUsize>,
        /// When the files are settled.
        settled: SystemTime,
    }

    impl Vault for Overtaken {
        fn put(&self, folder: &str, name: &str, bytes: &[u8]) -> io::Result<()> {
            self.files.vault().put(folder, name, bytes)
        }

        fn get(&self, folder: &str, name: &str) -> io::Result<Option<Vec<u8>>> {
            let found = self.files.vault().get(folder, name);
            if self.looks.fetch_add(1, Ordering::Relaxed) == 0 {
                let _resealed = sealed(&self.root, &["02", "01"]).reseal(self.settled)?;
            }
            found
        }

        fn holds(&self, folder: &str, name: &str) -> io::Result<bool> {
            self.files.vault().holds(folder, name)
        }

        fn names(&self, folder: &str) -> io::Result<Vec<String>> {
            self.files.vault().names(folder)
        }

        fn dated(&self, folder: &str) -> io::Result<Vec<(String, SystemTime)>> {
            self.files.vault().dated(folder)
        }

        fn remove(&self, folder: &str, name: &str) -> io::Result<()> {
            self.files.vault().remove(folder, name)
        }

        fn place(&self, folder: &str, name: &str) -> String {
            self.files.vault().place(folder, name)
        }
    }

    #[test]
    fn a_file_sealed_anew_while_it_is_looked_for_is_found() {
        let root = tempfile::tempdir().unwrap();
        let one = named(b"one");
        sealed(root.path(), &["01"])
            .put("held", &one, b"one")
            .unwrap();
        let (_, put) = sealed(root.path(), &["01"])
            .dated("held")
            .unwrap()
            .remove(0);
        let settled = put + SETTLED;
        let looks = Arc::new(AtomicUsize::new(0));
        let overtaken = |keys: &[&str]| {
            let mut vault = sealed(root.path(), keys);
            vault.files = Archive::on(Overtaken {
                root: root.path().to_owned(),
                files: vault.files,
                looks: Arc::clone(&looks),
                settled,
            });
            vault
        };
        let found = overtaken(&["02", "01"]).get("held", &one).unwrap();
        assert_eq!(found.unwrap(), b"one");
        assert_eq!(looks.swap(1, Ordering::Relaxed), 3, "the first name twice");

        // Under the one name of the one key, it is there or not.
        let missing = overtaken(&["02"]).get("held", &named(b"two")).unwrap();
        assert_eq!(missing, None);
        assert_eq!(looks.load(Ordering::Relaxed), 2, "once more");
    }

    #[test]
    fn a_name_that_does_not_end_in_a_hash_stays() {
        let root = tempfile::tempdir().unwrap();
        let vault = sealed(root.path(), &["01"]);
        let hash = "ab".repeat(32);
        let plain = [
            format!("x{hash}"),
            hash.to_uppercase(),
            "g".repeat(64),
            "ab".repeat(31),
        ];
        for name in &plain {
            vault.put("line", name, b"").unwrap();
            assert!(there(&root.path().join("line")).contains(name), "{name}");
            assert!(vault.names("line").unwrap().contains(name), "{name}");
        }
    }
}
