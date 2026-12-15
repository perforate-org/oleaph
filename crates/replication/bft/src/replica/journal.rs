//! What a replica writes down before it acts on an event, and what it
//! reads back after a crash.
//!
//! A [`Step`] carries the records its event made: the blocks the replica
//! learned, its new [`Safety`] state and its new decided block. A
//! [`Journal`] appends them to a write-ahead log with one sync and only
//! then hands over the step's [`Effects`], so a vote or a timeout never
//! leaves a replica that could forget it. [`Journal::open`] replays the
//! log into a [`Recovered`] replica for [`Core::recover`](crate::Core::recover).
//!
//! # Record format
//!
//! Each record is a `oleaph_codec` frame, magic `OBJL`, version 1:
//!
//! ```text
//! 1 block:     a block as messages encode it
//! 2 safety:    voted view u64 | lock (as a block's justify)
//! 3 committed:  block id [32] | view u64
//! 4 checkpoint: a checkpoint certificate
//! 5 epoch:      a change certificate | the new epoch's domain [32]
//! ```
//!
//! A step writes its blocks before its safety state and its safety state
//! before its decided block, so a crash in the middle of a batch leaves a
//! prefix that still makes sense: a decided block whose ancestors are all
//! recorded, and a safety state the replica had not acted on yet.
//!
//! # Compaction
//!
//! The state at each of the replica's checkpoints goes to `states/` as it
//! is reached. Once the committee certifies one the replica agrees with,
//! [`Journal::compact`] writes down all the replica still needs in one
//! batch, the checkpoint last, and purges every segment before it, and
//! every state before, with the chunks no state kept names. A journal that
//! holds a checkpoint is replayed from that state, and the state is
//! checked against the certificate's root.

use std::io;
use std::path::PathBuf;

use oleaph_codec::{DecodeError, Format};
use oleaph_wal::{Lsn, Options, Start, Wal};

use super::states::{Snapshot, States, Writing, annals};
use crate::chain::block::Block;
use crate::chain::vote::Seal;
use crate::chain::vote::{BlockId, Vote};
use crate::checkpoint::{
    Checkpoint, CheckpointCertificate, ChunkHash, Height, Manifest, Succession,
};
use crate::core::Recipe;
use crate::core::{Due, Effects, Record, Recovered, Safety, Step};
use crate::wire::{put_view, read_view};

const FORMAT: Format = Format::new(*b"OBJL", 1);

const BLOCK: u8 = 1;
const SAFETY: u8 = 2;
const COMMITTED: u8 = 3;
const CHECKPOINT: u8 = 4;
const EPOCH: u8 = 5;
const LEAF: u8 = 6;
const SEAL: u8 = 7;
const VOTE: u8 = 8;

impl Record {
    fn encode(&self) -> io::Result<Vec<u8>> {
        FORMAT.write(Vec::new(), |out| match self {
            Self::Block(block) => {
                out.write_all(&[BLOCK])?;
                block.encode(out)
            }
            Self::Seal(view, block, seal) => {
                out.write_all(&[SEAL])?;
                put_view(out, *view)?;
                block.encode(out)?;
                seal.encode(out)
            }
            Self::Vote(vote) => {
                out.write_all(&[VOTE])?;
                vote.encode(out)
            }
            Self::Safety(safety) => {
                out.write_all(&[SAFETY])?;
                safety.encode(out)
            }
            Self::Committed(block, view) => {
                out.write_all(&[COMMITTED])?;
                block.encode(out)?;
                put_view(out, *view)
            }
            Self::Checkpoint(certificate) => {
                out.write_all(&[CHECKPOINT])?;
                certificate.encode(out)
            }
            Self::Epoch(succession) => {
                out.write_all(&[EPOCH])?;
                succession.encode(out)
            }
            Self::Leaf(since, recipe) => {
                out.write_all(&[LEAF])?;
                put_view(out, *since)?;
                recipe.encode(out)
            }
        })
    }

    fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = FORMAT.read(bytes)?;
        let record = match reader.read::<u8>()? {
            BLOCK => Self::Block(Block::decode(&mut reader)?),
            SEAL => {
                let view = read_view(&mut reader)?;
                let block = BlockId::decode(&mut reader)?;
                Self::Seal(view, block, Seal::decode(&mut reader)?)
            }
            VOTE => Self::Vote(Vote::decode(&mut reader)?),
            SAFETY => Self::Safety(Safety::decode(&mut reader)?),
            COMMITTED => {
                let block = BlockId::decode(&mut reader)?;
                Self::Committed(block, read_view(&mut reader)?)
            }
            CHECKPOINT => Self::Checkpoint(CheckpointCertificate::decode(&mut reader)?),
            EPOCH => Self::Epoch(Succession::decode(&mut reader)?),
            LEAF => {
                let since = read_view(&mut reader)?;
                Self::Leaf(since, Recipe::decode(&mut reader)?)
            }
            other => return Err(DecodeError::Tag(other)),
        };
        reader.finish()?;
        Ok(record)
    }
}

/// A replica's write-ahead log: the only way to get a [`Step`]'s
/// [`Effects`] outside this crate, so that what the replica sends never
/// runs ahead of what it would remember after a crash.
#[derive(Debug)]
pub struct Journal {
    wal: Wal,
    states: States,
    keeping: Keeping,
    /// The state of the last checkpoint reached, being written behind.
    writing: Option<Writing>,
    sweep: Sweep,
    lag: Lag,
}

/// Whether the log holds records a crash may still lose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lag {
    /// Every record is durable.
    Synced,
    /// Some were written but not synced yet.
    Unsynced,
}

/// Whether chunks may wait in the store that no state kept names: those
/// of the states compaction forgot while a state was written behind,
/// whose new chunks no state named yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sweep {
    /// None wait.
    Clean,
    /// Some may: once the state written behind is durable, they go.
    Due,
}

/// Where a replica names, frames and writes the state at a checkpoint its
/// decided blocks reach, once it cut it into chunks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Keeping {
    /// Before it goes on: the replica stops until the state is durable.
    /// Every step then happens at a point its events fix, as a
    /// deterministic simulation needs.
    #[default]
    Inline,
    /// On a thread of its own, while the replica goes on deciding: it
    /// shares the checkpoint once the state is durable, which it learns
    /// at its next event.
    Behind,
}

impl Journal {
    /// Opens the journal in `dir`, creating it when it does not exist, and
    /// reads back what the replica recorded.
    ///
    /// # Errors
    ///
    /// As [`Wal::open`], with [`oleaph_wal::Error::Replay`] for a record
    /// this build does not read.
    pub fn open(
        dir: impl Into<PathBuf>,
        options: Options,
    ) -> oleaph_wal::Result<(Self, Recovered)> {
        let dir = dir.into();
        let states = States::open(dir.join("states"))?;
        let mut recovered = Recovered::default();
        let (wal, _report) = Wal::open(dir, options, Start::Oldest, |_, bytes| {
            recovered.note(Record::decode(bytes)?);
            Ok::<(), DecodeError>(())
        })?;
        if let Some(certificate) = recovered.checkpoint() {
            let state = states.load(certificate)?;
            let annals = annals(&state)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
            recovered.rest_on(state, annals);
        }
        Ok((
            Self {
                wal,
                states,
                keeping: Keeping::Inline,
                writing: None,
                sweep: Sweep::Clean,
                lag: Lag::Synced,
            },
            recovered,
        ))
    }

    /// The same journal, keeping the states of checkpoints as `keeping`
    /// says.
    #[must_use]
    pub fn keeping(self, keeping: Keeping) -> Self {
        Self { keeping, ..self }
    }

    /// Keeps `snapshot`, the state at a checkpoint the replica reached, as
    /// its [`Keeping`] says, and returns the checkpoints whose states are
    /// durable now: this one when kept inline, else the one written
    /// behind before it, which it waits for first.
    ///
    /// # Errors
    ///
    /// When a state cannot be written.
    pub(crate) fn hand(&mut self, snapshot: Snapshot) -> io::Result<Option<Checkpoint>> {
        let before = self.written_all().transpose()?;
        match self.keeping {
            Keeping::Inline => self.states.keep(&snapshot).map(Some),
            Keeping::Behind => {
                self.writing = Some(self.states.keep_behind(snapshot)?);
                Ok(before)
            }
        }
    }

