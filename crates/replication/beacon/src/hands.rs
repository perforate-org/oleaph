//! The shares that a member keeps.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use oleaph_codec::Reader;
use oleaph_wal::{disk, loss};

use crate::hand::Hand;
use crate::tree::Root;

/// What the checksum of a file is derived in. Fixed forever.
const CHECKSUM: &str = "oleaph 2027-01 beacon hand file";

/// The shares a member holds, on its disk: it says that it holds them, and is
/// counted on to show them whenever it runs again.
#[derive(Debug)]
pub(crate) struct Hands {
    dir: PathBuf,
    /// Each, with the last height that took a place of it.
    held: BTreeMap<Root, (Hand, Option<u64>)>,
}

impl Hands {
    /// Those in `dir`, whichever deals they are of: the ledger that the member
    /// starts from may be older than the heights that have the deals, which it
    /// is to read again.
    pub(crate) fn open(dir: PathBuf) -> io::Result<Self> {
        let mut held = BTreeMap::new();
        if !dir.exists() {
            return Ok(Self { dir, held });
        }
        for entry in std::fs::read_dir(&dir)? {
            let path = entry?.path();
            let Some(root) = named(&path) else {
                disk::remove_file(&path)?;
                continue;
            };
            let bytes = std::fs::read(&path)?;
            let bytes = loss::checked(CHECKSUM, bytes).map_err(io::Error::other)?;
            let hand = Hand::decode(&mut Reader::new(&bytes)).map_err(io::Error::other)?;
            let _new = held.insert(root, (hand, None));
        }
        Ok(Self { dir, held })
    }

    /// Its shares of the deal of `root`.
    pub(crate) fn get(&self, root: Root) -> Option<&Hand> {
        self.held.get(&root).map(|(hand, _)| hand)
    }

    /// Learns that the height `at` took a place of the deal of `root`.
    pub(crate) fn used(&mut self, root: Root, at: u64) {
        if let Some((_, used)) = self.held.get_mut(&root) {
            *used = Some(at);
        }
    }

    /// Writes `hand` down, of the deal of `root`.
    pub(crate) fn keep(&mut self, root: Root, hand: Hand) -> io::Result<()> {
        disk::create_dir_all(&self.dir)?;
        let mut bytes = Vec::new();
        hand.encode(&mut bytes);
        let bytes = loss::summed(CHECKSUM, bytes);
        let path = file(&self.dir, root);
        disk::replace(&self.dir, &path, "hand", |file| file.write_all(&bytes))?;
        let _new = self.held.insert(root, (hand, None));
        Ok(())
    }

    /// Lets go of those that no height after `saved` takes, but for `roots`.
    pub(crate) fn forget(&mut self, saved: u64, roots: &BTreeSet<Root>) -> io::Result<()> {
        let is_over = |(root, (_, used)): (&Root, &(Hand, Option<u64>))| {
            let is_past = used.is_none_or(|used| used <= saved);
            (is_past && !roots.contains(root)).then_some(*root)
        };
        let over: Vec<Root> = self.held.iter().filter_map(is_over).collect();
        for root in over {
            disk::remove_file(&file(&self.dir, root))?;
            let _hand = self.held.remove(&root);
        }
        Ok(())
    }
}

/// The file in `dir` of the shares of the deal of `root`.
fn file(dir: &Path, root: Root) -> PathBuf {
    let name = root.as_bytes().iter().map(|byte| format!("{byte:02x}"));
    dir.join(name.collect::<String>())
}

/// The deal whose shares the file `path` holds, if it is named as [`file`] names
/// one: another is what was left of a write.
fn named(path: &Path) -> Option<Root> {
    let name = path.file_name()?.to_str()?;
    let bytes = (0..name.len()).step_by(2).map(|at| {
        let pair = name.get(at..at.saturating_add(2))?;
        u8::from_str_radix(pair, 16).ok()
    });
    let bytes: Vec<u8> = bytes.collect::<Option<_>>()?;
    let mut reader = Reader::new(&bytes);
    let root = Root::decode(&mut reader).ok()?;
    reader.finish().ok()?;
    Some(root)
}
