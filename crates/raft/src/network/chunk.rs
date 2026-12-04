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
use std::ops::Range;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_shard::ShardCheckpoint;

use crate::codec::{meta, put_meta};
use crate::error::Result;
use crate::snapshot::{Snapshot, SnapshotBytes, SnapshotData, unsent};
use crate::types::{SnapshotMeta, Vote};

use self::staging::Staging;

pub(crate) mod staging;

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

/// A snapshot by its chunks: its manifest, and its chunks by index. The
/// leader sends one so; a replica takes the chunks a snapshot it is sent
/// shares with its own from its own so.
#[derive(Debug)]
pub(crate) struct Outgoing {
    manifest: SnapshotManifest,
    chunks: Source,
}

/// Where the chunks of a snapshot come from.
#[derive(Debug)]
enum Source {
    /// Its encoded bytes, each chunk a range of them.
    Encoded {
        bytes: SnapshotBytes,
        at: Vec<Range<usize>>,
    },
    /// A checkpoint of pages, each chunk cut again after the last key of
    /// the chunk before it: `None` for the head and the first chunk of
    /// keys, which follows the head.
    Checkpoint {
        checkpoint: Box<ShardCheckpoint>,
        after: Vec<Option<Vec<u8>>>,
    },
}

impl Outgoing {
    /// `snapshot`, cut into its chunks. A checkpoint is read once, to
    /// name its chunks, and each chunk again as it is taken.
    ///
    /// # Errors
    ///
    /// When the snapshot does not decode or its pages cannot be read, or
    /// it holds more chunks than a manifest counts, or it was put in new
    /// pages to be installed.
    pub(crate) fn of(snapshot: &Snapshot) -> io::Result<Self> {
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
                let start = bytes.as_slice().as_ptr().addr();
                let mut at = Vec::new();
                for chunk in &chunks {
                    name(chunk);
                    let from = chunk.as_ptr().addr().saturating_sub(start);
                    at.push(from..from.saturating_add(chunk.len()));
                }
                Source::Encoded {
                    bytes: bytes.clone(),
                    at,
                }
            }
            SnapshotData::Checkpoint(checkpoint) => {
                let mut after = Vec::new();
                let mut last = None;
                for chunk in checkpoint.chunks_after(None) {
                    let (chunk, key) = chunk?;
                    name(&chunk);
                    after.push(mem::replace(&mut last, key));
                }
                Source::Checkpoint {
                    checkpoint: checkpoint.clone(),
                    after,
                }
            }
            SnapshotData::Staged(_) => return Err(unsent()),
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

    /// The snapshot whole, as it was before it was cut.
    fn whole(&self) -> Snapshot {
        let snapshot = match &self.chunks {
            Source::Encoded { bytes, .. } => SnapshotData::Encoded(bytes.clone()),
            Source::Checkpoint { checkpoint, .. } => SnapshotData::Checkpoint(checkpoint.clone()),
        };
        Snapshot {
            meta: self.manifest.meta.clone(),
            snapshot,
        }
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
        Ok(self.part(at)?.map(|part| SnapshotChunk {
            meta: self.manifest.meta.clone(),
            index,
            part,
        }))
    }

    /// The bytes of chunk `index`, if the snapshot has one.
    fn part(&self, index: usize) -> io::Result<Option<Vec<u8>>> {
        Ok(match &self.chunks {
            Source::Encoded { bytes, at } => at
                .get(index)
                .and_then(|range| bytes.as_slice().get(range.clone()))
                .map(<[u8]>::to_vec),
            Source::Checkpoint { checkpoint, after } => match after.get(index) {
                Some(None) => checkpoint.chunks_after(None).nth(index).transpose()?,
                Some(Some(after)) => checkpoint.chunks_after(Some(after)).next().transpose()?,
                None => None,
            }
            .map(|(chunk, _)| chunk),
        })
    }
}

