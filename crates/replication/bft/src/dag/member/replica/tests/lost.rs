//! What becomes of a member whose disk lost some of what it held.

use std::fs;
use std::path::{Path, PathBuf};
use std::thread;

use super::renew::made;
use super::*;

/// The files in `dir` whose names end in `kind`, those written last at the end.
pub(super) fn files(dir: &Path, kind: &str) -> Vec<PathBuf> {
    let entries = fs::read_dir(dir).unwrap();
    let paths = entries.map(|entry| entry.unwrap().path());
    let mut paths: Vec<_> = paths
        .filter(|path| path.to_string_lossy().ends_with(kind))
        .collect();
    paths.sort();
    paths
}

/// Changes a byte of the file at `path`, `at` bytes from its start.
pub(super) fn rot(path: &Path, at: usize) {
    let mut bytes = fs::read(path).unwrap();
    bytes[at] ^= 1;
    fs::write(path, bytes).unwrap();
}

/// The journal is gone.
fn no_blocks(dir: &Path) {
    fs::remove_dir_all(dir.join("blocks")).unwrap();
}

/// A block that others followed is not what was written.
fn rotten_block(dir: &Path) {
    let logs = files(&dir.join("blocks"), "");
    let log = logs
        .iter()
        .max_by_key(|path| path.metadata().unwrap().len());
    rot(log.unwrap(), 200);
}

/// The states it kept are not what was written.
fn rotten_state(dir: &Path) {
    let states = files(&dir.join("states"), ".state");
    assert!(!states.is_empty());
    for state in &states {
        rot(state, 40);
    }
}

/// A state it kept is shorter.
fn torn_state(dir: &Path) {
    for state in files(&dir.join("states"), ".state") {
        let bytes = fs::read(&state).unwrap();
        fs::write(&state, &bytes[..bytes.len().div_euclid(2)]).unwrap();
    }
}

/// It takes from the others what it lost, but signs nothing with the key it had:
/// it does not know any more what it signed with that.
//= docs/bft.md#when-a-disk-fails
//# lets go of the key it voted with, and takes the shard from the others again
//= docs/bft.md#when-a-disk-fails
//# It votes again once the committee knows it by a new key
//= docs/bft.md#when-a-disk-fails
//# With more members without a vote than the faults it survives, a shard
//# decides nothing.
#[test]
fn a_member_whose_disk_lost_something_votes_again_only_with_another_key() {
    for spoil in [no_blocks, rotten_block, rotten_state, torn_state] {
        let before = Cluster::shaped(SHEDDING);
        for nonce in 1..=6 {
            before.run(1, put(nonce, &nonce.to_string(), b"1"));
        }
        assert_eq!(before.replica(4).lost(), None);
        let Cluster { dirs, replicas, .. } = before;
        drop(replicas);
        spoil(dirs[3].path());
        let stopped = Cluster {
            dirs,
            replicas: Vec::new(),
            net: Arc::default(),
        };
        let cluster = stopped.again(SHEDDING);
        let fourth = cluster.replica(4);
        assert!(fourth.lost().is_some());
        assert_eq!(fourth.mute(), fourth.lost());
        assert!(cluster.dirs[3].path().join("damaged").exists());

        // It follows the others, and holds what they do.
        without_the_fourth(&cluster, 20, 9);
        for _ in 0..6 {
            cluster.beat();
            cluster.expire(&[1, 2, 3]);
        }
        for key in ["1", "6", "20", "28"] {
            assert_eq!(cluster.read(4, key), Some(b"1".to_vec()), "{key}");
        }
        // They get no vote from it.
        let refused = fourth.endorse(&change(&[1, 2, 3, 4]));
        assert_eq!(refused, Err(Rejection::Stranger(NodeId::new(4))));
        cluster.cut(&[3]);
        let mut waited = cluster.put(1, put(40, "without", b"1"));
        for _ in 0..8 {
            cluster.carry();
            cluster.expire(&[1, 2, 4]);
        }
        assert!(poll(&mut waited).is_none(), "two of four decide nothing");
        cluster.cut(&[]);
        for _ in 0..6 {
            cluster.beat();
            cluster.expire(&[1, 2, 3]);
        }

        // The key it drew before its disk failed signed nothing yet.
        let next = cluster.renewed(&[1, 2, 3, 4]);
        made(&cluster, &[1, 2, 3], &next);
        assert_eq!(fourth.epoch(), Epoch::new(1));
        assert_eq!(fourth.lost(), None, "it votes again");
        cluster.cut(&[3]);
        let mut after = cluster.put(1, put(41, "after", b"1"));
        let became = cluster.settle(&mut after, &[1, 2, 4]);
        assert!(matches!(became, Settled::Applied(_)), "{became:?}");
    }
}

/// What is left of it may tell somebody what happened: it stays while the
/// member has no vote, also if that starts again meanwhile.
//= docs/bft.md#when-a-disk-fails
//# The damaged files stay in the shard's
//# directory under `damaged` until it votes again.
#[test]
fn what_a_disk_lost_stays_until_the_member_votes_again() {
    let before = Cluster::shaped(SHEDDING);
    before.run(1, put(1, "1", b"1"));
    let damaged = before.dirs[3].path().join("damaged");
    rotten_block(before.dirs[3].path());
    let mut cluster = before.again(SHEDDING);
    assert!(cluster.replica(4).lost().is_some());
    for _ in 0..2 {
        assert!(damaged.exists());
        cluster = cluster.again(SHEDDING);
        assert!(cluster.replica(4).mute().is_some());
    }

    for _ in 0..6 {
        cluster.beat();
        cluster.expire(&[1, 2, 3]);
    }
    let next = cluster.renewed(&[1, 2, 3, 4]);
    made(&cluster, &[1, 2, 3], &next);
    let cluster = cluster.again(SHEDDING);
    assert_eq!(cluster.replica(4).mute(), None);
    // A thread of its own removes it.
    let gone = (0..1_000_000).any(|_| {
        thread::yield_now();
        !damaged.exists()
    });
    assert!(gone);
}
