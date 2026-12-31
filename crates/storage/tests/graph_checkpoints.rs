//! Keys kept in pages and the graph beside them checkpoint as one.
#![expect(
    clippy::unwrap_used,
    clippy::shadow_unrelated,
    clippy::unwrap_in_result,
    reason = "test code: a failure should panic with context"
)]

use std::sync::Arc;

use oleaph_graph::{Applied, Change, Partitions, Swap, Vgp};
use oleaph_storage::{AnyMedium, Medium as _, Paged, PagedError, Pages, Sure as _, Tree};

/// Partitions holding a vertex in each of `vgps`.
fn partitions(vgps: &[u32]) -> Partitions {
    let mut partitions = Partitions::default();
    for &vgp in vgps {
        let applied = partitions
            .apply(&Change::AddNode {
                vgp: Vgp::new(vgp),
                labels: Vec::new(),
            })
            .unwrap();
        assert!(matches!(applied, Applied::Added(_)), "a vertex added");
    }
    partitions
}

/// Checkpoints `keys` and `graph` with `meta`; installs it unless `crash`.
fn checkpoint(keys: &mut Paged, meta: &[u8], graph: &Partitions, crash: Crash) {
    let mut checkpoints = keys.checkpoints().unwrap();
    let written = checkpoints
        .freeze(meta.to_vec(), graph)
        .unwrap()
        .unwrap()
        .write()
        .unwrap();
    if crash == Crash::BeforeInstalling {
        return;
    }
    checkpoints.install(written).unwrap();
}

/// Whether a checkpoint is cut short.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Crash {
    BeforeInstalling,
    Never,
}

#[test]
fn keys_open_with_the_graph_of_their_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    let mut keys = Paged::open(dir.path()).unwrap();
    assert_eq!(keys.checkpointed(), None, "none yet");
    assert_eq!(
        keys.read_graph().unwrap().unwrap(),
        Partitions::default(),
        "no graph yet"
    );

    let first = partitions(&[1, 2]);
    checkpoint(&mut keys, b"first", &first, Crash::Never);
    assert_eq!(keys.checkpointed(), Some(&b"first"[..]), "the meta given");
    drop(keys);
    let mut keys = Paged::open(dir.path()).unwrap();
    assert_eq!(keys.checkpointed(), Some(&b"first"[..]));
    assert_eq!(
        keys.read_graph().unwrap().unwrap(),
        first,
        "the graph of the checkpoint"
    );

    checkpoint(
        &mut keys,
        b"lost",
        &partitions(&[3]),
        Crash::BeforeInstalling,
    );
    drop(keys);
    let mut keys = Paged::open(dir.path()).unwrap();
    assert_eq!(keys.checkpointed(), Some(&b"first"[..]), "never installed");
    assert_eq!(
        keys.read_graph().unwrap().unwrap(),
        first,
        "the graph of the checkpoint"
    );

    let second = partitions(&[2, 4]);
    checkpoint(&mut keys, b"second", &second, Crash::Never);
    drop(keys);
    let mut keys = Paged::open(dir.path()).unwrap();
    assert_eq!(keys.checkpointed(), Some(&b"second"[..]));
    assert_eq!(
        keys.read_graph().unwrap().unwrap(),
        second,
        "the graph of the checkpoint"
    );
}

#[test]
fn a_graph_finds_its_pages_in_its_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    let mut keys = Paged::open(dir.path()).unwrap();
    let kept = partitions(&[1, 2]);
    checkpoint(&mut keys, b"first", &kept, Crash::Never);
    let checkpoints = keys.checkpoints().unwrap();

    let mut graph = kept.clone();
    checkpoints.resting().rest(&mut graph).unwrap();
    assert_eq!(graph.resident(), kept.resident(), "they are in memory too");
    let swap = Arc::new(Swap::new(dir.path()).unwrap());
    // Those looked at of late stay the first time.
    for _ in 0..2 {
        let _shed = graph.shed(&swap, 0, usize::MAX).unwrap();
    }
    assert!(graph.resident() < kept.resident(), "they left memory");
    assert_eq!(swap.size().unwrap(), 0, "for the checkpoint has them");
    assert_eq!(graph, kept, "as they were");

    let mut graph = kept.clone();
    checkpoints.resting().rest_alone(&mut graph).unwrap();
    assert!(graph.resident() < kept.resident(), "they left at once");
    assert_eq!(graph, kept, "as they were");
}

/// Pages in a new `dir` whose keys were checkpointed with `meta` alone.
fn checkpointed_alone(meta: &[u8]) -> Result<Paged, PagedError> {
    let dir = tempfile::tempdir().unwrap();
    let mut tree = Tree::open(Pages::open(dir.path()).unwrap()).unwrap();
    let mut checkpoints = tree.checkpoints();
    let written = checkpoints
        .freeze(meta.to_vec())
        .unwrap()
        .unwrap()
        .write()
        .unwrap();
    checkpoints.install(written).unwrap();
    drop(tree);
    Paged::open(dir.path())
}