    /// The checkpoint whose state was being written behind, once it is
    /// durable, without waiting.
    pub(crate) fn written(&mut self) -> Option<io::Result<Checkpoint>> {
        if !self.writing.as_ref().is_some_and(Writing::is_done) {
            return None;
        }
        self.written_all()
    }

    /// The checkpoint whose state was being written behind, waiting for
    /// it to be durable; then the chunks that waited for it go.
    pub(crate) fn written_all(&mut self) -> Option<io::Result<Checkpoint>> {
        let written = self.writing.take()?.finish();
        Some(written.and_then(|checkpoint| self.swept().map(|()| checkpoint)))
    }

    /// Removes the chunks no state kept names, if some may wait.
    fn swept(&mut self) -> io::Result<()> {
        if self.sweep == Sweep::Due {
            self.states.sweep()?;
            self.sweep = Sweep::Clean;
        }
        Ok(())
    }

    /// Keeps `snapshot`, the state at a checkpoint the replica reached,
    /// for when the committee certifies it, and returns that checkpoint.
    ///
    /// # Errors
    ///
    /// When the state cannot be written.
    pub(crate) fn keep(&self, snapshot: &Snapshot) -> io::Result<Checkpoint> {
        self.states.keep(snapshot)
    }

    /// The manifest of the state kept at `height`, for a replica catching
    /// up.
    ///
    /// # Errors
    ///
    /// When none was kept.
    pub(crate) fn manifest(&self, height: Height) -> io::Result<Manifest> {
        self.states.manifest(height)
    }

    /// Chunk `index` of the state kept at `height`, for a replica catching
    /// up, if it has one of that index.
    ///
    /// # Errors
    ///
    /// When none was kept, or its chunk cannot be read.
    pub(crate) fn chunk(&self, height: Height, index: u32) -> io::Result<Option<Vec<u8>>> {
        let manifest = self.states.manifest(height)?;
        let Some(hash) = usize::try_from(index)
            .ok()
            .and_then(|index| manifest.chunks().get(index))
        else {
            return Ok(None);
        };
        self.states.held(hash)
    }

    /// The chunk of hash `hash`, if a state the replica kept holds it: one
    /// it need not take from the others as it catches up.
    ///
    /// # Errors
    ///
    /// When it cannot be read.
    pub(crate) fn held(&self, hash: &ChunkHash) -> io::Result<Option<Vec<u8>>> {
        self.states.held(hash)
    }

    /// Writes `records`, all the replica still needs past `certificate`,
    /// a certified checkpoint whose state it keeps, and forgets every
    /// record and state before.
    ///
    /// # Errors
    ///
    /// As [`Wal::append_batch`] and [`Wal::purge_through`].
    pub(crate) fn compact(
        &mut self,
        certificate: &CheckpointCertificate,
        records: &[Record],
    ) -> oleaph_wal::Result<()> {
        let before = Lsn::new(self.wal.next_lsn().get().saturating_sub(1));
        self.append(records)?;
        let _purged = self.wal.purge_through(before)?;
        self.states.forget_below(certificate.height())?;
        self.sweep = Sweep::Due;
        if self.writing.is_none() {
            self.swept()?;
        }
        Ok(())
    }

    /// Writes `step`'s records, and hands over what the replica may now
    /// do: once they are durable, with one sync, when the effects send a
    /// message, end the epoch or ask for a key, and else at once, leaving
    /// the records to the next sync.
    ///
    /// # Errors
    ///
    /// As [`Wal::append_batch`]. The effects are then lost, as if the
    /// replica had crashed before the event.
    pub fn persist(&mut self, step: Step) -> oleaph_wal::Result<Effects> {
        let (records, effects) = step.into_parts();
        match (effects.due(), self.lag) {
            (Due::Later, _) => self.write(&records)?,
            // Nothing a crash could lose: no sync to wait for.
            (Due::Now, Lag::Synced) if records.is_empty() => {}
            (Due::Now, _) => self.append(&records)?,
        }
        Ok(effects)
    }

