//! Clusters that send what they apply to an archive, and what comes back
//! of them.

use std::collections::BTreeSet;
use std::io;
use std::num::NonZeroU64;
use std::path::Path;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};
use std::time::{Duration, SystemTime};

use oleaph_cft::{Index, Trailed};
use oleaph_consensus::Replicated as _;
use oleaph_graph::{Change, Vgp};
use oleaph_shard::{ShardId, ShardState};
use oleaph_storage::{Call, Command, Deadline, Delivery, WriteBatch};
use oleaph_vault::Vault;
use openraft_rt::AsyncRuntime as _;
use openraft_rt_sim::SimRuntime;

use super::{BARE, MOMENT, Posts, Test, holds, id, leader, member, open_with, peer, settings};
use crate::backup::Backup;
use crate::backup::archive::audit::{Audit, Check, Checkup, Verdict};
use crate::backup::archive::trim::{Trim, Trimmed};
use crate::backup::archive::{Archive, Broken};
use crate::backup::rewind::Unplayable;
use crate::replica::cft::Replica;
use crate::replica::cft::store::Store;

/// Sets the clock of every node to `millis`.
fn at(millis: u64) {
    MOMENT.set(Some(Deadline::from_millis(millis)));
}

/// Stores of `nodes` under `root` that keep `most` bytes of what they
/// apply.
fn trailing(
    root: &tempfile::TempDir,
    posts: &Posts,
    nodes: &[u64],
    most: u64,
) -> Vec<Store<Test, Posts>> {
    let settings = settings().trailing(NonZeroU64::new(most).unwrap());
    nodes
        .iter()
        .map(|&node| open_with(root, posts, member(node), settings))
        .collect()
}

/// Writes `key` through whoever leads the shard that holds it.
async fn put(stores: &[Store<Test, Posts>], shard: ShardId, key: &str, value: &str) {
    let leader = leader(stores, shard).await;
    let _index = leader
        .write(WriteBatch::new().put(key, value))
        .await
        .unwrap();
}

/// Has every shard's clock reach `millis`, then a round of each store:
/// how many bases they sent.
async fn round(stores: &[Store<Test, Posts>], archive: &Archive, millis: u64) -> usize {
    at(millis);
    let shards: BTreeSet<ShardId> = stores
        .iter()
        .flat_map(Store::replicas)
        .map(|replica| replica.shard_id())
        .collect();
    for shard in shards {
        let leader = leader(stores, shard).await;
        drop(leader.replicate(Command::Tick).await.unwrap());
    }
    stores
        .iter()
        .map(|store| {
            let now = Deadline::from_millis(millis);
            archive
                .round(store.id(), &store.replicas(), || now)
                .unwrap()
        })
        .map(|sent| sent.bases.len())
        .sum()
}

/// The value of `key` in the shard `shard` of `backup`.
fn value(backup: &Backup, shard: ShardId, key: &str) -> Option<Vec<u8>> {
    let state = backup.shards().find(|state| state.shard().id() == shard)?;
    let value = state.kv().get(key.as_bytes()).unwrap()?;
    Some(value.into_owned())
}

/// What is left of `archive` once only what its last moment needs is kept, as
/// of a trim that had it keep no other, and that moment: `None` when there is
/// none.
fn excerpted(archive: &Archive, root: &Path) -> Option<(Archive, Deadline)> {
    let last = archive.last().unwrap()?;
    let trimmed = Trim::of(archive.clone());
    let long_after = SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(1 << 33))?;
    let _gone = trimmed.before(last.at, long_after).unwrap();
    let left = Archive::new(root.to_owned());
    for (folder, name, _) in last.files.files() {
        let bytes = last.files.read(archive.vault(), folder, name).unwrap();
        left.vault().put(folder, name, &bytes).unwrap();
    }
    Some((left, last.at))
}

/// Damages a file of each kind of those the last moment of `archive` needs,
/// which then show it.
fn damage(archive: &Archive) {
    let files = archive.last().unwrap().unwrap().files;
    for folder in ["chunk", "log"] {
        let mut named = files.files().filter(|(at, ..)| *at == folder);
        let (_, name, _) = named.next().unwrap();
        archive.vault().put(folder, name, b"other").unwrap();
        let read = files.read(archive.vault(), folder, name);
        assert!(read.is_err(), "a damaged {folder}");
    }
}

