//! The programs that wrote files, kept beside them: a release reads no files
//! of one long before it, so whoever has the files still has what reads them.
//!
//! ```text
//! <files>/program/<platform>/<release>-<sha256>    a program, compressed
//! <files>/used/<platform>/<release>-<sha256>       put again and again while
//!                                                  it runs
//! ```
//!
//! A program is named by the SHA-256 hash of its bytes, as what is published
//! of a release is, and lies there as a Zstandard frame: who has no Oleaph at
//! all gets it out with other tools. Every later release has to find programs
//! that are put so, whatever else it does not read.

use std::collections::BTreeMap;
use std::env::{consts, current_exe};
use std::fmt;
use std::fs::File;
use std::io::{self, BufRead as _, BufReader, Read as _, Seek as _, SeekFrom};
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::SystemTime;

use oleaph_release::RELEASE;
use oleaph_vault::{Excerpt, Vault};
use sha2::{Digest as _, Sha256};

const PROGRAMS: &str = "program";
const USES: &str = "used";

/// How hard a program is compressed: once, and then it is sent and kept.
const EFFORT: i32 = 9;

/// The bytes of a program at the most: what claims to have more is none.
const MOST: u64 = 2 << 30;

/// The system and the processor that this program is for.
fn platform() -> String {
    format!("{}-{}", consts::ARCH, consts::OS)
}

/// The program that runs.
#[derive(Debug, Clone)]
pub struct Program {
    /// Open since it started: what lies at its place may be another later.
    file: Arc<File>,
    /// What it is called, once it was read.
    name: Arc<OnceLock<String>>,
}

impl Program {
    /// This one.
    ///
    /// # Errors
    ///
    /// When the system does not say where it is, or it does not open.
    pub fn own() -> io::Result<Self> {
        Self::at(&current_exe()?)
    }

    /// The one at `path`, of this release.
    ///
    /// # Errors
    ///
    /// When it does not open.
    pub fn at(path: &Path) -> io::Result<Self> {
        Ok(Self {
            file: Arc::new(File::open(path)?),
            name: Arc::default(),
        })
    }

    /// Its bytes, from the first: whoever else reads it goes on elsewhere.
    fn read(&self) -> io::Result<BufReader<&File>> {
        let mut file = self.file.as_ref();
        let _start = file.seek(SeekFrom::Start(0))?;
        Ok(BufReader::new(file))
    }

    fn name(&self) -> io::Result<&str> {
        if let Some(name) = self.name.get() {
            return Ok(name);
        }
        let (mut bytes, mut hashed) = (self.read()?, Sha256::new());
        loop {
            let some = bytes.fill_buf()?;
            let len = some.len();
            if len == 0 {
                break;
            }
            hashed.update(some);
            bytes.consume(len);
        }
        let name = format!("{RELEASE}-{}", hex(hashed));
        Ok(self.name.get_or_init(|| name))
    }
}

/// What was `hashed`, in hexadecimal.
fn hex(hashed: Sha256) -> String {
    use fmt::Write as _;
    let mut digits = String::new();
    for byte in hashed.finalize() {
        let _written = write!(digits, "{byte:02x}");
    }
    digits
}

/// The program that `packed` holds, if it is the one called `name`.
fn unpack(name: &str, packed: &[u8]) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    let unpacked = zstd::Decoder::new(packed).ok()?;
    let _len = unpacked.take(MOST).read_to_end(&mut bytes).ok()?;
    let (_, sha256) = name.rsplit_once('-')?;
    (hex(Sha256::new_with_prefix(&bytes)) == sha256).then_some(bytes)
}

/// A program that files have beside them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kept {
    platform: String,
    release: String,
    sha256: String,
    used: SystemTime,
}

impl Kept {
    /// What `name` names in the folder of `platform`, last `used` then.
    fn of(platform: &str, name: &str, used: SystemTime) -> Option<Self> {
        let (release, sha256) = name.rsplit_once('-')?;
        Some(Self {
            platform: platform.to_owned(),
            release: release.to_owned(),
            sha256: sha256.to_owned(),
            used,
        })
    }

    fn name(&self) -> String {
        format!("{}-{}", self.release, self.sha256)
    }

    fn folder(&self, of: &str) -> String {
        format!("{of}/{}", self.platform)
    }

    /// The SHA-256 hash of its bytes, in hexadecimal.
    #[must_use]
    pub fn sha256(&self) -> &str {
        &self.sha256
    }

