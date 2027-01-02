//! Keeping what the nodes of these tests did, to play it again elsewhere: with
//! another release, or on another processor (`tests/recordings.rs`).
//!
//! Where `OLEAPH_RECORDINGS` names a folder, every cluster that a test founds
//! sends to an archive of its own there, unless the test gives it one:
//! `<test>-<n>/archive`, beside the charters of its BFT shards. It takes a
//! process for each test, as nextest runs them.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::ChildStdin;
use std::sync::Mutex;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

/// Where a node is recorded, if it is.
pub(super) struct Recorded(Option<PathBuf>);

/// The recording of a running node.
pub(super) struct Recording {
    to: Option<PathBuf>,
    rounds: Receiver<()>,
    awaited: Awaited,
}

/// What a node was asked for and did not say yet.
#[derive(PartialEq)]
enum Awaited {
    Nothing,
    Round,
}

/// What hears that the node sent to the archive, for no test to hear of it.
pub(super) struct Heard(Option<Sender<()>>);

/// How long to wait for a node to send.
const PATIENCE: Duration = Duration::from_secs(5);

/// The folders of the nodes that are recorded, and where each is.
static RECORDED: Mutex<BTreeMap<PathBuf, PathBuf>> = Mutex::new(BTreeMap::new());

impl Recorded {
    /// That of the node that starts with `args` and keeps its files in `dir`.
    pub(super) fn of(args: &[&str], dir: &Path) -> Self {
        let Some(root) = std::env::var_os("OLEAPH_RECORDINGS") else {
            return Self(None);
        };
        if args.contains(&"--archive") {
            return Self(None);
        }
        let mut recorded = RECORDED.lock().unwrap();
        if let Some(to) = recorded.get(dir) {
            return Self(Some(to.clone()));
        }
        if !args.contains(&"--found") {
            return Self(None);
        }
        let thread = std::thread::current();
        let test = thread.name().unwrap().replace("::", "-");
        let to = Path::new(&root).join(format!("{test}-{}", recorded.len()));
        let charters = to.join("charters");
        std::fs::create_dir_all(&charters).unwrap();
        let named = args.iter().zip(args.iter().skip(1));
        let named = named.filter(|(option, _)| **option == "--bft");
        for (n, (_, charter)) in named.enumerate() {
            keep(Path::new(charter), &charters.join(n.to_string()));
        }
        drop(recorded.insert(dir.to_owned(), to.clone()));
        drop(recorded);
        Self(Some(to))
    }

    /// What the node is told for it.
    pub(super) fn args(&self) -> impl Iterator<Item = PathBuf> {
        let to = self.0.as_ref().map(|to| to.join("archive"));
        to.into_iter()
            .flat_map(|to| [PathBuf::from("--archive"), to])
    }

    /// The recording, and what is to hear the lines that the node says.
    pub(super) fn listening(self) -> (Recording, Heard) {
        let (heard, rounds) = mpsc::channel();
        let heard = Heard(self.0.is_some().then_some(heard));
        let recording = Recording {
            to: self.0,
            rounds,
            awaited: Awaited::Nothing,
        };
        (recording, heard)
    }
}

/// Keeps the charter at `from` as `to`, with the states that lie beside it.
fn keep(from: &Path, to: &Path) {
    let _charter = std::fs::copy(from, to).unwrap();
    for beside in from.parent().unwrap().read_dir().unwrap() {
        let beside = beside.unwrap().path();
        if beside.extension().is_some_and(|kind| kind == "restored") {
            let _state = std::fs::copy(&beside, to.with_file_name(beside.file_name().unwrap()));
        }
    }
}

impl Recording {
    /// Waits until the archive has the first image of the two shards that a
    /// cluster starts with, before the test asks for anything: what came
    /// before the first image is not played again.
    pub(super) fn begin(&mut self, node: &mut ChildStdin) {
        let Some(to) = &self.to else { return };
        let bases = to.join("archive/base");
        for _ in 0..20 {
            if bases.read_dir().is_ok_and(|shards| shards.count() > 1) {
                break;
            }
            self.round(node, PATIENCE);
        }
    }

    /// Has the node send what there is before it is asked for more: of a shard
    /// that it founded since, what comes after its first image.
    pub(super) fn step(&mut self, node: &mut ChildStdin) {
        if self.to.is_some() {
            self.round(node, Duration::from_millis(500));
        }
    }

    /// Has the node send the rest, if it was not asked to before.
    pub(super) fn end(&mut self, node: &mut ChildStdin) {
        if self.to.is_some() {
            // The first sends what was written before it, and the second what
            // the clocks of the shards say after.
            self.round(node, PATIENCE);
            self.round(node, PATIENCE);
            self.to = None;
        }
    }

    /// Asks for a round, unless one is still to come: a node whose shards have
    /// no quorum any more sends nothing, and has to hear no more than `quit`.
    fn round(&mut self, node: &mut ChildStdin, patience: Duration) {
        if self.awaited == Awaited::Nothing {
            if writeln!(node, "after archive").is_err() {
                return;
            }
            self.awaited = Awaited::Round;
        }
        if self.rounds.recv_timeout(patience).is_ok() {
            self.awaited = Awaited::Nothing;
        }
    }
}

impl Heard {
    /// Whether `line` says that the node sent to the archive.
    pub(super) fn hears(&self, line: &str) -> bool {
        let says = ["ok: archive ran", "ok: nothing to archive"].contains(&line);
        match &self.0 {
            Some(heard) if says => {
                let _gone = heard.send(());
                true
            }
            Some(_) | None => false,
        }
    }
}