/// What checking the bases of `shard` finds, one after the other.
fn checks(archive: &Archive, shard: ShardId) -> Vec<Verdict> {
    let audit = Audit::of(archive.clone());
    let mut verdicts = Vec::new();
    while let Checkup::Checked(check) = audit.check(shard, BARE).unwrap() {
        assert_eq!(check.shard, shard);
        assert!(check.from < check.to);
        verdicts.push(check.verdict);
    }
    verdicts
}

fn files(dir: &Path) -> usize {
    std::fs::read_dir(dir).unwrap().count()
}

#[test]
fn an_archive_gives_back_each_moment_across_leaders_and_splits() {
    SimRuntime::with_seed(11).block_on(async {
        let root = tempfile::tempdir().unwrap();
        let archive = Archive::new(root.path().join("archive"));
        assert!(archive.is_empty().unwrap(), "nothing sent");
        assert_eq!(archive.until().unwrap(), None);
        assert!(matches!(
            archive.rewind(Deadline::from_millis(5), BARE),
            Err(Broken::Unplayable(Unplayable::Early))
        ));
        let posts = Posts::default();
        let mut stores = trailing(&root, &posts, &[1, 2, 3], 1 << 20);
        at(1_000);
        stores[0]
            .found((1..=3).map(|node| (id(node), peer(node))))
            .unwrap();
        for store in &stores {
            holds(store, ShardId::FIRST).await;
            holds(store, ShardId::META).await;
        }
        put(&stores, ShardId::FIRST, "b", "one").await;
        let first = round(&stores, &archive, 2_000).await;
        assert_eq!(first, 2, "each shard's first");
        assert!(!archive.is_empty().unwrap());
        assert!(archive.last().unwrap().is_none(), "its bases are too new");
        assert_eq!(
            archive.until().unwrap(),
            Some(Deadline::from_millis(2_000).before())
        );
        let sender = leader(&stores, ShardId::FIRST).await;
        let applied = Index::new(sender.status().applied().unwrap());
        assert_eq!(
            sender.trailed(Index::ZERO, u64::MAX),
            Some(Trailed::Gone(applied)),
            "let go of"
        );
        drop(sender);

        at(3_000);
        put(&stores, ShardId::FIRST, "b", "two").await;
        // The leader goes before it sends that: the next one does.
        let led = leader(&stores, ShardId::FIRST).await.id();
        let gone = stores.iter().position(|store| store.id() == led).unwrap();
        let _inbox = posts.0.lock().inboxes.remove(&led);
        stores.remove(gone).shutdown().unwrap();
        for _ in 0..100 {
            SimRuntime::sleep(Duration::from_millis(10)).await;
        }
        at(4_000);
        put(&stores, ShardId::FIRST, "b", "three").await;
        let right = ShardId::new(7);
        let leading = leader(&stores, ShardId::FIRST).await;
        let _halves = leading.split(b"m", right).await.unwrap();
        drop(leading);
        at(5_000);
        put(&stores, right, "z", "four").await;
        let second = round(&stores, &archive, 6_000).await;
        assert_eq!(second, 1, "the new shard's alone");
        assert!(archive.last().unwrap().is_none(), "that shard is too new");
        // The follower's trail holds nothing the archive does.
        at(7_000);
        put(&stores, right, "z", "five").await;
        let _bases = round(&stores, &archive, 8_000).await;

        let kept = |millis| archive.rewind(Deadline::from_millis(millis), BARE).unwrap();
        for (millis, b, z) in [
            (2_000, Some("one"), None),
            (2_999, Some("one"), None),
            (3_000, Some("two"), None),
            (4_500, Some("three"), None),
            (5_000, Some("three"), Some("four")),
            (6_999, Some("three"), Some("four")),
            (7_000, Some("three"), Some("five")),
        ] {
            let backup = kept(millis);
            let bytes = |value: Option<&str>| value.map(|value| value.as_bytes().to_vec());
            assert_eq!(value(&backup, ShardId::FIRST, "b"), bytes(b), "{millis}");
            assert_eq!(value(&backup, right, "z"), bytes(z), "{millis}");
        }
        assert_eq!(
            archive.until().unwrap(),
            Some(Deadline::from_millis(8_000).before())
        );
        assert!(matches!(
            archive.rewind(Deadline::from_millis(8_000), BARE),
            Err(Broken::Unplayable(Unplayable::Short { .. }))
        ));
        let now: Vec<ShardState> = Backup::of(&stores[0]).unwrap().shards().cloned().collect();
        let then: Vec<ShardState> = kept(7_999).shards().cloned().collect();
        assert_eq!(then.len(), now.len(), "every shard");
        for (rewound, held) in then.iter().zip(&now) {
            assert_eq!(rewound.shard(), held.shard());
        }
        let dir = root.path().join("last");
        let (last, at) = excerpted(&archive, &dir).expect("a last moment");
        assert_eq!(at, Deadline::from_millis(7_999));
        assert_eq!(last.until().unwrap(), archive.until().unwrap());
        let alone: Vec<ShardState> = last.rewind(at, BARE).unwrap().shards().cloned().collect();
        assert!(alone == then, "the files it names alone give it back");
        damage(&archive);
        for store in stores {
            store.shutdown().unwrap();
        }
    });
}