    /// When a node last said that it runs.
    #[must_use]
    pub const fn used(&self) -> SystemTime {
        self.used
    }

    /// Whether it is for this system and processor.
    #[must_use]
    pub fn runs_here(&self) -> bool {
        self.platform == platform()
    }
}

/// `Oleaph <release> for <platform>`.
impl fmt::Display for Kept {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Oleaph {} for {}", self.release, self.platform)
    }
}

/// The programs beside the files of a vault.
#[derive(Debug, Clone, Copy)]
pub struct Programs<'vault>(&'vault dyn Vault);

impl<'vault> Programs<'vault> {
    /// Those beside `files`.
    #[must_use]
    pub const fn of(files: &'vault dyn Vault) -> Self {
        Self(files)
    }

    /// Notes that `program` runs now, and puts it there unless it is.
    ///
    /// # Errors
    ///
    /// When it cannot be read, or the vault cannot be read or written.
    pub fn note(&self, program: &Program) -> io::Result<()> {
        let (name, platform) = (program.name()?, platform());
        let folder = format!("{PROGRAMS}/{platform}");
        if !self.0.holds(&folder, name)? {
            let packed = zstd::encode_all(program.read()?, EFFORT)?;
            self.0.put(&folder, name, &packed)?;
        }
        self.0.put(&format!("{USES}/{platform}"), name, b"")
    }

    /// All of them, the one that was used last at the end.
    ///
    /// # Errors
    ///
    /// When the vault cannot be read.
    pub fn kept(&self) -> io::Result<Vec<Kept>> {
        let mut kept = Vec::new();
        for platform in self.0.names(PROGRAMS)? {
            let noted = self.0.dated(&format!("{USES}/{platform}"))?;
            let noted: BTreeMap<_, _> = noted.into_iter().collect();
            for (name, put) in self.0.dated(&format!("{PROGRAMS}/{platform}"))? {
                let used = noted.get(&name).map_or(put, |noted| put.max(*noted));
                kept.extend(Kept::of(&platform, &name, used));
            }
        }
        kept.sort_by_key(Kept::used);
        Ok(kept)
    }

    /// The one of each platform that was used last, which reads all of the
    /// files: a release writes to none that it does not read.
    fn last(&self) -> io::Result<BTreeMap<String, Kept>> {
        let kept = self.kept()?.into_iter();
        Ok(kept.map(|kept| (kept.platform.clone(), kept)).collect())
    }

    /// Adds the one of each platform that was used last to `excerpt`.
    ///
    /// # Errors
    ///
    /// When the vault cannot be read.
    pub fn add(&self, excerpt: &mut Excerpt) -> io::Result<()> {
        for kept in self.last()?.into_values() {
            let is_whole = |name: &str, packed: &[u8]| unpack(name, packed).is_some();
            excerpt.add(&kept.folder(PROGRAMS), kept.name(), is_whole);
        }
        Ok(())
    }

    /// Removes those that were not used since `before`, but for the one of each
    /// platform that was used last.
    ///
    /// # Errors
    ///
    /// When the vault cannot be read or changed.
    pub fn trim(&self, before: SystemTime) -> io::Result<()> {
        let last = self.last()?;
        for kept in self.kept()? {
            if kept.used < before && last.get(&kept.platform) != Some(&kept) {
                self.0.remove(&kept.folder(PROGRAMS), &kept.name())?;
                self.0.remove(&kept.folder(USES), &kept.name())?;
            }
        }
        Ok(())
    }

    /// The bytes of `kept`, which are those that it was put with.
    ///
    /// Who can write to the vault can put another program there, under the name
    /// that it has: whoever runs it checks where it is from.
    ///
    /// # Errors
    ///
    /// When it cannot be read, is gone, or is damaged.
    pub fn take(&self, kept: &Kept) -> io::Result<Vec<u8>> {
        let (folder, name) = (kept.folder(PROGRAMS), kept.name());
        let told = |kind, what| {
            io::Error::new(kind, format!("{} is {what}", self.0.place(&folder, &name)))
        };
        let packed = self.0.get(&folder, &name)?;
        let packed = packed.ok_or_else(|| told(io::ErrorKind::NotFound, "gone"))?;
        unpack(&name, &packed).ok_or_else(|| told(io::ErrorKind::InvalidData, "damaged"))
    }
}

#[cfg(test)]
mod tests;
