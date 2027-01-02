//! The page space against a model: a map of pages in memory, and the
//! copy of it each installed checkpoint keeps. Whatever writes,
//! checkpoints, merges, restarts and power losses happen, every page
//! reads as the model says.
#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::panic_in_result_fn,
    clippy::unwrap_in_result,
    reason = "test code: a failure should panic"
)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use oleaph_pages::{Checkpoint, Install, PAGE, PageId, Pages, PagesError};
use oleaph_wal::disk::{self, power_loss};
use proptest::prelude::*;

/// Pages the tests write: few, so that they are written again.
const SPAN: u64 = 40;

type Model = BTreeMap<u64, Vec<u8>>;

#[derive(Debug, Clone)]
enum Op {
    /// Writes `byte` at the start of a page and at an offset it picks.
    Write {
        page: u64,
        byte: u8,
    },
    /// All of a page's bytes, whatever it held.
    Replace {
        page: u64,
        byte: u8,
    },
    /// Freezes, writes and installs a checkpoint.
    Checkpoint,
    /// Freezes now; the overlay is written and installed at the next
    /// `Install`, with writes in between.
    Freeze,
    Install,
    /// Fails to write what is frozen, if anything is.
    Fail,
    /// Moves the directory of the space, which goes on.
    Move,
    /// Merges, if enough overlays piled up.
    Merge,
    /// Drops the space and opens it again.
    Restart,
    /// Loses what was not durable, and opens the space again.
    PowerLoss,
    /// Forks the space into a new directory and goes on with the fork,
    /// writing `byte` to the space it left, which the fork must not see.
    Fork {
        byte: u8,
    },
    /// Copies it, writes `byte` to `page` of the copy, and has it take over
    /// the copy.
    TakeOver {
        page: u64,
        byte: u8,
    },
    /// Writes what is frozen and lists it, but gives it up before the space
    /// is told.
    Unheard,
    /// Copies it, then writes `byte` to `page` of the copy.
    Share {
        page: u64,
        byte: u8,
    },
}

fn ops() -> impl Strategy<Value = Vec<Op>> {
    let op = prop_oneof![
        8 => (0..SPAN, any::<u8>()).prop_map(|(page, byte)| Op::Write { page, byte }),
        2 => (0..SPAN, any::<u8>()).prop_map(|(page, byte)| Op::Replace { page, byte }),
        3 => Just(Op::Checkpoint),
        1 => Just(Op::Freeze),
        1 => Just(Op::Install),
        1 => Just(Op::Fail),
        1 => Just(Op::Unheard),
        1 => Just(Op::Move),
        2 => Just(Op::Merge),
        1 => Just(Op::Restart),
        1 => Just(Op::PowerLoss),
        1 => any::<u8>().prop_map(|byte| Op::Fork { byte }),
        2 => (0..SPAN, any::<u8>()).prop_map(|(page, byte)| Op::Share { page, byte }),
        2 => (0..SPAN, any::<u8>()).prop_map(|(page, byte)| Op::TakeOver { page, byte }),
    ];
    proptest::collection::vec(op, 1..120)
}

/// The test's space and what it should hold.
struct Run<'d> {
    /// Where the directories of the spaces go.
    root: &'d Path,
    dir: PathBuf,
    forks: u32,
    pages: Pages,
    /// The pages as written.
    model: Model,
    /// The pages as frozen and not installed yet, with the freeze.
    frozen: Option<(Model, oleaph_pages::Freezing)>,
    /// The pages as the newest checkpoint holds them, with its meta.
    durable: (Model, Vec<u8>),
    /// The same as the space knows of it.
    known: (Model, Vec<u8>),
    checkpoints: u64,
    /// Copies in memory, and what each should hold.
    copies: Vec<(Pages, Model)>,
}

/// Writes `byte` to `page` of a space and of its model.
fn write((pages, model): (&mut Pages, &mut Model), page: u64, byte: u8) -> Result<(), PagesError> {
    let bytes = pages.write(PageId::new(page))?;
    let modelled = model.entry(page).or_insert_with(|| vec![0; PAGE]);
    for at in [0, usize::from(byte) * 13 % PAGE] {
        bytes[at] = byte;
        modelled[at] = byte;
    }
    Ok(())
}

