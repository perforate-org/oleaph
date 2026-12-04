//! A snapshot sent by its chunks, so that a replica fetches only the
//! chunks it lacks, each in a request of its own.
//!
//! ```text
//! manifest = meta | chunks u32 | (hash [32] | length u64)*
//! chunk    = meta | index u32 | bytes(part)
//! ```
//!
//! A snapshot holds its state in chunks, as `ShardState::chunks` cuts it:
//! a key range that did not change keeps its chunk from one snapshot to the
//! next. The leader first sends the snapshot's manifest, the hash and
//! length of each chunk. The receiver takes what it can from the snapshot
//! it holds, a chunk for each hash it already has, and answers with the
//! chunks it lacks; the leader sends those, in order, and the receiver
//! hands the snapshot over once the last is in. A manifest starts a new
//! snapshot; a chunk that the manifest being assembled did not ask for, or
//! whose hash is not the one named, is [stray](Received::Stray) or
//! [damaged](Received::Damaged), and the leader starts over.

use std::collections::HashMap;
use std::io;
use std::mem;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_shard::ShardCheckpoint;

use crate::codec::{meta, put_meta};
use crate::snapshot::{Snapshot, SnapshotBytes, SnapshotData};
use crate::types::{SnapshotMeta, Vote};

/// Derives the hash of a snapshot chunk: its bytes name it, so a replica
/// that holds the bytes need not fetch them.
const CHUNK_CONTEXT: &str = "oleaph 2026-12 raft snapshot chunk";

/// The hash of a chunk.
type Hash = [u8; 32];

fn hash(chunk: &[u8]) -> Hash {
    *blake3::Hasher::new_derive_key(CHUNK_CONTEXT)
        .update(chunk)
        .finalize()
        .as_bytes()
}

/// What a snapshot is made of: the hash and length of each of its chunks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotManifest {
    meta: SnapshotMeta,
    chunks: Vec<(Hash, u64)>,
}

impl SnapshotManifest {
    /// How long the whole snapshot's chunks are.
    #[must_use]
    pub fn total(&self) -> u64 {
        self.chunks
            .iter()
            .fold(0, |total, (_, length)| total.saturating_add(*length))
    }

    /// Appends the manifest as it goes over the wire.
    pub(crate) fn put(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_meta(out, &self.meta);
        let count = u32::try_from(self.chunks.len()).map_err(io::Error::other)?;
        out.extend_from_slice(&count.to_le_bytes());
        for (hash, length) in &self.chunks {
            out.extend_from_slice(hash);
            out.extend_from_slice(&length.to_le_bytes());
        }
        Ok(())
    }

    /// Reads a manifest written by [`SnapshotManifest::put`].
    pub(crate) fn read(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let meta = meta(reader)?;
        let count = reader.read::<u32>()?;
        let chunks = (0..count)
            .map(|_| Ok((reader.read()?, reader.read()?)))
            .collect::<Result<_, DecodeError>>()?;
        Ok(Self { meta, chunks })
    }
}

/// One chunk of a snapshot, as the leader sends it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotChunk {
    meta: SnapshotMeta,
    index: u32,
    part: Vec<u8>,
}

impl SnapshotChunk {
    /// Appends the chunk as it goes over the wire.
    pub(crate) fn put(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_meta(out, &self.meta);
        out.extend_from_slice(&self.index.to_le_bytes());
        put_bytes(out, &self.part)
    }

    /// Reads a chunk written by [`SnapshotChunk::put`].
    pub(crate) fn read(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            meta: meta(reader)?,
            index: reader.read()?,
            part: reader.bytes()?.to_vec(),
        })
    }
}

/// A snapshot as the leader sends it: its manifest, and its chunks to
/// send by index.
#[derive(Debug)]
pub(crate) struct Outgoing<'a> {
    manifest: SnapshotManifest,
    chunks: Source<'a>,
}

/// Where the chunks of a snapshot being sent come from.
#[derive(Debug)]
enum Source<'a> {
    /// Its encoded bytes, each chunk a part of them.
    Encoded(Vec<&'a [u8]>),
    /// A checkpoint of the sender's pages, each chunk cut again after the
    /// last key of the chunk before it: `None` for the head and the first
    /// chunk of keys, which follows the head.
    Checkpoint {
        checkpoint: &'a ShardCheckpoint,
        after: Vec<Option<Vec<u8>>>,
    },
}