    /// Appends `records` with one sync, which makes those written before
    /// durable too.
    fn append(&mut self, records: &[Record]) -> oleaph_wal::Result<()> {
        let _written = self.wal.append_batch(encode(records)?)?;
        self.lag = Lag::Synced;
        self.tidy()
    }

    /// Appends `records`, leaving them to the next sync.
    fn write(&mut self, records: &[Record]) -> oleaph_wal::Result<()> {
        if records.is_empty() {
            return Ok(());
        }
        let _written = self.wal.write_batch(encode(records)?)?;
        self.lag = Lag::Unsynced;
        self.tidy()
    }

    /// Removes what a compaction purged, a step after each write.
    fn tidy(&mut self) -> oleaph_wal::Result<()> {
        let _left = self.wal.tidy()?;
        Ok(())
    }
}

/// Each of `records`, encoded.
fn encode(records: &[Record]) -> io::Result<Vec<Vec<u8>>> {
    records.iter().map(Record::encode).collect()
}

#[cfg(test)]
mod tests {
    use oleaph_shard::ShardState;
    use oleaph_storage::{Command, Version, WriteBatch};
    use oleaph_wal::Options;
    use proptest::prelude::*;

    use super::super::imports::Imports;
    use super::super::receipts::Receipts;
    use super::super::states::decode;
    use super::super::states::{Snapshot, Writing};
    use super::{Journal, Keeping};
    use crate::chain::block::{Block, Proposal};
    use crate::chain::vote::{BlockId, Introductions, Justify};
    use crate::checkpoint::{Height, Milestone};
    use crate::core::Message;
    use crate::core::{Annals, Effects, Record, Recovered, Safety, Step, To};
    use crate::fixture::{DOMAIN, certify, committee, key, ranking, succession_to};
    use crate::replica::terms::Terms;
    use crate::view::{Epoch, Rank, View};
    use oleaph_codec::{DecodeError, Reader};
    use std::collections::BTreeSet;

    /// `state`, with no receipts or imports, on the first terms, with
    /// `annals`, as `last` left it at `height`.
    fn snapshot(
        height: Height,
        last: (BlockId, View),
        state: &ShardState,
        annals: &Annals,
    ) -> Snapshot {
        let parts = (
            state,
            &Receipts::default(),
            &Imports::default(),
            &Terms::first(),
            annals,
        );
        Snapshot::take(height, last, parts).unwrap()
    }

    #[test]
    fn a_step_that_sends_nothing_leaves_its_records_to_the_next_sync() {
        let dir = tempfile::tempdir().unwrap();
        let (mut journal, _recovered) = Journal::open(dir.path(), Options::default()).unwrap();
        let syncs = journal.wal.syncs();
        let before = syncs.count();
        let mut speaking = Effects::default();
        speaking.send(To::Others, Message::Fetch(BlockId::GENESIS));
        let committed = |byte| {
            let committed = (BlockId::new([byte; 32]), View::new(u64::from(byte)));
            (committed, vec![Record::Committed(committed.0, committed.1)])
        };
        let mut persist = |records, effects: &Effects| {
            let _effects = journal
                .persist(Step::new(records, effects.clone()))
                .unwrap();
            syncs.count() - before
        };
        let (_first, first) = committed(1);
        assert_eq!(
            persist(first, &speaking),
            1,
            "a message waits for its records"
        );
        let (second, second_records) = committed(2);
        let quiet = Effects::default();
        assert_eq!(
            persist(second_records, &quiet),
            1,
            "applying a decided block waits for none"
        );
        assert_eq!(
            persist(Vec::new(), &speaking),
            2,
            "a message waits for those before it"
        );
        assert_eq!(persist(Vec::new(), &quiet), 2, "nothing to write");
        assert_eq!(
            persist(Vec::new(), &speaking),
            2,
            "nothing was left to sync"
        );
        drop(journal);
        let (_journal, recovered) = Journal::open(dir.path(), Options::default()).unwrap();
        assert_eq!(
            recovered.into_parts().2,
            second,
            "the sync covered the record"
        );
    }