/// Whether `pages` hold what `model` says.
fn holds(pages: &Pages, model: &Model) -> Result<(), TestCaseError> {
    for page in 0..SPAN {
        let read = pages.read(PageId::new(page)).unwrap();
        let zeros = vec![0; PAGE];
        let want = model.get(&page).unwrap_or(&zeros);
        prop_assert_eq!(&read[..], &want[..], "page {}", page);
    }
    let written = model.keys().next_back().map_or(0, |page| page + 1);
    prop_assert!(pages.end() >= written, "end covers what was written");
    Ok(())
}

impl Run<'_> {
    /// Forks the space into a new directory, then writes `byte` to every
    /// page of the one it left.
    fn fork(&mut self, byte: u8) -> Result<(), PagesError> {
        self.forks += 1;
        let dir = self.root.join(format!("fork{}", self.forks));
        let into = Pages::open(&dir)?;
        power_loss::watch(&dir)?;
        let fork = self.pages.fork(into)?;
        let mut left = std::mem::replace(&mut self.pages, fork);
        for page in 0..SPAN {
            left.write(PageId::new(page))?.fill(byte);
        }
        drop(left);
        self.dir = dir;
        // The fork has no checkpoint of its own yet.
        self.frozen = None;
        self.durable = (Model::new(), Vec::new());
        self.known = self.durable.clone();
        Ok(())
    }

    fn apply(&mut self, op: &Op) -> Result<(), PagesError> {
        match *op {
            Op::Replace { page, byte } => {
                self.pages
                    .replace(PageId::new(page), Box::new([byte; PAGE]));
                let _before = self.model.insert(page, vec![byte; PAGE]);
            }
            Op::Write { page, byte } => {
                write((&mut self.pages, &mut self.model), page, byte)?;
            }
            Op::Checkpoint => {
                if self.frozen.is_none() {
                    self.apply(&Op::Freeze)?;
                }
                self.apply(&Op::Install)?;
            }
            Op::Freeze => {
                if self.frozen.is_none() {
                    self.checkpoints += 1;
                    let meta = self.checkpoints.to_le_bytes().to_vec();
                    let freezing = self.pages.freeze(meta).unwrap();
                    self.frozen = Some((self.model.clone(), freezing));
                } else {
                    assert!(self.pages.freeze(Vec::new()).is_none(), "one at a time");
                }
            }
            Op::Install => {
                if let Some((model, freezing)) = self.frozen.take() {
                    self.pages.adopt(
                        self.pages
                            .installing(Install::Checkpoint(freezing.write()?))?,
                    )?;
                    self.durable = (model, self.checkpoints.to_le_bytes().to_vec());
                    self.known = self.durable.clone();
                }
            }
            Op::Unheard => {
                if let Some((model, freezing)) = self.frozen.take() {
                    let _listed = self
                        .pages
                        .installing(Install::Checkpoint(freezing.write()?))?
                        .write()?;
                    self.pages.thaw();
                    self.durable = (model, self.checkpoints.to_le_bytes().to_vec());
                }
            }
            Op::Fail => {
                if self.frozen.take().is_some() {
                    self.pages.thaw();
                }
            }
            Op::Move => {
                self.forks += 1;
                let dir = self.root.join(format!("moved{}", self.forks));
                // What is frozen would go where it was: it goes there after.
                self.frozen = None;
                self.pages.thaw();
                disk::move_dir(&self.dir, &dir)?;
                self.pages.moved(&self.dir, &dir);
                power_loss::watch(&dir)?;
                self.dir = dir;
            }
            Op::Merge => {
                if let Some(merging) = self.pages.merging() {
                    self.pages
                        .adopt(self.pages.installing(Install::Merge(merging.write()?))?)?;
                    self.durable = self.known.clone();
                }
            }
            Op::Restart => self.restart()?,
            Op::PowerLoss => {
                power_loss::lose(&self.dir)?;
                self.restart()?;
            }
            Op::Fork { byte } => self.fork(byte)?,
            Op::TakeOver { page, byte } => {
                let mut copy = self.pages.share();
                write((&mut copy, &mut self.model), page, byte)?;
                self.pages.write(PageId::new(page))?.fill(!byte);
                let was = self.pages.take_over(copy)?;
                assert_eq!(was.read(PageId::new(page))?[..], [!byte; PAGE], "as it was");
            }
            Op::Share { page, byte } => {
                let (mut copy, mut model) = (self.pages.share(), self.model.clone());
                write((&mut copy, &mut model), page, byte)?;
                assert!(copy.freeze(Vec::new()).is_none(), "it takes no checkpoint");
                assert!(copy.merging().is_none(), "nor merges any");
                self.copies.push((copy, model));
            }
        }
        Ok(())
    }

    /// Opens the space again: it holds the newest checkpoint.
    fn restart(&mut self) -> Result<(), PagesError> {
        self.frozen = None;
        self.copies.clear();
        self.pages = Pages::open(&self.dir)?;
        self.known = self.durable.clone();
        self.model = self.durable.0.clone();
        let meta = self.pages.checkpoint().map(Checkpoint::meta);
        assert_eq!(meta.unwrap_or_default(), self.durable.1, "its meta");
        Ok(())
    }

    fn check(&self) -> Result<(), TestCaseError> {
        holds(&self.pages, &self.model)?;
        self.copies
            .iter()
            .try_for_each(|(copy, model)| holds(copy, model))
    }
}