#[test]
fn only_keys_in_pages_keep_a_graph() {
    let dir = tempfile::tempdir().unwrap();
    let mut keys = Paged::open(dir.path()).unwrap();
    let graph = partitions(&[5]);
    checkpoint(&mut keys, b"meta", &graph, Crash::Never);
    drop(keys);
    let mut paged = AnyMedium::from(Paged::open(dir.path()).unwrap());
    assert_eq!(paged.read_graph().unwrap(), Some(graph), "in pages");
    assert_eq!(
        AnyMedium::default().read_graph().unwrap(),
        None,
        "in memory, none"
    );
    assert_eq!(
        oleaph_storage::Memory::default().read_graph().sure(),
        None,
        "nor in memory alone"
    );
}

#[test]
fn keys_whose_checkpoint_names_no_graph_do_not_open() {
    assert!(matches!(
        checkpointed_alone(b"short"),
        Err(PagedError::Unpaired)
    ));
    assert!(
        matches!(
            checkpointed_alone(b"long enough, no graph"),
            Err(PagedError::Graph(_))
        ),
        "a graph checkpoint the space never held"
    );
}

/// A checkpoint of which a list was written, but the store never told: a crash
/// finds it, or, once the next one is on its way, the one before; the keys
/// and the graph of one checkpoint either way.
#[test]
fn keys_open_with_their_graph_when_a_checkpoint_was_given_up() {
    let store = tempfile::tempdir().unwrap();
    let dir = store.path();
    let mut keys = Paged::open(dir).unwrap();
    let graphs = [&[1][..], &[1, 2], &[1, 2, 3]].map(partitions);
    checkpoint(&mut keys, b"first", &graphs[0], Crash::Never);
    let reads = |meta: &[u8], graph: &Partitions| {
        let after = tempfile::tempdir().unwrap();
        copy(dir, after.path());
        let mut keys = Paged::open(after.path()).unwrap();
        assert_eq!(keys.checkpointed(), Some(meta));
        assert_eq!(&keys.read_graph().unwrap().unwrap(), graph, "{meta:?}");
    };
    let mut checkpoints = keys.checkpoints().unwrap();
    let mut written = |meta: &[u8], graph| {
        let freezing = checkpoints.freeze(meta.to_vec(), graph).unwrap();
        let written = freezing.unwrap().write().unwrap();
        (checkpoints.naming(written).unwrap(), checkpoints.thaw())
    };
    let (naming, ()) = written(b"second", &graphs[1]);
    reads(b"first", &graphs[0]);
    let _named = naming.write().unwrap();
    reads(b"second", &graphs[1]);
    let (_naming, ()) = written(b"third", &graphs[2]);
    reads(b"first", &graphs[0]);
    checkpoint(&mut keys, b"third", &graphs[2], Crash::Never);
    reads(b"third", &graphs[2]);
}

#[test]
fn keys_and_their_graph_go_on_where_their_directory_was_moved() {
    let root = tempfile::tempdir().unwrap();
    let (from, to) = (root.path().join("from"), root.path().join("to"));
    let mut keys = Paged::open(&from).unwrap();
    checkpoint(&mut keys, b"there", &partitions(&[1]), Crash::Never);
    std::fs::rename(&from, &to).unwrap();
    keys.checkpoints().unwrap().moved(&from, &to);
    let graph = partitions(&[1, 2]);
    checkpoint(&mut keys, b"here", &graph, Crash::Never);
    assert!(!from.exists(), "nothing is written where it was");
    drop(keys);
    let mut keys = Paged::open(&to).unwrap();
    assert_eq!(keys.checkpointed(), Some(&b"here"[..]));
    assert_eq!(keys.read_graph().unwrap().unwrap(), graph);
}

/// Copies the files of `dir`, and those of its directories, into `into`.
fn copy(dir: &std::path::Path, into: &std::path::Path) {
    std::fs::create_dir_all(into).unwrap();
    for entry in std::fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let to = into.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy(&entry.path(), &to);
        } else {
            let _bytes = std::fs::copy(entry.path(), to).unwrap();
        }
    }
}

/// How many files `dir` holds, its directories not counted.
fn files(dir: &std::path::Path) -> usize {
    std::fs::read_dir(dir)
        .unwrap()
        .filter(|entry| !entry.as_ref().unwrap().file_type().unwrap().is_dir())
        .count()
}

#[test]
fn the_files_of_the_keys_and_of_the_graph_are_merged() {
    let dir = tempfile::tempdir().unwrap();
    let mut keys = Paged::open(dir.path()).unwrap();
    let mut graph = partitions(&[1]);
    for round in 0..64_u32 {
        let applied = graph
            .apply(&Change::AddNode {
                vgp: Vgp::new(round % 4),
                labels: Vec::new(),
            })
            .unwrap();
        assert!(matches!(applied, Applied::Added(_)), "a vertex added");
        checkpoint(&mut keys, b"round", &graph, Crash::Never);
        let mut checkpoints = keys.checkpoints().unwrap();
        if let Some(merging) = checkpoints.merging() {
            checkpoints.install_merge(merging.write().unwrap()).unwrap();
        }
    }
    let key_files = files(dir.path());
    assert!(key_files < 8, "the keys merged: {key_files}");
    let graph_files = files(&dir.path().join("graph"));
    assert!(graph_files < 32, "the graph merged: {graph_files}");
    drop(keys);
    let mut keys = Paged::open(dir.path()).unwrap();
    assert_eq!(keys.read_graph().unwrap().unwrap(), graph, "as merged");
}
