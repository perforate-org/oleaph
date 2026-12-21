//! Keys kept in pages and the graph beside them checkpoint as one.
#![expect(
    clippy::unwrap_used,
    clippy::shadow_unrelated,
    clippy::unwrap_in_result,
    reason = "test code: a failure should panic with context"
)]

use oleaph_graph::{Applied, Change, Partitions, Vgp};
use oleaph_storage::{AnyMedium, Medium as _, Paged, PagedError, Pages, Sure as _, Tree};

/// Partitions holding a vertex in each of `vgps`.
fn partitions(vgps: &[u16]) -> Partitions {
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
    let mut checkpoints = keys.checkpoints().unwrap().unwrap();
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
    for round in 0..64_u16 {
        let applied = graph
            .apply(&Change::AddNode {
                vgp: Vgp::new(round % 4),
                labels: Vec::new(),
            })
            .unwrap();
        assert!(matches!(applied, Applied::Added(_)), "a vertex added");
        checkpoint(&mut keys, b"round", &graph, Crash::Never);
        let mut checkpoints = keys.checkpoints().unwrap().unwrap();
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