impl<'a> Outgoing<'a> {
    /// `snapshot`, cut into its chunks. A checkpoint is read once, to
    /// name its chunks, and each chunk again as it is sent.
    ///
    /// # Errors
    ///
    /// When the snapshot does not decode or its pages cannot be read, or
    /// it holds more chunks than a manifest counts.
    pub(crate) fn of(snapshot: &'a Snapshot) -> io::Result<Self> {
        let meta = snapshot.meta.clone();
        let mut named = Vec::new();
        let mut name = |chunk: &[u8]| {
            named.push((hash(chunk), u64::try_from(chunk.len()).unwrap_or(u64::MAX)));
        };
        let chunks = match &snapshot.snapshot {
            SnapshotData::Encoded(bytes) => {
                let (held, chunks) = bytes.chunks().map_err(io::Error::other)?;
                if held != meta {
                    return Err(io::Error::other(DecodeError::Invalid));
                }
                for chunk in &chunks {
                    name(chunk);
                }
                Source::Encoded(chunks)
            }
            SnapshotData::Checkpoint(checkpoint) => {
                let mut after = Vec::new();
                let mut last = None;
                for chunk in checkpoint.chunks_after(None) {
                    let (chunk, key) = chunk?;
                    name(&chunk);
                    after.push(mem::replace(&mut last, key));
                }
                Source::Checkpoint { checkpoint, after }
            }
        };
        if u32::try_from(named.len()).is_err() {
            return Err(io::Error::other(DecodeError::Invalid));
        }
        Ok(Self {
            manifest: SnapshotManifest {
                meta,
                chunks: named,
            },
            chunks,
        })
    }

    /// The manifest.
    pub(crate) const fn manifest(&self) -> &SnapshotManifest {
        &self.manifest
    }

    /// Chunk `index`, if the snapshot has one.
    ///
    /// # Errors
    ///
    /// When the checkpoint's pages cannot be read.
    pub(crate) fn chunk(&self, index: u32) -> io::Result<Option<SnapshotChunk>> {
        let Ok(at) = usize::try_from(index) else {
            return Ok(None);
        };
        let part = match &self.chunks {
            Source::Encoded(chunks) => chunks.get(at).map(|part| part.to_vec()),
            Source::Checkpoint { checkpoint, after } => match after.get(at) {
                Some(None) => checkpoint.chunks_after(None).nth(at).transpose()?,
                Some(Some(after)) => checkpoint.chunks_after(Some(after)).next().transpose()?,
                None => None,
            }
            .map(|(chunk, _)| chunk),
        };
        Ok(part.map(|part| SnapshotChunk {
            meta: self.manifest.meta.clone(),
            index,
            part,
        }))
    }
}

/// What a manifest or a chunk did to the snapshot being assembled.
#[derive(Debug)]
#[must_use]
pub(crate) enum Received {
    /// A chunk that continues no snapshot being assembled: dropped.
    Stray,
    /// A chunk whose bytes are not the ones its manifest names, or chunks
    /// that do not encode as one snapshot: dropped, with everything
    /// before it.
    Damaged,
    /// The chunks of a new manifest that are still to come, by index, in
    /// order.
    Lacks(Vec<u32>),
    /// A chunk was kept; more are to come.
    Part,
    /// The last chunk is in: the whole snapshot.
    Whole(Snapshot),
}

/// The snapshot a replica is receiving, chunk by chunk.
#[derive(Debug, Default)]
pub(crate) struct Assembly {
    partial: Option<Partial>,
}

/// A snapshot whose manifest is in.
#[derive(Debug)]
struct Partial {
    vote: Vote,
    manifest: SnapshotManifest,
    /// Each chunk, once it is in.
    parts: Vec<Option<Vec<u8>>>,
}

impl Partial {
    /// The chunks still to come, by index.
    fn lacks(&self) -> Vec<u32> {
        (0..)
            .zip(&self.parts)
            .filter_map(|(index, part)| part.is_none().then_some(index))
            .collect()
    }

    /// The whole snapshot, if every chunk is in.
    fn whole(self) -> Received {
        let Some(parts) = self.parts.into_iter().collect::<Option<Vec<_>>>() else {
            return Received::Damaged;
        };
        let meta = self.manifest.meta;
        SnapshotBytes::of_chunks(&meta, &parts).map_or(Received::Damaged, |snapshot| {
            Received::Whole(Snapshot {
                meta,
                snapshot: snapshot.into(),
            })
        })
    }
}