proptest! {
    // Every case writes files and syncs them, so shrinking a failure
    // all the way takes long; a few hundred steps tell enough.
    #![proptest_config(ProptestConfig {
        cases: 64,
        max_shrink_iters: 256,
        ..ProptestConfig::default()
    })]

    #[test]
    fn every_page_reads_as_the_model_says(ops in ops()) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pages");
        let pages = Pages::open(&path).unwrap();
        power_loss::watch(&path).unwrap();
        let mut run = Run {
            root: dir.path(),
            dir: path,
            forks: 0,
            pages,
            model: Model::new(),
            frozen: None,
            durable: (Model::new(), Vec::new()),
            known: (Model::new(), Vec::new()),
            checkpoints: 0,
            copies: Vec::new(),
        };
        for op in &ops {
            run.apply(op).unwrap();
            run.check()?;
        }
    }
}

/// A space forks only into one never checkpointed: not into one that
/// lists files of its own, whatever its overlays.
#[test]
fn a_fork_goes_only_into_a_space_never_checkpointed() {
    let dir = tempfile::tempdir().unwrap();
    let mut pages = Pages::open(&dir.path().join("from")).unwrap();
    pages.write(PageId::new(1)).unwrap()[0] = 1;
    let checkpointed = |name: &str| {
        let mut taken = Pages::open(&dir.path().join(name)).unwrap();
        taken.write(PageId::new(2)).unwrap()[0] = 2;
        let written = taken.freeze(Vec::new()).unwrap().write().unwrap();
        taken
            .adopt(taken.installing(Install::Checkpoint(written)).unwrap())
            .unwrap();
        taken
    };
    assert!(
        matches!(pages.fork(checkpointed("one")), Err(PagesError::Taken)),
        "an overlay and a checkpoint of its own"
    );
    let merged = merged_alone(&dir.path().join("merged"));
    assert!(
        matches!(pages.fork(merged), Err(PagesError::Taken)),
        "a base and a checkpoint of its own"
    );
    // A fork has no checkpoint of its own yet, but holds files: of
    // overlays alone, or of a base alone.
    let overlaid = checkpointed("overlaid");
    let forked = overlaid
        .fork(Pages::open(&dir.path().join("forked")).unwrap())
        .unwrap();
    assert!(
        matches!(pages.fork(forked), Err(PagesError::Taken)),
        "a fork of overlays"
    );
    let based = merged_alone(&dir.path().join("based"));
    let forked_base = based
        .fork(Pages::open(&dir.path().join("forked base")).unwrap())
        .unwrap();
    assert!(
        matches!(pages.fork(forked_base), Err(PagesError::Taken)),
        "a fork of a base"
    );
    let fork = pages
        .fork(Pages::open(&dir.path().join("fresh")).unwrap())
        .unwrap();
    assert_eq!(fork.read(PageId::new(1)).unwrap()[0], 1, "into a fresh one");
}

/// A space in `dir` whose checkpoint is a base alone.
fn merged_alone(dir: &Path) -> Pages {
    let mut pages = Pages::open(dir).unwrap();
    for _ in 0..8 {
        pages.write(PageId::new(2)).unwrap()[0] = 3;
        let written = pages.freeze(Vec::new()).unwrap().write().unwrap();
        pages
            .adopt(pages.installing(Install::Checkpoint(written)).unwrap())
            .unwrap();
    }
    let merging = pages.merging().unwrap().write().unwrap();
    pages
        .adopt(pages.installing(Install::Merge(merging)).unwrap())
        .unwrap();
    pages
}