#[test]
fn an_archive_takes_a_base_when_entries_are_lost_or_outweigh_the_last() {
    SimRuntime::with_seed(12).block_on(async {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("archive");
        let archive = Archive::new(dir.clone());
        let posts = Posts::default();
        let stores = trailing(&root, &posts, &[1], 3 << 20);
        // Its bases come from pages that never see them as checkpoints.
        stores[0].keep_in_pages(ShardId::FIRST).unwrap();
        at(1_000);
        stores[0].found([(id(1), peer(1))]).unwrap();
        assert_eq!(round(&stores, &archive, 2_000).await, 2);
        assert_eq!(round(&stores, &archive, 2_500).await, 0, "enough");
        let before = files(&dir.join("chunk"));

        // As much as the base took, over and over.
        at(3_000);
        for each in 0..20 {
            put(&stores, ShardId::FIRST, "k", &"v".repeat(100_000 + each)).await;
        }
        assert_eq!(checks(&archive, ShardId::FIRST), [], "a base alone");
        assert_eq!(round(&stores, &archive, 4_000).await, 1, "outweighed");
        assert_eq!(checks(&archive, ShardId::FIRST), [Verdict::Sound]);
        assert!(files(&dir.join("chunk")) > before, "of new chunks");

        // More than the replica keeps.
        at(5_000);
        for each in 0..20 {
            put(&stores, ShardId::FIRST, "k", &"w".repeat(200_000 + each)).await;
        }
        assert_eq!(round(&stores, &archive, 6_000).await, 1, "lost");
        let [Verdict::Unsound(reason)] = &*checks(&archive, ShardId::FIRST) else {
            panic!("not restorable");
        };
        assert!(reason.contains("missing"), "{reason}");
        assert!(archive.last().unwrap().is_none(), "the new base is later");
        let unsound = Audit::of(archive.clone()).unsound().unwrap();
        assert!(
            matches!(&*unsound, [Check { shard: ShardId::FIRST, from, to, .. }]
                if (from.millis(), to.millis()) == (4_000, 6_000)),
            "{unsound:?}"
        );
        let _bases = round(&stores, &archive, 7_000).await;
        assert!(
            matches!(
                archive.rewind(Deadline::from_millis(5_000), BARE),
                Err(Broken::Unplayable(Unplayable::Gap { .. }))
            ),
            "among the lost"
        );
        let then = value(
            &archive.rewind(Deadline::from_millis(6_500), BARE).unwrap(),
            ShardId::FIRST,
            "k",
        );
        assert_eq!(then.map(|value| value.len()), Some(200_019), "after them");
        let old = value(
            &archive.rewind(Deadline::from_millis(3_999), BARE).unwrap(),
            ShardId::FIRST,
            "k",
        );
        assert_eq!(old.map(|value| value.len()), Some(100_019), "before them");

        let day = 24 * 60 * 60 * 1_000;
        assert_eq!(round(&stores, &archive, 5_999 + day).await, 1, "META");
        assert_eq!(round(&stores, &archive, 6_000 + day).await, 1, "FIRST");
        for store in stores {
            store.shutdown().unwrap();
        }
    });
}

/// The files of an archive, and a shard that is written to as chunks of
/// its image are put.
#[derive(Debug)]
struct Busy {
    files: Archive,
    replica: Arc<Replica<Test>>,
    /// How many MiB are written to it with each chunk.
    each: usize,
}