impl Assembly {
    /// Starts assembling the snapshot `manifest` names, from the leader of
    /// `vote`, with each chunk of `held` that it names: whatever was being
    /// assembled is dropped.
    pub(crate) fn begin<'h>(
        &mut self,
        vote: Vote,
        manifest: SnapshotManifest,
        held: impl IntoIterator<Item = &'h [u8]>,
    ) -> Received {
        let held: HashMap<Hash, &[u8]> =
            held.into_iter().map(|chunk| (hash(chunk), chunk)).collect();
        let parts = manifest
            .chunks
            .iter()
            .map(|(hash, _)| held.get(hash).map(|chunk| chunk.to_vec()))
            .collect();
        let partial = Partial {
            vote,
            manifest,
            parts,
        };
        let lacks = partial.lacks();
        if lacks.is_empty() {
            self.partial = None;
            return partial.whole();
        }
        self.partial = Some(partial);
        Received::Lacks(lacks)
    }

    /// Adds `chunk`, from the leader of `vote`.
    pub(crate) fn add(&mut self, vote: Vote, chunk: SnapshotChunk) -> Received {
        let Some(partial) = self
            .partial
            .as_mut()
            .filter(|partial| partial.vote == vote && partial.manifest.meta == chunk.meta)
        else {
            return Received::Stray;
        };
        let Ok(index) = usize::try_from(chunk.index) else {
            return Received::Stray;
        };
        let (Some(slot), Some((named, _))) = (
            partial.parts.get_mut(index),
            partial.manifest.chunks.get(index),
        ) else {
            return Received::Stray;
        };
        if slot.is_some() {
            return Received::Stray;
        }
        if hash(&chunk.part) != *named {
            self.partial = None;
            return Received::Damaged;
        }
        *slot = Some(chunk.part);
        if partial.parts.iter().any(Option::is_none) {
            return Received::Part;
        }
        self.partial.take().map_or(Received::Stray, Partial::whole)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::Reader;
    use oleaph_shard::{ShardState, ShardStateOn, Taken};
    use oleaph_storage::{AnyMedium, Command, Paged, Pages, Tree, Version, WriteBatch};
    use parking_lot::Mutex;
    use proptest::prelude::*;

    use super::{Assembly, Outgoing, Received, SnapshotChunk, SnapshotManifest};
    use crate::codec::put_meta;
    use crate::snapshot::{Snapshot, SnapshotBytes, SnapshotData};
    use crate::types::testing::membership;
    use crate::types::{LeaderId, LogId, NodeId, SnapshotMeta, StoredMembership, Vote};

    fn meta(index: u64) -> SnapshotMeta {
        let log_id = LogId::new(
            LeaderId {
                term: 1,
                node_id: NodeId::new(1),
            },
            index,
        );
        SnapshotMeta {
            last_log_id: Some(log_id),
            last_membership: StoredMembership::new(Some(log_id), membership(&[1, 2], &[])),
        }
    }

    /// A snapshot at `index` of `keys` keys of 1 KiB each, then `rewrites`
    /// of the first keys.
    fn snapshot(keys: u32, rewrites: u32, index: u64) -> Snapshot {
        let mut state = ShardState::default();
        let mut batch = WriteBatch::new();
        for key in 0..keys {
            batch = batch.put(key.to_be_bytes(), [7; 1024]);
        }
        let _committed = state.apply(Version::new(1), Command::Kv(batch));
        for key in 0..rewrites {
            let rewrite = WriteBatch::new().put(key.to_be_bytes(), [9; 1024]);
            let _rewritten = state.apply(Version::new(2 + u64::from(key)), Command::Kv(rewrite));
        }
        let meta = meta(index);
        let snapshot = SnapshotBytes::encode(&meta, &state).unwrap().into();
        Snapshot { meta, snapshot }
    }

    fn vote() -> Vote {
        Vote::new_committed(2, NodeId::new(1))
    }

    /// What `received` says, as a word.
    const fn word(received: &Received) -> &'static str {
        match received {
            Received::Stray => "stray",
            Received::Damaged => "damaged",
            Received::Lacks(_) => "lacks",
            Received::Part => "part",
            Received::Whole(_) => "whole",
        }
    }

    /// Sends `snapshot` to `assembly`, which holds `held`, and returns the
    /// chunks it lacked and what the last step did.
    fn send(assembly: &mut Assembly, snapshot: &Snapshot, held: &Snapshot) -> (Vec<u32>, Received) {
        let outgoing = Outgoing::of(snapshot).unwrap();
        let chunks = held.snapshot.chunks().unwrap();
        let begun = assembly.begin(
            vote(),
            outgoing.manifest().clone(),
            chunks.iter().map(AsRef::as_ref),
        );
        let Received::Lacks(lacks) = begun else {
            return (Vec::new(), begun);
        };
        let mut last = Received::Stray;
        for &index in &lacks {
            last = assembly.add(vote(), outgoing.chunk(index).unwrap().unwrap());
        }
        (lacks, last)
    }

    fn is_whole(received: &Received, snapshot: &Snapshot) -> bool {
        let bytes = |data: &SnapshotData| match data {
            SnapshotData::Encoded(bytes) => Some(bytes.clone()),
            SnapshotData::Checkpoint(_) => None,
        };
        matches!(received, Received::Whole(whole) if whole.meta == snapshot.meta && bytes(&whole.snapshot) == bytes(&snapshot.snapshot))
    }

    /// A replica's state with its keys in pages.
    struct InPages(ShardStateOn<AnyMedium>);

    impl AsMut<ShardStateOn<AnyMedium>> for InPages {
        fn as_mut(&mut self) -> &mut ShardStateOn<AnyMedium> {
            &mut self.0
        }
    }

    /// A snapshot taken as a checkpoint of pages sends the chunks the same
    /// state sends encoded, and they put it back together.
    #[test]
    fn a_checkpoint_sends_the_chunks_its_state_encodes() {
        let dir = tempfile::tempdir().unwrap();
        let tree = Tree::open(Pages::open(dir.path()).unwrap()).unwrap();
        let encoded = snapshot(6000, 2, 7);
        let SnapshotData::Encoded(bytes) = &encoded.snapshot else {
            panic!("encoded");
        };
        let (meta, kept, _) = ShardStateOn::open(
            AnyMedium::Paged(Paged::new(tree)),
            bytes.decode().unwrap(),
            crate::codec::meta,
            |_, _| false,
        )
        .unwrap();
        let lock = Mutex::new(InPages(kept));
        let (taken, data) = ShardStateOn::cut(
            || lock.lock(),
            |_| {
                let mut head = Vec::new();
                put_meta(&mut head, &meta);
                (meta.clone(), head)
            },
        )
        .unwrap();
        let Taken::Checkpoint(checkpoint) = data else {
            panic!("a checkpoint");
        };
        let _later = lock
            .lock()
            .0
            .apply(
                Version::new(99),
                Command::Kv(WriteBatch::new().put("late", "1")),
            )
            .unwrap();
        let paged = Snapshot {
            meta: taken,
            snapshot: SnapshotData::Checkpoint(checkpoint),
        };
        let from_pages = Outgoing::of(&paged).unwrap();
        let from_bytes = Outgoing::of(&encoded).unwrap();
        assert_eq!(from_pages.manifest(), from_bytes.manifest(), "the manifest");
        assert!(from_pages.manifest().chunks.len() > 2, "several chunks");
        for index in 0..=u32::try_from(from_bytes.manifest().chunks.len()).unwrap() {
            assert_eq!(
                from_pages.chunk(index).unwrap(),
                from_bytes.chunk(index).unwrap(),
                "chunk {index}"
            );
        }
        let mut assembly = Assembly::default();
        let (_, whole) = send(&mut assembly, &paged, &encoded);
        assert!(is_whole(&whole, &encoded), "{}", word(&whole));
    }

    #[test]
    fn a_snapshot_whose_meta_differs_from_its_bytes_is_not_sent() {
        let held = snapshot(10, 0, 5);
        let relabelled = Snapshot {
            meta: meta(9),
            snapshot: held.snapshot.clone(),
        };
        assert!(Outgoing::of(&held).is_ok());
        assert!(Outgoing::of(&relabelled).is_err());
    }

    #[test]
    fn a_replica_fetches_only_the_chunks_it_lacks() {
        let old = snapshot(8000, 0, 5);
        let new = snapshot(8000, 3, 9);
        let count = Outgoing::of(&new).unwrap().manifest().chunks.len();
        assert!(count > 3, "{count} chunks");
        let mut assembly = Assembly::default();
        let (lacks, last) = send(&mut assembly, &new, &old);
        assert!(is_whole(&last, &new), "whole: {}", word(&last));
        assert!(lacks.contains(&0), "the head changed");
        assert!(
            lacks.len() <= 3,
            "the head and the chunk rewritten: {lacks:?}"
        );
        let empty = Snapshot {
            meta: meta(1),
            snapshot: SnapshotBytes::encode(&meta(1), &ShardState::default())
                .unwrap()
                .into(),
        };
        let (all, whole) = send(&mut assembly, &new, &empty);
        assert_eq!(all.len(), count, "a replica that holds nothing lacks all");
        assert!(is_whole(&whole, &new), "whole again");
        let (none, same) = send(&mut assembly, &new, &new);
        assert!(none.is_empty(), "a replica that holds it lacks none");
        assert!(is_whole(&same, &new), "whole at once");
    }

    #[test]
    fn chunks_that_continue_nothing_are_stray_and_wrong_ones_damaged() {
        let old = snapshot(2000, 0, 5);
        let new = snapshot(2000, 1, 9);
        let outgoing = Outgoing::of(&new).unwrap();
        let mut assembly = Assembly::default();
        let first = outgoing.chunk(0).unwrap().unwrap();
        assert_eq!(
            word(&assembly.add(vote(), first.clone())),
            "stray",
            "no manifest"
        );
        let held = old.snapshot.chunks().unwrap();
        let begun = assembly.begin(
            vote(),
            outgoing.manifest().clone(),
            held.iter().map(AsRef::as_ref),
        );
        let Received::Lacks(lacks) = begun else {
            panic!("lacks some: {}", word(&begun));
        };
        assert!(lacks.len() >= 2, "{lacks:?}");
        let other = Vote::new_committed(3, NodeId::new(2));
        assert_eq!(
            word(&assembly.add(other, first.clone())),
            "stray",
            "other leader"
        );
        let mut later = first.clone();
        later.meta = meta(10);
        assert_eq!(
            word(&assembly.add(vote(), later)),
            "stray",
            "other snapshot"
        );
        let mut past = first.clone();
        past.index = u32::MAX;
        assert_eq!(word(&assembly.add(vote(), past)), "stray", "past the end");
        assert_eq!(word(&assembly.add(vote(), first.clone())), "part", "kept");
        assert_eq!(word(&assembly.add(vote(), first)), "stray", "again");
        let mut flipped = outgoing.chunk(lacks[1]).unwrap().unwrap();
        flipped.part[0] ^= 1;
        assert_eq!(word(&assembly.add(vote(), flipped)), "damaged", "flipped");
        assert_eq!(
            word(&assembly.add(vote(), outgoing.chunk(lacks[1]).unwrap().unwrap())),
            "stray",
            "dropped with it"
        );
    }

    proptest! {
        #[test]
        fn manifests_and_chunks_roundtrip_and_every_cut_is_rejected(
            keys in 0_u32..300,
            cut in any::<prop::sample::Index>(),
        ) {
            let snapshot = snapshot(keys, 0, 4);
            let outgoing = Outgoing::of(&snapshot).unwrap();
            let mut encoded = Vec::new();
            outgoing.manifest().put(&mut encoded).unwrap();
            let mut reader = Reader::new(&encoded);
            prop_assert_eq!(&SnapshotManifest::read(&mut reader).unwrap(), outgoing.manifest());
            prop_assert_eq!(reader.finish(), Ok(()));
            let len = cut.index(encoded.len());
            prop_assert!(SnapshotManifest::read(&mut Reader::new(&encoded[..len])).is_err());
            let chunk = outgoing.chunk(0).unwrap().unwrap();
            let mut put = Vec::new();
            chunk.put(&mut put).unwrap();
            let mut read = Reader::new(&put);
            prop_assert_eq!(SnapshotChunk::read(&mut read).unwrap(), chunk);
            prop_assert_eq!(read.finish(), Ok(()));
            let short = cut.index(put.len());
            prop_assert!(SnapshotChunk::read(&mut Reader::new(&put[..short])).is_err());
        }
    }
}