#[test]
fn a_damaged_page_is_told() {
    let dir = tempfile::tempdir().unwrap();
    let mut pages = Pages::open(dir.path()).unwrap();
    pages.write(PageId::new(1)).unwrap()[5] = 9;
    let written = pages.freeze(Vec::new()).unwrap().write().unwrap();
    pages
        .adopt(pages.installing(Install::Checkpoint(written)).unwrap())
        .unwrap();
    drop(pages);
    let overlay = dir.path().join("1.overlay");
    let mut bytes = std::fs::read(&overlay).unwrap();
    bytes[4] ^= 1;
    std::fs::write(&overlay, bytes).unwrap();
    let reopened = Pages::open(dir.path()).unwrap();
    assert!(
        matches!(
            reopened.read(PageId::new(1)),
            Err(PagesError::Damaged { .. })
        ),
        "damaged"
    );
    assert_eq!(
        reopened.read(PageId::new(0)).unwrap()[..],
        [0; PAGE],
        "absent"
    );
}

/// A copy of pages checkpointed since is not taken over.
#[test]
fn a_copy_older_than_a_checkpoint_is_stale() {
    let dir = tempfile::tempdir().unwrap();
    let mut pages = Pages::open(dir.path()).unwrap();
    let before = pages.share();
    pages.write(PageId::new(1)).unwrap()[0] = 7;
    let freezing = pages.freeze(Vec::new()).unwrap();
    let frozen = pages.share();
    assert!(
        matches!(pages.take_over(before), Err(PagesError::Stale)),
        "frozen since"
    );
    pages
        .adopt(
            pages
                .installing(Install::Checkpoint(freezing.write().unwrap()))
                .unwrap(),
        )
        .unwrap();
    assert!(
        matches!(pages.take_over(frozen), Err(PagesError::Stale)),
        "installed since"
    );
    assert_eq!(pages.read(PageId::new(1)).unwrap()[0], 7, "as it was");
}

#[test]
fn an_overlay_of_another_freeze_is_stale() {
    let dir = tempfile::tempdir().unwrap();
    let mut pages = Pages::open(dir.path()).unwrap();
    let first = pages.freeze(Vec::new()).unwrap().write().unwrap();
    pages
        .adopt(pages.installing(Install::Checkpoint(first)).unwrap())
        .unwrap();
    let other = Pages::open(&dir.path().join("other"))
        .unwrap()
        .freeze(Vec::new());
    let written = other.unwrap().write().unwrap();
    assert!(
        matches!(
            pages.installing(Install::Checkpoint(written)),
            Err(PagesError::Stale)
        ),
        "not frozen here"
    );
}

#[test]
fn a_merge_folds_the_overlays_into_a_base() {
    let dir = tempfile::tempdir().unwrap();
    let mut pages = Pages::open(dir.path()).unwrap();
    let mut checkpoints = 0_u8;
    while pages.merging().is_none() {
        checkpoints += 1;
        pages.write(PageId::new(u64::from(checkpoints))).unwrap()[0] = checkpoints;
        pages.write(PageId::new(0)).unwrap()[0] = checkpoints;
        let written = pages.freeze(vec![checkpoints]).unwrap().write().unwrap();
        pages
            .adopt(pages.installing(Install::Checkpoint(written)).unwrap())
            .unwrap();
    }
    assert_eq!(checkpoints, 2, "two overlays over no base fold");
    let files = |path: &Path| -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(path)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    };
    // The first `merging` above took a number and was dropped; this one
    // takes the next.
    let merged = pages.merging().unwrap().write().unwrap();
    pages.write(PageId::new(20)).unwrap()[0] = 20;
    pages
        .adopt(pages.installing(Install::Merge(merged)).unwrap())
        .unwrap();
    assert_eq!(
        files(dir.path()),
        ["4.base", "CURRENT"],
        "the overlays are gone"
    );
    for page in 1..=2 {
        assert_eq!(
            pages.read(PageId::new(page)).unwrap()[0],
            u8::try_from(page).unwrap()
        );
    }
    assert_eq!(
        pages.read(PageId::new(0)).unwrap()[0],
        2,
        "the newest overlay wins"
    );
    assert_eq!(pages.read(PageId::new(20)).unwrap()[0], 20, "written since");
    assert_eq!(pages.end(), 21);
    drop(pages);
    let reopened = Pages::open(dir.path()).unwrap();
    assert_eq!(
        reopened.read(PageId::new(0)).unwrap()[0],
        2,
        "after a restart"
    );
    assert_eq!(
        reopened.read(PageId::new(20)).unwrap()[0],
        0,
        "never checkpointed"
    );
    assert_eq!(
        reopened.checkpoint().unwrap().meta(),
        [2],
        "the newest checkpoint"
    );
    assert_eq!(reopened.checkpoint().unwrap().seq(), 2);
}