impl Busy {
    /// Writes a MiB to the shard: a cluster of one applies it at once.
    fn write(&self) -> io::Result<()> {
        let batch = WriteBatch::new().put("busy", "b".repeat(1 << 20));
        let mut writing = Box::pin(self.replica.write(batch));
        match writing
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
        {
            Poll::Ready(written) => written.map(drop).map_err(io::Error::other),
            Poll::Pending => Err(io::Error::other("the write waits")),
        }
    }
}

impl Vault for Busy {
    fn put(&self, folder: &str, name: &str, bytes: &[u8]) -> io::Result<()> {
        if folder == "chunk" {
            (0..self.each).try_for_each(|_| self.write())?;
        }
        self.files.vault().put(folder, name, bytes)
    }

    fn get(&self, folder: &str, name: &str) -> io::Result<Option<Vec<u8>>> {
        self.files.vault().get(folder, name)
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

/// How many bases the round after one sends in which `each` MiB were
/// written to a shard with each chunk of its base, whether the archive gives
/// back what lies between that base and the next, and how many pages the
/// first round sent.
fn written_to(each: usize) -> (usize, Vec<Verdict>, usize) {
    SimRuntime::with_seed(17).block_on(async {
        let root = tempfile::tempdir().unwrap();
        let posts = Posts::default();
        let stores = trailing(&root, &posts, &[1], 20 << 20);
        at(1_000);
        stores[0].found([(id(1), peer(1))]).unwrap();
        for key in 0..6 {
            let value = "v".repeat(1 << 20);
            put(&stores, ShardId::FIRST, &key.to_string(), &value).await;
        }
        let archive = Archive::new(root.path().join("archive"));
        let busy = Archive::on(Busy {
            files: archive.clone(),
            replica: leader(&stores, ShardId::FIRST).await,
            each,
        });
        assert_eq!(round(&stores, &busy, 2_000).await, 2);
        let pages = files(&root.path().join("archive").join("log"));
        drop(busy);
        let next = round(&stores, &archive, 3_000).await;
        let day = 24 * 60 * 60 * 1_000;
        let _bases = round(&stores, &archive, 3_000 + day).await;
        for store in stores {
            store.shutdown().unwrap();
        }
        (next, checks(&archive, ShardId::FIRST), pages)
    })
}

#[test]
fn a_shard_written_to_while_its_base_is_sent_loses_nothing() {
    // More in all than it keeps. As the entries outweigh the base, another
    // follows.
    let (next, verdicts, _) = written_to(5);
    assert_eq!((next, verdicts), (1, vec![Verdict::Sound; 2]));
}

#[test]
fn entries_go_beside_a_base_once_they_fill_a_page() {
    assert_eq!(written_to(0).2, 1, "none came");
    // Some ten MiB, one with each chunk: a page before the base, one amid
    // it and one after, not one with each chunk.
    assert_eq!(written_to(1).2, 3);
}

#[test]
fn a_base_that_entries_were_lost_after_calls_for_another() {
    let (next, verdicts, _) = written_to(30);
    assert_eq!(next, 1);
    assert!(
        matches!(&*verdicts, [Verdict::Unsound(_), Verdict::Sound]),
        "{verdicts:?}"
    );
}

#[test]
fn a_base_is_what_the_last_and_the_entries_since_give() {
    SimRuntime::with_seed(15).block_on(async {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("archive");
        let archive = Archive::new(dir.clone());
        let posts = Posts::default();
        let stores = trailing(&root, &posts, &[1, 2, 3], 1 << 20);
        at(1_000);
        stores[0]
            .found((1..=3).map(|node| (id(node), peer(node))))
            .unwrap();
        put(&stores, ShardId::FIRST, "b", "one").await;
        put(&stores, ShardId::FIRST, "z", "one").await;
        let vertex = || {
            Command::Graph(Change::AddNode {
                vgp: Vgp::new(3),
                labels: Vec::new(),
            })
        };
        let first = leader(&stores, ShardId::FIRST).await;
        drop(first.replicate(vertex()).await.unwrap());
        assert_eq!(round(&stores, &archive, 2_000).await, 2);
        at(3_000);
        drop(first.replicate(vertex()).await.unwrap());
        for each in 0..50 {
            put(&stores, ShardId::FIRST, "b", &each.to_string()).await;
        }
        let right = ShardId::new(7);
        let _halves = first.split(b"m", right).await.unwrap();
        drop(first);
        put(&stores, right, "z", "two").await;
        put(&stores, ShardId::FIRST, "c", "three").await;
        let day = 24 * 60 * 60 * 1_000;
        assert_eq!(round(&stores, &archive, 4_000).await, 1, "the new shard's");
        assert_eq!(round(&stores, &archive, 4_000 + day).await, 3);
        let none = round(&stores, &archive, 5_000 + day).await;
        assert_eq!(none, 0, "only entries after the bases");
        let again = |store: &Store<Test, Posts>| {
            let now = Deadline::from_millis(5_000 + day);
            archive
                .round(store.id(), &store.replicas(), || now)
                .unwrap()
        };
        assert!(
            stores.iter().map(again).all(|sent| sent.entries == 0),
            "nothing applied since"
        );
        for shard in [ShardId::META, ShardId::FIRST, right] {
            assert_eq!(checks(&archive, shard), [Verdict::Sound], "{shard}");
        }

        // As if the replica had gone astray.
        let folder = dir.join("base").join(format!("{:016x}", 1));
        let mut bases: Vec<_> = std::fs::read_dir(&folder)
            .unwrap()
            .map(|base| base.unwrap().path())
            .collect();
        bases.sort();
        let _bytes = std::fs::copy(&bases[0], &bases[1]).unwrap();
        std::fs::remove_dir_all(dir.join("check")).unwrap();
        let [Verdict::Unsound(reason)] = &*checks(&archive, ShardId::FIRST) else {
            panic!("another state");
        };
        assert!(reason.contains("another state"), "{reason}");
        for store in stores {
            store.shutdown().unwrap();
        }
    });
}

/// A shard's clock counts nanoseconds, and so must what the archive says
/// of it: a base is of no moment before it, and the one before it serves
/// those.
#[test]
fn an_archive_gives_back_the_moments_within_the_millisecond_of_a_base() {
    SimRuntime::with_seed(16).block_on(async {
        let root = tempfile::tempdir().unwrap();
        let archive = Archive::new(root.path().join("archive"));
        let posts = Posts::default();
        let stores = trailing(&root, &posts, &[1], 1 << 20);
        let day = 24 * 60 * 60 * 1_000_000_000;
        // A round of every shard, with its clock at `nanos`.
        let round = async |nanos| {
            let now = Deadline::from_nanos(nanos);
            MOMENT.set(Some(now));
            for shard in [ShardId::META, ShardId::FIRST] {
                let led = leader(&stores, shard).await;
                drop(led.replicate(Command::Tick).await.unwrap());
            }
            let sent = archive.round(id(1), &stores[0].replicas(), || now);
            sent.unwrap().bases.len()
        };
        at(1_000);
        stores[0].found([(id(1), peer(1))]).unwrap();
        let first = 2_000_000_700;
        assert_eq!(round(first).await, 2, "each shard's first");
        let since = archive.since(ShardId::FIRST).unwrap();
        assert_eq!(since, Some(Deadline::from_nanos(first)));
        let early = archive.rewind(Deadline::from_nanos(first - 1), BARE);
        assert!(
            matches!(early, Err(Broken::Unplayable(Unplayable::Early))),
            "{early:?}"
        );

        put(&stores, ShardId::FIRST, "b", "one").await;
        let second = first + day;
        assert_eq!(round(second).await, 2, "a day later");
        assert_eq!(round(second + 1).await, 0);
        let kept = Deadline::from_nanos(second - 1);
        for to in [first, second - 1, second] {
            let backup = archive.rewind(Deadline::from_nanos(to), BARE).unwrap();
            let one = value(&backup, ShardId::FIRST, "b");
            assert_eq!(one, Some(b"one".to_vec()), "{to}");
        }
        let trimmed = Trim::of(archive.clone()).before(kept, SystemTime::UNIX_EPOCH);
        assert_eq!(trimmed.unwrap().bases, 0, "the first serves it still");
        assert!(archive.rewind(kept, BARE).is_ok());
        for store in stores {
            store.shutdown().unwrap();
        }
    });
}

/// The meta shard is read as of ten minutes after, for the clocks of shards
/// differ, and a base may hold what is from ten minutes before by another's.
#[test]
fn an_archive_tells_what_the_meta_shard_had_and_what_its_bases_are_after() {
    SimRuntime::with_seed(19).block_on(async {
        let minute = 60_000;
        let root = tempfile::tempdir().unwrap();
        let archive = Archive::new(root.path().join("archive"));
        let posts = Posts::default();
        let stores = trailing(&root, &posts, &[1], 1 << 20);
        let grounded = |shards: &[ShardId], minutes| {
            let now = Deadline::from_millis(minutes * minute);
            archive.grounded(shards.iter().copied(), now).unwrap()
        };
        let both = [ShardId::META, ShardId::FIRST];
        at(100 * minute);
        stores[0].found([(id(1), peer(1))]).unwrap();
        assert_eq!(grounded(&both, 900), None, "nothing sent");
        for (millis, value) in [(101, "one"), (105, "two"), (140, "three")] {
            at(millis * minute);
            put(&stores, ShardId::META, "a", value).await;
            let _bases = round(&stores, &archive, millis * minute + 1).await;
        }
        let since = Deadline::from_millis(91 * minute + 1);
        assert_eq!(grounded(&both, 900), Some(since));
        assert_eq!(grounded(&both, 122), Some(since));
        assert_eq!(grounded(&both, 121), None, "one goes back to before it yet");
        assert_eq!(grounded(&[ShardId::FIRST, ShardId::new(9)], 900), None);
        for (minutes, expected) in [
            (80, None),
            (92, Some("one")),
            (102, Some("two")),
            (129, Some("two")),
            (131, Some("three")),
            (900, Some("three")),
        ] {
            let had = archive.recorded(Deadline::from_millis(minutes * minute));
            let had = had.unwrap().map(|meta| {
                let value = meta.kv().get(b"a").unwrap().unwrap();
                String::from_utf8(value.into_owned()).unwrap()
            });
            assert_eq!(had.as_deref(), expected, "{minutes}");
        }
        for store in stores {
            store.shutdown().unwrap();
        }
    });
}

#[test]
fn an_archive_finds_what_a_node_whose_clock_is_behind_sent() {
    SimRuntime::with_seed(16).block_on(async {
        let root = tempfile::tempdir().unwrap();
        let archive = Archive::new(root.path().join("archive"));
        let posts = Posts::default();
        let stores = trailing(&root, &posts, &[1], 1 << 20);
        at(400_000);
        stores[0].found([(id(1), peer(1))]).unwrap();
        assert_eq!(round(&stores, &archive, 400_000).await, 2);
        put(&stores, ShardId::FIRST, "b", "one").await;
        at(401_000);
        for shard in [ShardId::META, ShardId::FIRST] {
            let led = leader(&stores, shard).await;
            drop(led.replicate(Command::Tick).await.unwrap());
        }
        // Five minutes behind.
        let behind = Deadline::from_millis(100_000);
        let _sent = archive
            .round(id(1), &stores[0].replicas(), || behind)
            .unwrap();
        let backup = archive
            .rewind(Deadline::from_millis(400_999), BARE)
            .unwrap();
        let one = value(&backup, ShardId::FIRST, "b");
        assert_eq!(one, Some(b"one".to_vec()));
        for store in stores {
            store.shutdown().unwrap();
        }
    });
}

#[test]
fn a_shard_that_hears_of_another_is_no_sooner_at_any_moment() {
    SimRuntime::with_seed(16).block_on(async {
        let root = tempfile::tempdir().unwrap();
        let posts = Posts::default();
        let stores = trailing(&root, &posts, &[1], 1 << 20);
        at(1_000);
        stores[0].found([(id(1), peer(1))]).unwrap();
        let first = leader(&stores, ShardId::FIRST).await;
        let now = || first.machine.read(|state| state.kv().now().millis());
        // Of a shard whose leader's clock is two seconds ahead.
        let hour = 60 * 60 * 1_000;
        let delivery = Delivery::of(b"hello", Deadline::from_millis(3_000 + hour));
        let call = Call::app("shop".parse().unwrap(), b"take".to_vec(), vec![], vec![]);
        drop(
            first
                .propose(Command::Call(call.delivering(delivery)))
                .await,
        );
        assert_eq!(now(), 3_000, "as the message was sent");
        at(4_000);
        for (seen, shows) in [
            (None, 4_000),
            (Some(4_500), 4_500),
            (Some(4_200), 4_500),
            (Some(90_000), 14_000),
        ] {
            let answered = first.propose_after(Command::Tick, seen.map(Deadline::from_millis));
            drop(answered.await.unwrap());
            assert_eq!(now(), shows, "{seen:?}");
        }
        drop(first);
        for store in stores {
            store.shutdown().unwrap();
        }
    });
}

#[test]
fn an_archive_keeps_what_the_moments_to_be_kept_need() {
    SimRuntime::with_seed(17).block_on(async {
        let day = 24 * 60 * 60 * 1_000;
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("archive");
        let archive = Archive::new(dir.clone());
        let trim = Trim::of(archive.clone());
        let posts = Posts::default();
        let stores = trailing(&root, &posts, &[1], 1 << 20);
        // Before any file was put, and long after.
        let soon = SystemTime::UNIX_EPOCH;
        let later = soon + Duration::from_secs(1 << 34);
        let nothing = trim.before(Deadline::from_millis(day), later).unwrap();
        assert_eq!(nothing, Trimmed::default(), "nothing there");
        at(1_000);
        stores[0].found([(id(1), peer(1))]).unwrap();
        for each in 1..=4 {
            at(each * day);
            put(&stores, ShardId::FIRST, "k", &each.to_string()).await;
            assert_eq!(round(&stores, &archive, each * day).await, 2, "{each}");
            assert_eq!(round(&stores, &archive, each * day + 5_000).await, 0);
            for shard in [ShardId::META, ShardId::FIRST] {
                assert!(checks(&archive, shard).len() < 2);
            }
        }
        let held = |millis: u64| {
            let backup = archive.rewind(Deadline::from_millis(millis), BARE).unwrap();
            value(&backup, ShardId::FIRST, "k")
        };
        let folder = |name: &str| files(&dir.join(name));
        let (pages, chunks) = (folder("log"), folder("chunk"));

        // Of the second day on: the first day's bases and entries go.
        let kept = Deadline::from_millis(3 * day - 1);
        let first = trim.before(kept, soon).unwrap();
        assert_eq!((first.bases, first.chunks), (2, 0), "chunks may be new");
        assert!(first.pages > 0);
        assert_eq!(folder("log"), pages - first.pages);
        assert_eq!(folder("chunk"), chunks);
        assert_eq!(folder("check/0000000000000001"), 2, "of the last two");
        assert_eq!(
            archive.since(ShardId::FIRST).unwrap(),
            Some(Deadline::from_millis(2 * day))
        );
        let second = trim.before(kept, later).unwrap();
        assert_eq!((second.bases, second.pages), (0, 0), "gone before");
        assert!(second.chunks > 0, "the first bases' own");
        assert_eq!(folder("chunk"), chunks - second.chunks);
        for (millis, value) in [
            (2 * day, b"2"),
            (3 * day - 1, b"2"),
            (3 * day, b"3"),
            (4 * day + 1, b"4"),
        ] {
            assert_eq!(held(millis).as_deref(), Some(&value[..]));
        }
        assert!(matches!(
            archive.rewind(Deadline::from_millis(2 * day - 1), BARE),
            Err(Broken::Unplayable(Unplayable::Early))
        ));

        // The last base stays however old it is.
        let last = trim.before(Deadline::from_millis(90 * day), later).unwrap();
        assert_eq!(last.bases, 4);
        assert_eq!(held(4 * day + 1).as_deref(), Some(&b"4"[..]));
        assert_eq!(checks(&archive, ShardId::FIRST), []);
        for store in stores {
            store.shutdown().unwrap();
        }
    });
}

//= docs/install.md#which-versions-go-together
//# A node refuses a directory, a backup or an archive that another version
//# wrote, unless the two go together in this way.
#[test]
fn an_archive_of_another_release_is_refused() {
    let root = tempfile::tempdir().unwrap();
    let archive = Archive::new(root.path().join("archive"));
    archive.check().unwrap();
    archive.claim().unwrap();
    archive.check().unwrap();
    let (other, unnamed) = (root.path().join("other"), root.path().join("unnamed"));
    std::fs::create_dir_all(other.join("release/7.7.0")).unwrap();
    std::fs::create_dir_all(unnamed.join("log")).unwrap();
    for (foreign, can_be_read) in [(other, true), (unnamed, false)] {
        let foreign = Archive::new(foreign);
        for told in [foreign.check(), foreign.claim()] {
            assert!(matches!(told, Err(Broken::Release(_))), "{told:?}");
            let told = told.unwrap_err().to_string();
            assert_eq!(told.contains("`oleaph program`"), can_be_read, "{told}");
        }
    }
}

#[test]
fn a_damaged_archive_is_refused() {
    SimRuntime::with_seed(13).block_on(async {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("archive");
        let archive = Archive::new(dir.clone());
        let posts = Posts::default();
        let stores = trailing(&root, &posts, &[1], 1 << 20);
        at(1_000);
        stores[0].found([(id(1), peer(1))]).unwrap();
        // Chunks that do not change.
        put(&stores, ShardId::FIRST, "large", &"v".repeat(4 << 20)).await;
        for millis in [2_000, 3_000] {
            let _bases = round(&stores, &archive, millis).await;
        }
        let to = Deadline::from_millis(2_500);
        assert!(archive.rewind(to, BARE).is_ok());
        for folder in ["log", "chunk"] {
            for file in std::fs::read_dir(dir.join(folder)).unwrap() {
                let path = file.unwrap().path();
                let bytes = std::fs::read(&path).unwrap();
                let mut flipped = bytes.clone();
                *flipped.last_mut().unwrap() ^= 1;
                std::fs::write(&path, flipped).unwrap();
                assert!(
                    matches!(archive.rewind(to, BARE), Err(Broken::Damaged { .. })),
                    "{}",
                    path.display()
                );
                std::fs::write(&path, bytes).unwrap();
            }
        }
        let _bases = round(&stores, &archive, 4_000).await;
        let pages = std::fs::read_dir(dir.join("log")).unwrap();
        let last = pages.map(|page| page.unwrap().path()).max().unwrap();
        std::fs::write(last, "damaged").unwrap();
        assert!(
            archive.rewind(to, BARE).is_ok(),
            "none past the moment is read"
        );
        std::fs::remove_dir_all(dir.join("chunk")).unwrap();
        let Err(Broken::Missing(place)) = archive.rewind(to, BARE) else {
            panic!("missing");
        };
        assert!(place.contains("chunk"), "{place}");

        // A base does not put again what the last one named.
        let later = 5_000 + 24 * 60 * 60 * 1_000;
        assert_eq!(round(&stores, &archive, later).await, 2);
        assert!(matches!(
            archive.rewind(Deadline::from_millis(later), BARE),
            Err(Broken::Missing(_))
        ));
        let [Verdict::Unsound(reason)] = &*checks(&archive, ShardId::FIRST) else {
            panic!("its chunks are missing");
        };
        assert!(reason.contains("chunk"), "{reason}");

        // As if a trim removed the earlier base after its name was read.
        std::fs::remove_dir_all(dir.join("check")).unwrap();
        let folder = dir.join("base").join(format!("{:016x}", 1));
        let bases = std::fs::read_dir(&folder).unwrap();
        let first = bases.map(|base| base.unwrap().path()).min().unwrap();
        std::fs::remove_file(&first).unwrap();
        std::os::unix::fs::symlink("nowhere", &first).unwrap();
        assert_eq!(checks(&archive, ShardId::FIRST), []);
        for store in stores {
            store.shutdown().unwrap();
        }
    });
}

#[test]
fn an_archive_of_another_log_is_refused() {
    SimRuntime::with_seed(14).block_on(async {
        let root = tempfile::tempdir().unwrap();
        let archive = Archive::new(root.path().join("archive"));
        let mut refused = Vec::new();
        // The second cluster's log is shorter at first, then of other terms.
        for writes in [9, 0, 30] {
            let own = tempfile::tempdir().unwrap();
            let posts = Posts::default();
            let mut stores = trailing(&own, &posts, &[1], 1 << 20);
            at(1_000);
            stores[0].found([(id(1), peer(1))]).unwrap();
            let _index = leader(&stores, ShardId::META).await;
            if writes == 30 {
                // Elected again, it leads in a later term.
                let store = stores.remove(0);
                store.shutdown().unwrap();
                stores = trailing(&own, &posts, &[1], 1 << 20);
            }
            for each in 0..writes {
                put(&stores, ShardId::FIRST, "k", &each.to_string()).await;
            }
            let led = leader(&stores, ShardId::FIRST).await;
            let sent = archive.round(id(1), &[led], || Deadline::from_millis(2_000));
            refused.push(matches!(sent, Err(Broken::Foreign(ShardId::FIRST))));
            for store in stores {
                store.shutdown().unwrap();
            }
        }
        assert_eq!(refused, [false, true, true]);
    });
}