/// What a manifest or a chunk did to the snapshot being assembled.
#[derive(Debug)]
#[must_use]
pub(crate) enum Received {
    /// A chunk that continues no snapshot being assembled: dropped.
    Stray,
    /// A chunk whose bytes are not the ones its manifest names, or chunks
    /// that do not put a snapshot together, or the pages they go in
    /// failed: dropped, with everything before it.
    Damaged,
    /// The chunks of a new manifest that are still to come, by index, in
    /// order.
    Lacks(Vec<u32>),
    /// A chunk was kept; more are to come.
    Part,
    /// The last chunk is in: the whole snapshot.
    Whole(Snapshot),
}

/// Where a snapshot being assembled goes.
#[derive(Debug)]
pub(crate) enum Sink {
    /// Into memory: each chunk is kept until the last is in, and the
    /// whole is encoded.
    Memory,
    /// Into new pages: each chunk goes in once those before it are.
    Pages(Box<Staging>),
}

/// The snapshot a replica is receiving, chunk by chunk.
#[derive(Debug, Default)]
pub(crate) struct Assembly {
    partial: Option<Partial>,
}

/// One chunk of a snapshot being assembled.
#[derive(Debug)]
enum Part {
    /// Still to come.
    Lacking,
    /// The replica's own snapshot holds it, as its chunk of this index.
    Held(usize),
    /// In, and kept until it goes in the pages.
    In(Vec<u8>),
    /// In the pages.
    Put,
}

/// A snapshot whose manifest is in.
#[derive(Debug)]
struct Partial {
    vote: Vote,
    manifest: SnapshotManifest,
    /// The replica's own snapshot, by its chunks.
    held: Option<Outgoing>,
    parts: Vec<Part>,
    sink: Sink,
    /// The first chunk not in the pages yet.
    next: usize,
}

impl Partial {
    /// The chunks still to come, by index.
    fn lacks(&self) -> Vec<u32> {
        (0..)
            .zip(&self.parts)
            .filter_map(|(index, part)| matches!(part, Part::Lacking).then_some(index))
            .collect()
    }

    /// The bytes of the replica's own chunk `index`.
    fn own(&self, index: usize) -> io::Result<Vec<u8>> {
        self.held
            .as_ref()
            .map(|held| held.part(index))
            .transpose()?
            .flatten()
            .ok_or_else(|| io::Error::other(DecodeError::Truncated))
    }

    /// Reads the chunks its own snapshot holds into it.
    fn read_own(&mut self) -> io::Result<()> {
        let held: Vec<(usize, usize)> = self
            .parts
            .iter()
            .enumerate()
            .filter_map(|(index, part)| match part {
                Part::Held(own) => Some((index, *own)),
                Part::Lacking | Part::In(_) | Part::Put => None,
            })
            .collect();
        for (index, own) in held {
            let bytes = self.own(own)?;
            if let Some(part) = self.parts.get_mut(index) {
                *part = Part::In(bytes);
            }
        }
        Ok(())
    }

    /// Takes what it can as far as it can: in memory, the chunks its own
    /// snapshot holds; into pages, each chunk in order up to the first
    /// still to come.
    fn settle(&mut self) -> Result<()> {
        if matches!(self.sink, Sink::Memory) {
            return Ok(self.read_own()?);
        }
        while let Some(part) = self.parts.get_mut(self.next) {
            let bytes = match mem::replace(part, Part::Put) {
                Part::Held(own) => Some(self.own(own)?),
                Part::In(bytes) => Some(bytes),
                Part::Put => None,
                lacking @ Part::Lacking => {
                    *part = lacking;
                    return Ok(());
                }
            };
            if let (Some(bytes), Sink::Pages(staging)) = (bytes, &mut self.sink) {
                staging.take(&bytes)?;
            }
            self.next = self.next.saturating_add(1);
        }
        Ok(())
    }

    /// The whole snapshot, once every chunk is in.
    fn whole(self) -> Received {
        let meta = self.manifest.meta;
        let snapshot = match self.sink {
            Sink::Memory => {
                let parts: Option<Vec<Vec<u8>>> = self
                    .parts
                    .into_iter()
                    .map(|part| match part {
                        Part::In(bytes) => Some(bytes),
                        Part::Lacking | Part::Held(_) | Part::Put => None,
                    })
                    .collect();
                parts
                    .and_then(|parts| SnapshotBytes::of_chunks(&meta, &parts).ok())
                    .map(SnapshotData::from)
            }
            Sink::Pages(staging) => staging.finish().ok().map(SnapshotData::Staged),
        };
        snapshot.map_or(Received::Damaged, |snapshot| {
            Received::Whole(Snapshot { meta, snapshot })
        })
    }

