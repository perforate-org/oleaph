use std::fs;

use oleaph_shard::{Epoch, FieldedShard, Shard, ShardId, ShardState, Split};
use oleaph_storage::{
    Command, End, Fielded, Gathers as _, Housing as _, KvState, SpaceId, Span, Version, WriteBatch,
};

use super::Parted;
use crate::replica::terms::Terms;

/// The shard 7 of the keys 0 to 999.
fn whole() -> FieldedShard {
    let all = Span::new("", End::Unbounded).unwrap();
    let shard = Shard::new(SpaceId::DEFAULT, ShardId::new(7), all, Epoch::ZERO);
    let mut kv = KvState::default();
    let batch = (0..1000).fold(WriteBatch::new(), |batch, key| {
        batch.put(format!("{key:03}"), vec![b'v'; 100])
    });
    let _applied = kv.apply(Version::new(1), Command::Kv(batch)).unwrap();
    ShardState::new(shard, kv).into_medium()
}

/// What a split at 500 hands on of `whole`.
fn right(whole: &mut FieldedShard) -> Parted {
    let split = Split::new("500", ShardId::new(8), Epoch::ZERO);
    let (_halves, right) = whole.split(&split, Fielded::default()).unwrap().unwrap();
    Parted::new(right, Terms::first())
}

#[test]
fn a_start_is_kept_wherever_its_keys_were() {
    let (from, to) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut filed = whole();
    filed.house(from.path()).unwrap();
    while let Some(gathering) = filed.gathering() {
        filed.install(&gathering.write().unwrap()).unwrap();
    }
    for (name, mut whole) in [("memory", whole()), ("files", filed)] {
        let dir = to.path().join(name);
        let start = right(&mut whole);
        let mut rest = Vec::new();
        let kept = start.keep(&dir, &mut rest).unwrap();
        assert_eq!(kept, start, "{name}");
        // The keys are none of the other shard's any more.
        for file in fs::read_dir(from.path()).unwrap() {
            fs::remove_file(file.unwrap().path()).unwrap();
        }
        assert_eq!(Parted::open(&dir, &rest).unwrap(), start, "{name}");
        rest.push(0);
        assert!(Parted::open(&dir, &rest).is_err(), "{name}: more than that");
        let _more = rest.pop();
        for file in fs::read_dir(&dir).unwrap() {
            fs::remove_file(file.unwrap().path()).unwrap();
        }
        assert!(Parted::open(&dir, &rest).is_err(), "{name}: no files");
    }
}