/// Over a base much larger than they are, overlays are squashed with
/// each other in tiers instead: the base stays, and so does every page.
#[test]
fn small_overlays_squash_in_tiers_over_a_large_base() {
    let dir = tempfile::tempdir().unwrap();
    let mut pages = Pages::open(dir.path()).unwrap();
    for page in 0..64 {
        pages.write(PageId::new(page)).unwrap()[0] = 1;
    }
    checkpoint(&mut pages);
    pages.write(PageId::new(0)).unwrap()[0] = 1;
    checkpoint(&mut pages);
    let base = pages.merging().unwrap().write().unwrap();
    pages
        .adopt(pages.installing(Install::Merge(base)).unwrap())
        .unwrap();
    let names = |path: &Path| -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(path)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.ends_with(".overlay"))
            .collect();
        names.sort();
        names
    };
    let mut squashes = 0;
    for round in 2..=17_u8 {
        pages.write(PageId::new(u64::from(round))).unwrap()[0] = round;
        checkpoint(&mut pages);
        if let Some(merging) = pages.merging() {
            pages
                .adopt(
                    pages
                        .installing(Install::Merge(merging.write().unwrap()))
                        .unwrap(),
                )
                .unwrap();
            squashes += 1;
        }
        assert!(
            names(dir.path()).len() <= 7,
            "three a tier at most: {:?}",
            names(dir.path())
        );
    }
    assert_eq!(squashes, 4, "four of each four overlays");
    assert!(dir.path().join("3.base").exists(), "the base stays");
    drop(pages);
    let reopened = Pages::open(dir.path()).unwrap();
    for page in 2..=17_u8 {
        assert_eq!(
            reopened.read(PageId::new(u64::from(page))).unwrap()[0],
            page
        );
    }
    assert_eq!(
        reopened.read(PageId::new(40)).unwrap()[0],
        1,
        "from the base"
    );
}

/// Installs a checkpoint of what `pages` changed.
fn checkpoint(pages: &mut Pages) {
    let written = pages.freeze(Vec::new()).unwrap().write().unwrap();
    pages
        .adopt(pages.installing(Install::Checkpoint(written)).unwrap())
        .unwrap();
}

#[test]
fn a_pinned_checkpoint_reads_as_it_was_through_later_checkpoints_and_merges() {
    let dir = tempfile::tempdir().unwrap();
    let mut pages = Pages::open(dir.path()).unwrap();
    pages.write(PageId::new(1)).unwrap()[0] = 1;
    let first = pages.freeze(vec![1]).unwrap().write().unwrap();
    pages
        .adopt(pages.installing(Install::Checkpoint(first)).unwrap())
        .unwrap();
    let pinned = pages.pinned();
    for n in 2..=9_u8 {
        pages.write(PageId::new(1)).unwrap()[0] = n;
        pages.write(PageId::new(2)).unwrap()[0] = n;
        let written = pages.freeze(vec![n]).unwrap().write().unwrap();
        pages
            .adopt(pages.installing(Install::Checkpoint(written)).unwrap())
            .unwrap();
        if let Some(merging) = pages.merging() {
            pages
                .adopt(
                    pages
                        .installing(Install::Merge(merging.write().unwrap()))
                        .unwrap(),
                )
                .unwrap();
        }
    }
    pages.write(PageId::new(1)).unwrap()[0] = 10;
    assert_eq!(pages.read(PageId::new(1)).unwrap()[0], 10, "written since");
    assert_eq!(pinned.read(PageId::new(1)).unwrap()[0], 1, "as pinned");
    assert_eq!(
        pinned.read(PageId::new(2)).unwrap()[0],
        0,
        "not yet written"
    );
    assert_eq!(pinned.checkpoint().meta(), [1], "its meta");
    assert_eq!(
        pages.pinned().read(PageId::new(1)).unwrap()[0],
        9,
        "the newest"
    );
}