    /// What taking a chunk or a manifest did: the whole once every chunk
    /// is in.
    fn received(mut self, assembly: &mut Assembly, more: Received) -> Received {
        if self.settle().is_err() {
            return Received::Damaged;
        }
        if self.parts.iter().any(|part| matches!(part, Part::Lacking)) {
            assembly.partial = Some(self);
            return more;
        }
        self.whole()
    }
}

impl Assembly {
    /// Starts assembling the snapshot `manifest` names, from the leader of
    /// `vote`, into the sink `sink` makes for it, with each chunk of
    /// `held`, the replica's own snapshot, that it names: whatever was
    /// being assembled is dropped first. When `held` is the snapshot
    /// named, it is the whole at once.
    pub(crate) fn begin(
        &mut self,
        vote: Vote,
        manifest: SnapshotManifest,
        held: Option<Outgoing>,
        sink: impl FnOnce(&SnapshotMeta) -> Result<Sink>,
    ) -> Received {
        self.partial = None;
        if let Some(held) = held.as_ref().filter(|held| held.manifest == manifest) {
            return Received::Whole(held.whole());
        }
        let Ok(sink) = sink(&manifest.meta) else {
            return Received::Damaged;
        };
        let own: HashMap<Hash, usize> = held
            .iter()
            .flat_map(|held| held.manifest.chunks.iter())
            .enumerate()
            .map(|(index, (hash, _))| (*hash, index))
            .collect();
        let parts = manifest
            .chunks
            .iter()
            .map(|(hash, _)| own.get(hash).map_or(Part::Lacking, |&at| Part::Held(at)))
            .collect();
        let partial = Partial {
            vote,
            manifest,
            held,
            parts,
            sink,
            next: 0,
        };
        let lacks = Received::Lacks(partial.lacks());
        partial.received(self, lacks)
    }

    /// Whether a snapshot is being put in new pages.
    pub(crate) const fn fills_pages(&self) -> bool {
        matches!(
            self.partial,
            Some(Partial {
                sink: Sink::Pages(_),
                ..
            })
        )
    }

    /// Adds `chunk`, from the leader of `vote`.
    pub(crate) fn add(&mut self, vote: Vote, chunk: SnapshotChunk) -> Received {
        let Some(mut partial) = self
            .partial
            .take_if(|partial| partial.vote == vote && partial.manifest.meta == chunk.meta)
        else {
            return Received::Stray;
        };
        let Ok(index) = usize::try_from(chunk.index) else {
            self.partial = Some(partial);
            return Received::Stray;
        };
        let (Some(slot @ Part::Lacking), Some((named, _))) = (
            partial.parts.get_mut(index),
            partial.manifest.chunks.get(index),
        ) else {
            self.partial = Some(partial);
            return Received::Stray;
        };
        if hash(&chunk.part) != *named {
            return Received::Damaged;
        }
        *slot = Part::In(chunk.part);
        partial.received(self, Received::Part)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::Reader;
    use oleaph_shard::{ShardState, ShardStateOn, Taken};
    use oleaph_storage::{AnyMedium, Command, Paged, Pages, Tree, Version, WriteBatch};
    use parking_lot::Mutex;
    use proptest::prelude::*;

    use super::staging::Staging;
    use super::{Assembly, Outgoing, Received, Sink, SnapshotChunk, SnapshotManifest};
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
        send_into(assembly, snapshot, held, |_| Ok(Sink::Memory))
    }