    #[test]
    fn a_state_kept_behind_is_handed_over_once_written() {
        let dir = tempfile::tempdir().unwrap();
        let (journal, _recovered) = Journal::open(dir.path(), Options::default()).unwrap();
        let mut journal = journal.keeping(Keeping::Behind);
        assert!(journal.written().is_none(), "nothing written yet");
        let last = (BlockId::new([1; 32]), View::new(1));
        let parts = (
            &ShardState::default(),
            &Receipts::default(),
            &Imports::default(),
            &Terms::first(),
            &Annals::default(),
        );
        let expected = *snapshot(Height::new(2), last, parts.0, parts.4).checkpoint();
        let taken = Snapshot::take(Height::new(2), last, parts).unwrap();
        assert_eq!(journal.hand(taken).unwrap(), None, "kept behind");
        while !journal.writing.as_ref().is_some_and(Writing::is_done) {
            std::thread::yield_now();
        }
        assert_eq!(
            journal.written().unwrap().unwrap(),
            expected,
            "once written"
        );
        assert!(journal.written().is_none(), "handed over once");
    }

    #[test]
    fn chunks_forgotten_while_a_state_is_written_behind_go_once_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let (journal, _recovered) = Journal::open(dir.path(), Options::default()).unwrap();
        let mut journal = journal.keeping(Keeping::Behind);
        let chunks = || {
            std::fs::read_dir(dir.path().join("states/chunks"))
                .unwrap()
                .count()
        };
        let last = (BlockId::new([1; 32]), View::new(1));
        let state = |value: &str| {
            let mut state = ShardState::default();
            let _applied = state.apply(
                Version::new(1),
                Command::Kv(WriteBatch::new().put("k", value)),
            );
            state
        };
        let annals = Annals::default();
        let _first = journal
            .keep(&snapshot(Height::new(1), last, &state("1"), &annals))
            .unwrap();
        let second = journal
            .keep(&snapshot(Height::new(2), last, &state("2"), &annals))
            .unwrap();
        let third = snapshot(Height::new(3), last, &state("3"), &annals);
        assert_eq!(journal.hand(third).unwrap(), None, "kept behind");
        while !journal.writing.as_ref().is_some_and(Writing::is_done) {
            std::thread::yield_now();
        }
        let named = chunks();
        journal.compact(&certify(second), &[]).unwrap();
        assert_eq!(chunks(), named, "nothing swept while a state is written");
        assert!(journal.written_all().unwrap().is_ok(), "written");
        assert!(chunks() < named, "the first state's chunks go then");
        journal.compact(&certify(second), &[]).unwrap();
        assert!(journal.written_all().is_none(), "nothing written behind");
    }

    #[test]
    fn records_round_trip_and_damage_is_refused() {
        let block = Block::untimed(View::new(3), Justify::Genesis, vec![b"x".to_vec()]);
        let first = Block::untimed(View::new(1), Justify::Genesis, vec![b"y".to_vec()]);
        let proposer = ranking(first.view()).top().unwrap();
        let proposal = Proposal::sign(&key(proposer.get()), DOMAIN, proposer, first.clone());
        let introductions = Introductions::default();
        let opened = proposal.open(&committee(), &introductions, DOMAIN, |at| Ok(ranking(at)));
        let (_, seal) = opened.unwrap();
        let records = [
            Record::Block(block.clone()),
            Record::Seal(first.view(), first.id(), seal),
            Record::Safety(Safety::new(
                View::new(4),
                BTreeSet::from([
                    (Rank::TOP, block.id()),
                    (Rank::new(2).unwrap(), BlockId::GENESIS),
                ]),
                View::new(2),
            )),
            Record::Committed(block.id(), View::new(3)),
            Record::Checkpoint(certify(
                snapshot(
                    Height::new(1),
                    (block.id(), block.view()),
                    &ShardState::default(),
                    &Annals::default(),
                )
                .checkpoint()
                .to_owned(),
            )),
            Record::Epoch(succession_to(1, &[1, 2, 3], block.id())),
        ];
        for record in records {
            let bytes = record.encode().unwrap();
            assert_eq!(Record::decode(&bytes), Ok(record.clone()), "{record:?}");
            let mut cut = bytes.clone();
            let _last = cut.pop();
            assert!(Record::decode(&cut).is_err(), "cut {record:?}");
        }
    }

    #[test]
    fn a_safety_record_with_ranks_out_of_order_is_refused() {
        let mut bytes = Vec::new();
        Safety::new(
            View::new(2),
            BTreeSet::from([(Rank::TOP, BlockId::GENESIS)]),
            View::GENESIS,
        )
        .encode(&mut bytes)
        .unwrap();
        // The same share twice.
        bytes[16..20].copy_from_slice(&2_u32.to_le_bytes());
        bytes.push(0);
        bytes.extend_from_slice(BlockId::GENESIS.as_bytes());
        assert_eq!(
            Safety::decode(&mut Reader::new(&bytes)),
            Err(DecodeError::Invalid),
            "twice"
        );
        let mut beyond = Vec::new();
        Safety::new(View::new(2), BTreeSet::new(), View::GENESIS)
            .encode(&mut beyond)
            .unwrap();
        beyond[16..20].copy_from_slice(&1_u32.to_le_bytes());
        beyond.push(Rank::COUNT);
        beyond.extend_from_slice(BlockId::GENESIS.as_bytes());
        assert_eq!(
            Safety::decode(&mut Reader::new(&beyond)),
            Err(DecodeError::Invalid),
            "no such rank"
        );
    }

    #[test]
    fn the_decided_chain_runs_from_genesis() {
        let first = Block::untimed(View::new(1), Justify::Genesis, Vec::new());
        let orphan = Block::untimed(View::new(2), Justify::Genesis, vec![b"o".to_vec()]);
        let mut recovered = Recovered::default();
        assert!(recovered.decided().is_empty(), "nothing yet");
        recovered.note(Record::Block(first.clone()));
        recovered.note(Record::Block(orphan));
        recovered.note(Record::Committed(first.id(), View::new(1)));
        assert_eq!(recovered.decided(), vec![&first], "the chain only");
        assert_ne!(recovered, Recovered::default(), "remembers");
        let (safety, (blocks, _), committed, certified, _) = recovered.into_parts();
        assert_eq!(certified, None, "no checkpoint");
        assert_eq!(safety.view(), View::GENESIS, "never started");
        assert_eq!(blocks.len(), 2, "both blocks");
        assert_eq!(committed, (first.id(), View::new(1)), "committed");
        assert_ne!(first.id(), BlockId::GENESIS, "not genesis");
    }

    #[test]
    fn a_new_epoch_forgets_all_but_the_state_it_starts_from() {
        let block = Block::untimed(View::new(3), Justify::Genesis, vec![b"x".to_vec()]);
        let snapshot = snapshot(
            Height::new(1),
            (block.id(), block.view()),
            &ShardState::default(),
            &Annals::default(),
        );
        let base = certify(snapshot.checkpoint().to_owned());
        let epoch = Record::Epoch(succession_to(1, &[1, 2, 3], block.id()));
        let mut recovered = Recovered::default();
        recovered.note(Record::Block(block.clone()));
        recovered.note(Record::Committed(block.id(), block.view()));
        recovered.note(Record::Checkpoint(base.clone()));
        recovered.note(epoch.clone());
        assert_eq!(
            recovered.checkpoint(),
            Some(&base),
            "the state it starts from"
        );
        assert!(recovered.decided().is_empty(), "nothing decided in it");
        let later = Block::untimed(View::new(1), Justify::Genesis, vec![b"y".to_vec()]);
        recovered.note(Record::Block(later.clone()));
        recovered.note(Record::Committed(later.id(), later.view()));
        recovered.note(epoch);
        assert_eq!(recovered.decided(), vec![&later], "the same epoch again");
        let [succession] = recovered.eras() else {
            panic!("one era");
        };
        assert_eq!(succession.epoch().get(), 1, "the first change");
    }

    /// How many segments the journal in `dir` has.
    /// The log's segments: a purged one is renamed at once, and goes a
    /// step at a time.
    fn segments(dir: &std::path::Path) -> usize {
        std::fs::read_dir(dir)
            .unwrap()
            .filter(|entry| {
                entry
                    .as_ref()
                    .unwrap()
                    .path()
                    .extension()
                    .is_some_and(|extension| extension == "wal")
            })
            .count()
    }

    #[test]
    fn a_compacted_journal_starts_from_the_certified_state() {
        let dir = tempfile::tempdir().unwrap();
        // Nearly every batch starts a segment of its own.
        let mut options = Options::default();
        options.segment_size = 100;
        let first = Block::untimed(View::new(1), Justify::Genesis, vec![b"a".to_vec()]);
        let second = Block::untimed(View::new(2), Justify::Genesis, Vec::new());
        let later = Block::untimed(View::new(3), Justify::Genesis, vec![b"b".to_vec()]);
        let mut state = ShardState::default();
        let _applied = state.apply(
            Version::new(1),
            Command::Kv(WriteBatch::new().put("k", "v")),
        );
        let (mut journal, _) = Journal::open(dir.path(), options.clone()).unwrap();
        for record in [
            Record::Block(first.clone()),
            Record::Block(second.clone()),
            Record::Committed(second.id(), View::new(2)),
        ] {
            journal.append(&[record]).unwrap();
        }
        let older = snapshot(
            Height::new(1),
            (first.id(), first.view()),
            &ShardState::default(),
            &Annals::default(),
        );
        let _older = journal.keep(&older).unwrap();
        let mut annals = Annals::default();
        annals.record(&committee(), DOMAIN, Epoch::FIRST, &first);
        annals.record(&committee(), DOMAIN, Epoch::FIRST, &second);
        let snapshot = snapshot(
            Height::new(2),
            (second.id(), second.view()),
            &state,
            &annals,
        );
        let certificate = certify(journal.keep(&snapshot).unwrap());
        let before = segments(dir.path());
        let live = [
            Record::Block(second.clone()),
            Record::Block(later.clone()),
            Record::Safety(Safety::new(View::new(3), BTreeSet::new(), View::new(3))),
            Record::Committed(second.id(), View::new(2)),
            Record::Checkpoint(certificate.clone()),
        ];
        journal.compact(&certificate, &live).unwrap();
        assert!(segments(dir.path()) < before, "purged");
        let states = dir.path().join("states");
        assert_eq!(
            std::fs::read_dir(&states)
                .unwrap()
                .filter(|entry| entry.as_ref().unwrap().path().is_file())
                .count(),
            1,
            "the newest state only"
        );
        drop(journal);

        let (_journal, recovered) = Journal::open(dir.path(), options.clone()).unwrap();
        assert_eq!(recovered.checkpoint(), Some(&certificate), "the checkpoint");
        assert!(recovered.decided().is_empty(), "nothing decided past it");
        let (start, height, block) = recovered.start().unwrap();
        assert_eq!(
            decode(start),
            Ok((
                (
                    state,
                    Receipts::default(),
                    Imports::default(),
                    Terms::first(),
                    annals.clone()
                ),
                Milestone::NONE
            )),
            "its state"
        );
        assert_eq!(recovered.annals(), &annals, "the turns on record");
        assert_eq!(
            (height, block),
            (Height::new(2), (second.id(), second.view())),
            "where it stands"
        );
        let (safety, (blocks, _), _, _, _) = recovered.into_parts();
        assert_eq!(safety.view(), View::new(3), "its safety state");
        assert!(
            !blocks.contains_key(&first.id()),
            "forgot the decided block"
        );
        assert!(blocks.contains_key(&second.id()), "keeps the checkpoint's");
        assert!(blocks.contains_key(&later.id()), "keeps the later one");

        // A state that is not the certified one is refused.
        let file = std::fs::read_dir(&states)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.is_file())
            .unwrap();
        std::fs::write(&file, b"another").unwrap();
        assert!(Journal::open(dir.path(), options).is_err(), "refused");
    }

    proptest! {
        #[test]
        fn decoding_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..256)) {
            let _decoded = Record::decode(&bytes);
        }
    }
}