#[test]
fn a_merge_of_another_space_is_stale() {
    let checkpoints = |pages: &mut Pages, count: u8| {
        for n in 0..count {
            pages.write(PageId::new(u64::from(n))).unwrap()[0] = n;
            let written = pages.freeze(Vec::new()).unwrap().write().unwrap();
            pages
                .adopt(pages.installing(Install::Checkpoint(written)).unwrap())
                .unwrap();
        }
    };
    let dir = tempfile::tempdir().unwrap();
    let mut ours = Pages::open(&dir.path().join("ours")).unwrap();
    checkpoints(&mut ours, 8);
    let mut theirs = Pages::open(&dir.path().join("theirs")).unwrap();
    checkpoints(&mut theirs, 9);
    let merged = theirs.merging().unwrap().write().unwrap();
    assert!(
        matches!(
            ours.installing(Install::Merge(merged)),
            Err(PagesError::Stale)
        ),
        "it folded overlays this space does not have"
    );
}

#[test]
fn opening_removes_the_files_current_does_not_name() {
    let dir = tempfile::tempdir().unwrap();
    let mut pages = Pages::open(dir.path()).unwrap();
    pages.write(PageId::new(0)).unwrap()[0] = 1;
    let written = pages.freeze(Vec::new()).unwrap().write().unwrap();
    pages
        .adopt(pages.installing(Install::Checkpoint(written)).unwrap())
        .unwrap();
    drop(pages);
    for stray in ["7.overlay", ".tmp-9", "3.base"] {
        std::fs::write(dir.path().join(stray), b"left by a crash").unwrap();
    }
    std::fs::create_dir_all(dir.path().join("kept")).unwrap();
    let reopened = Pages::open(dir.path()).unwrap();
    let mut names: Vec<String> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["1.overlay", "CURRENT", "kept"], "strays are gone");
    assert_eq!(
        reopened.read(PageId::new(0)).unwrap()[0],
        1,
        "the checkpoint stays"
    );
}

#[test]
fn a_page_number_shows_as_p_and_the_number() {
    assert_eq!(PageId::new(7).to_string(), "p7");
}

#[test]
fn pages_read_from_files_stay_in_memory_as_far_as_they_may() {
    let dir = tempfile::tempdir().unwrap();
    let mut pages = Pages::open(dir.path()).unwrap();
    for id in 0..3 {
        pages.write(PageId::new(id)).unwrap()[0] = 7;
    }
    checkpoint(&mut pages);
    let page = u64::try_from(PAGE).unwrap();
    let read = |of: &Pages| {
        for id in 0..3 {
            assert_eq!(of.read(PageId::new(id)).unwrap()[0], 7);
        }
        of.cached()
    };
    assert_eq!(read(&pages), 3 * page);
    pages.cache_at_most(2 * page);
    assert_eq!(pages.cached(), 2 * page);
    assert_eq!(read(&pages), 2 * page, "no more from then on");
}

#[test]
fn a_damaged_page_leaves_word_for_who_opens_the_space_next() {
    let dir = tempfile::tempdir().unwrap();
    let mut pages = Pages::open(dir.path()).unwrap();
    pages.write(PageId::new(1)).unwrap()[5] = 9;
    checkpoint(&mut pages);
    drop(pages);
    let spoilt = || oleaph_wal::loss::is_spoilt(dir.path()).unwrap();
    assert_eq!(
        Pages::open(dir.path())
            .unwrap()
            .read(PageId::new(1))
            .unwrap()[5],
        9
    );
    assert!(!spoilt(), "it reads");
    let overlay = dir.path().join("1.overlay");
    let mut bytes = std::fs::read(&overlay).unwrap();
    bytes[4] ^= 1;
    std::fs::write(&overlay, bytes).unwrap();
    let reopened = Pages::open(dir.path()).unwrap();
    assert!(!spoilt(), "nobody read the page");
    assert!(reopened.read(PageId::new(1)).is_err());
    assert!(spoilt());
}

/// A file in `dir` whose name ends with `extension`.
fn one_of(dir: &Path, extension: &str) -> Option<PathBuf> {
    let mut files = dir.read_dir().unwrap();
    files.find_map(|file| {
        let path = file.unwrap().path();
        (path.extension() == Some(extension.as_ref())).then_some(path)
    })
}