    /// [`send`], into the sink `sink` makes.
    fn send_into(
        assembly: &mut Assembly,
        snapshot: &Snapshot,
        held: &Snapshot,
        sink: impl FnOnce(&SnapshotMeta) -> crate::error::Result<Sink>,
    ) -> (Vec<u32>, Received) {
        let outgoing = Outgoing::of(snapshot).unwrap();
        let begun = assembly.begin(
            vote(),
            outgoing.manifest().clone(),
            Some(Outgoing::of(held).unwrap()),
            sink,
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
            SnapshotData::Checkpoint(_) | SnapshotData::Staged(_) => None,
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

    /// A replica that keeps its keys in pages puts the chunks it lacks and
    /// those it holds in new pages, in order, and their checkpoint is the
    /// snapshot sent.
    #[test]
    fn chunks_go_into_new_pages_whose_checkpoint_is_the_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let incoming = dir.path().join("pages.new");
        let old = snapshot(8000, 0, 5);
        let new = snapshot(8000, 3, 9);
        let mut assembly = Assembly::default();
        let (lacks, whole) = send_into(&mut assembly, &new, &old, |meta| {
            Ok(Sink::Pages(Box::new(Staging::open(
                incoming.clone(),
                meta.clone(),
            )?)))
        });
        let count = Outgoing::of(&new).unwrap().manifest().chunks.len();
        assert!(lacks.len() < count, "it took some of its own: {lacks:?}");
        let Received::Whole(Snapshot {
            meta,
            snapshot: SnapshotData::Staged(staged),
        }) = whole
        else {
            panic!("staged whole: {}", word(&whole));
        };
        assert_eq!(meta, new.meta);
        assert_eq!(staged.dir(), incoming);
        let tree = Tree::open(Pages::open(&incoming).unwrap()).unwrap();
        let (opened, state, checkpoint) = ShardStateOn::open(
            AnyMedium::Paged(Paged::new(tree)),
            (SnapshotMeta::default(), ShardState::default()),
            crate::codec::meta,
            |_, _| true,
        )
        .unwrap();
        assert_eq!(opened, new.meta, "opened at the snapshot");
        assert!(checkpoint.is_some(), "at its checkpoint");
        let SnapshotData::Encoded(bytes) = &new.snapshot else {
            panic!("encoded");
        };
        let (_, sent) = bytes.chunks().unwrap();
        let put: Vec<Vec<u8>> = state.chunks().unwrap();
        assert_eq!(put.len(), sent.len(), "as many chunks");
        assert!(
            put.iter().zip(&sent).skip(1).all(|(put, sent)| put == sent),
            "the same keys"
        );
    }

    /// A new manifest drops the pages a snapshot was being put in, and
    /// puts the new one in fresh ones.
    #[test]
    fn a_new_manifest_drops_the_pages_being_filled() {
        let dir = tempfile::tempdir().unwrap();
        let incoming = dir.path().join("pages.new");
        let new = snapshot(4000, 1, 9);
        let empty = Snapshot {
            meta: meta(1),
            snapshot: SnapshotBytes::encode(&meta(1), &ShardState::default())
                .unwrap()
                .into(),
        };
        let outgoing = Outgoing::of(&new).unwrap();
        let mut assembly = Assembly::default();
        let sink = |meta: &SnapshotMeta| {
            Ok(Sink::Pages(Box::new(Staging::open(
                incoming.clone(),
                meta.clone(),
            )?)))
        };
        let begun = assembly.begin(
            vote(),
            outgoing.manifest().clone(),
            Outgoing::of(&empty).ok(),
            sink,
        );
        assert_eq!(word(&begun), "lacks");
        assert!(assembly.fills_pages(), "filling pages");
        assert_eq!(
            word(&assembly.add(vote(), outgoing.chunk(0).unwrap().unwrap())),
            "part"
        );
        let (_, whole) = send_into(&mut assembly, &new, &empty, sink);
        assert!(!assembly.fills_pages(), "whole");
        assert!(
            matches!(
                &whole,
                Received::Whole(Snapshot {
                    snapshot: SnapshotData::Staged(_),
                    ..
                })
            ),
            "begun again: {}",
            word(&whole)
        );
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
        let begun = assembly.begin(
            vote(),
            outgoing.manifest().clone(),
            Outgoing::of(&old).ok(),
            |_| Ok(Sink::Memory),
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
