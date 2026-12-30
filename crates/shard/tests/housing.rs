//! A shard whose keys are kept in files, put together again from them, its
//! head and its graph's pages.
#![expect(clippy::unwrap_used, reason = "test code: a failure should panic")]

use oleaph_codec::DecodeError;
use oleaph_graph::{Change, Vgp};
use oleaph_shard::FieldedShard;
use oleaph_storage::{Command, Fielded, Gathers as _, Housing as _, Stock, Version, WriteBatch};
use {lara_graph as _, proptest as _, thiserror as _};

/// A shard of a hundred keys and a graph of one vertex.
fn shard() -> FieldedShard {
    let mut state = FieldedShard::default();
    let batch = (0_u8..100).fold(WriteBatch::new(), |batch, key| batch.put([key], [key; 9]));
    let vertex = Command::Graph(Change::AddNode {
        vgp: Vgp::new(2),
        labels: Vec::new(),
    });
    for (version, command) in (1..).zip([Command::Kv(batch), vertex]) {
        let _applied = state.apply(Version::new(version), command).unwrap();
    }
    state
}

#[test]
fn a_shard_is_put_together_from_its_files_its_head_and_its_pages() {
    let dir = tempfile::tempdir().unwrap();
    let files = || std::fs::read_dir(dir.path()).unwrap().count();
    let mut state = shard();
    assert!(state.shelving().is_none(), "in memory alone");
    state.house(dir.path()).unwrap();
    let first = state.shelving().unwrap().write().unwrap();
    state.shelved(&first);
    // Every key anew, so that the next layer takes the first's place.
    for version in 3..6 {
        let batch = (0_u8..100).fold(WriteBatch::new(), |batch, key| batch.put([key], "new"));
        let applied = state.apply(Version::new(version), Command::Kv(batch));
        let _applied = applied.unwrap();
        let shelved = state.shelving().unwrap().write().unwrap();
        state.shelved(&shelved);
    }
    let last = state.shelving().unwrap().write().unwrap();
    state.shelved(&last);
    let before = files();
    state.tidy(&[last.shelf()]).unwrap();
    assert!(files() < before, "what no layer needs goes");

    let label = |key: u8| Fielded::label(&[key]);
    let leaves = Stock::of(&last).leaves(&label(0), &label(99)).unwrap();
    let bytes = |keys: std::ops::RangeInclusive<u8>| {
        state.extent(&label(*keys.start()), &label(*keys.end()))
    };
    let content: usize = leaves.iter().map(|(_, content)| content.len()).sum();
    assert!(bytes(0..=99) >= u64::try_from(content).unwrap(), "all");
    assert!(bytes(0..=9) < bytes(0..=99), "and some");
    assert!(bytes(0..=9) > 1, "are some");

    let newest = Version::new(u64::MAX);
    let keys = || Fielded::open(dir.path(), last.shelf(), &[], newest).unwrap();
    let head = state.head().unwrap();
    let pages: Vec<_> = state.pages().collect();
    assert!(!pages.is_empty(), "it has a graph");
    let of = |chunks: &[Vec<u8>]| {
        let chunks = chunks.iter().map(Vec::as_slice);
        FieldedShard::over(keys(), &head, chunks)
    };
    assert_eq!(of(&pages), Ok(state.clone()));
    let garbage = [b"no page".to_vec()];
    assert_eq!(of(&garbage), Err(DecodeError::Invalid));
    let headless = FieldedShard::over(keys(), &[], []);
    assert!(headless.is_err(), "no head");
}

#[test]
fn the_keys_of_a_shard_wait_until_they_are_gathered() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = shard();
    assert!(state.gathering().is_none(), "in memory alone");
    state.house(dir.path()).unwrap();
    assert_eq!(state.waiting(), 100);
    let gathered = state.gathering().unwrap().write().unwrap();
    state.install(&gathered).unwrap();
    assert_eq!(state.waiting(), 0);
}