/// Which file `pages` say that `page` is damaged in, once the first byte of
/// `file` is.
fn damaged_in(pages: &Pages, page: u64, file: &Path) -> Option<PathBuf> {
    let mut bytes = std::fs::read(file).unwrap();
    *bytes.first_mut().unwrap() ^= 1;
    std::fs::write(file, bytes).unwrap();
    match pages.read(PageId::new(page)) {
        Err(PagesError::Damaged { path, .. }) => Some(path),
        _ => None,
    }
}

#[test]
fn a_file_is_known_by_its_place_from_when_it_is_written() {
    let dir = tempfile::tempdir().unwrap();
    let mut pages = Pages::open(dir.path()).unwrap();
    pages.write(PageId::new(2)).unwrap()[5] = 9;
    checkpoint(&mut pages);
    let overlay = dir.path().join("1.overlay");
    assert_eq!(damaged_in(&pages, 2, &overlay), Some(overlay));
}

#[test]
fn a_merged_file_is_known_by_its_place_from_when_it_is_written() {
    let dir = tempfile::tempdir().unwrap();
    let pages = merged_alone(dir.path());
    let base = one_of(dir.path(), "base");
    assert_eq!(damaged_in(&pages, 2, base.as_ref().unwrap()), base);
}

#[test]
fn a_space_tells_how_far_its_merges_are_behind() {
    let dir = tempfile::tempdir().unwrap();
    let mut pages = Pages::open(dir.path()).unwrap();
    let mut strains = (0..36).map(|_| {
        pages.write(PageId::new(1)).unwrap()[0] = 1;
        checkpoint(&mut pages);
        pages.strain()
    });
    assert!(strains.by_ref().take(24).all(|strain| strain == 0));
    assert_eq!(strains.last(), Some(500), "half as many again");
    while let Some(merging) = pages.merging() {
        let merged = merging.write().unwrap();
        pages
            .adopt(pages.installing(Install::Merge(merged)).unwrap())
            .unwrap();
    }
    assert_eq!(pages.strain(), 0);
}

/// A merge of `pages` that is due once they were checkpointed some more times.
fn due(pages: &mut Pages) -> Option<oleaph_pages::Merging> {
    (0..9).find_map(|_| {
        pages.write(PageId::new(3)).unwrap()[0] = 4;
        checkpoint(pages);
        pages.merging()
    })
}

#[test]
fn merges_under_way_are_of_files_of_their_own() {
    let dir = tempfile::tempdir().unwrap();
    let mut pages = Pages::open(dir.path()).unwrap();
    let merges = [(); 2].map(|()| due(&mut pages).unwrap());
    assert!(pages.merging().is_none(), "all there are have one");
    for merge in merges {
        let install = Install::Merge(merge.write().unwrap());
        let listing = pages.installing(install).unwrap();
        pages.adopt(listing).unwrap();
    }
    let overlay = one_of(dir.path(), "overlay");
    assert_eq!(damaged_in(&pages, 3, overlay.as_ref().unwrap()), overlay);
}

/// Pages that are not in memory are read from the files they are in, in few
/// runs.
#[test]
fn pages_are_read_ahead_from_where_they_are() {
    let dir = tempfile::tempdir().unwrap();
    let mut pages = merged_alone(dir.path());
    let one = [2].map(PageId::new);
    let based = pages.foretell(one);
    assert!(based > 0, "in the base");
    assert_eq!(pages.pinned().foretell(one), based);
    assert_eq!(pages.foretell([9].map(PageId::new)), 0, "never written");
    let _read = pages.read(PageId::new(2)).unwrap();
    assert_eq!(pages.foretell(one), 0, "in memory since");

    pages.write(PageId::new(2)).unwrap().fill(4);
    pages.write(PageId::new(3)).unwrap()[..6].copy_from_slice(b"longer");
    assert_eq!(pages.foretell([3].map(PageId::new)), 0, "only in memory");
    let freezing = pages.freeze(Vec::new()).unwrap();
    assert_eq!(pages.foretell([3].map(PageId::new)), 0, "being written");
    let written = Install::Checkpoint(freezing.write().unwrap());
    pages.adopt(pages.installing(written).unwrap()).unwrap();
    let pinned = pages.pinned();
    let each = [2, 3].map(|id| pinned.foretell([PageId::new(id)]));
    assert!(each.iter().all(|bytes| *bytes > 0));
    assert_ne!(each[0], based, "where it was written last");
    let both = pinned.foretell([3, 2].map(PageId::new));
    assert_eq!(both, each.iter().sum::<u64>(), "one after the other");
}
