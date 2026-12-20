//! Flushes: a span of a crash fault tolerant namespace's keys that the
//! operator has written into another crash fault tolerant namespace, now
//! and then, as it changes: from a hot tier, kept in memory, to a cold
//! one, kept in pages.
//!
//! A flush is a move whose destination is a [`Flow`]. The meta shard
//! records it as it records every move, and, under `flushed/<serial u64
//! BE>`, how far it got: how many rounds it ran, and the parcels it wrote
//! in the last, so that the next writes only the parcels that changed
//! since. A round is recorded only after the one before it, so that two
//! nodes that run the same round record it once.

use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, Write};
use std::num::NonZeroU64;
use std::ops::Bound;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_storage::{KvStateOn, Medium, ParcelDigest, Span};

use crate::Unread;
use crate::namespace::NamespaceName;
use crate::namespace::durability::Period;

/// The prefix of every flush's progress.
const FLUSHED: &[u8] = b"flushed/";
/// The first key after every flush's progress.
const FLUSHED_END: &[u8] = b"flushed0";

/// Where a flush writes its span's keys, and how.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Flow {
    into: NamespaceName,
    pick: Pick,
    after: After,
    cadence: Cadence,
}

/// Which parcels of the span a flush writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Pick {
    /// Those that changed since the flush wrote last: all of them the
    /// first time.
    Changed,
    /// All of them, every time.
    Whole,
}

/// What becomes of the keys a flush wrote, where they came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum After {
    /// They stay: the other namespace holds a copy. Keys deleted where
    /// they came from are deleted there too, or left, as it says.
    Keep(Deletes),
    /// They go, to free the memory they took, each together with its
    /// write into the other namespace, and only while it is as the flush
    /// read it: a key written since stays, for the next flush.
    Evict,
}

/// Whether a flush that keeps its keys deletes, where it writes them,
/// the keys deleted where they came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Deletes {
    /// It leaves them: the other namespace keeps every key it was given.
    Leave,
    /// It deletes them, in the parcels it writes, so that the other
    /// namespace holds what the span holds.
    Carry,
}

/// When a flush runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Cadence {
    /// When the operator asks.
    Manual,
    /// Every so often.
    Every(Period),
    /// When the shard the span starts in holds more than this many bytes.
    Above(NonZeroU64),
}

/// The tags of [`Pick`].
const CHANGED: u8 = 0;
const WHOLE: u8 = 1;
/// The tags of [`After`] and [`Deletes`].
const KEEP_LEAVE: u8 = 0;
const KEEP_CARRY: u8 = 1;
const EVICT: u8 = 2;
/// The tags of [`Cadence`].
const MANUAL: u8 = 0;
const EVERY: u8 = 1;
const ABOVE: u8 = 2;

impl Flow {
    /// Into the namespace so called, writing the parcels that changed,
    /// keeping the keys, leaving deletes, when the operator asks.
    #[must_use]
    pub const fn new(into: NamespaceName) -> Self {
        Self {
            into,
            pick: Pick::Changed,
            after: After::Keep(Deletes::Leave),
            cadence: Cadence::Manual,
        }
    }

    /// The same, writing the parcels `pick` picks.
    #[must_use]
    pub fn picking(self, pick: Pick) -> Self {
        Self { pick, ..self }
    }

    /// The same, doing as `after` says with the keys it wrote.
    #[must_use]
    pub fn after(self, after: After) -> Self {
        Self { after, ..self }
    }

    /// The same, running as `cadence` says.
    #[must_use]
    pub fn every(self, cadence: Cadence) -> Self {
        Self { cadence, ..self }
    }

    /// The namespace it writes into.
    #[must_use]
    pub const fn into(&self) -> &NamespaceName {
        &self.into
    }

    /// Which parcels it writes.
    #[must_use]
    pub const fn pick(&self) -> Pick {
        self.pick
    }

    /// What becomes of the keys it wrote.
    #[must_use]
    pub const fn leaves(&self) -> After {
        self.after
    }

    /// When it runs.
    #[must_use]
    pub const fn cadence(&self) -> Cadence {
        self.cadence
    }

    /// Reads `<namespace> [whole] [evict|carry] [every <ms>|above
    /// <bytes>]`, the words after `flush`.
    #[must_use]
    pub fn parse(words: &[&str]) -> Option<Self> {
        let (into, mut rest) = words.split_first()?;
        let mut flow = Self::new(into.parse().ok()?);
        while let Some((word, more)) = rest.split_first() {
            rest = more;
            flow = match *word {
                "whole" if flow.pick == Pick::Changed => flow.picking(Pick::Whole),
                "evict" if flow.after == After::Keep(Deletes::Leave) => flow.after(After::Evict),
                "carry" if flow.after == After::Keep(Deletes::Leave) => {
                    flow.after(After::Keep(Deletes::Carry))
                }
                "every" | "above" if flow.cadence == Cadence::Manual => {
                    let (amount, after) = rest.split_first()?;
                    rest = after;
                    let amount: u64 = amount.parse().ok()?;
                    flow.every(match *word {
                        "every" => Cadence::Every(Period::from_millis(amount)?),
                        _ => Cadence::Above(NonZeroU64::new(amount)?),
                    })
                }
                _ => return None,
            };
        }
        Some(flow)
    }

    /// Writes the namespace's name with its length, then a tag each for
    /// the pick and what comes after, then the cadence: `0`, `1 millis
    /// u64` or `2 bytes u64`.
    pub(crate) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        put_bytes(out, self.into.as_str().as_bytes())?;
        let pick = match self.pick {
            Pick::Changed => CHANGED,
            Pick::Whole => WHOLE,
        };
        let after = match self.after {
            After::Keep(Deletes::Leave) => KEEP_LEAVE,
            After::Keep(Deletes::Carry) => KEEP_CARRY,
            After::Evict => EVICT,
        };
        out.write_all(&[pick, after])?;
        match self.cadence {
            Cadence::Manual => out.write_all(&[MANUAL]),
            Cadence::Every(period) => {
                out.write_all(&[EVERY])?;
                out.write_all(&period.millis().to_le_bytes())
            }
            Cadence::Above(bytes) => {
                out.write_all(&[ABOVE])?;
                out.write_all(&bytes.get().to_le_bytes())
            }
        }
    }

    /// Reads what [`Flow::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let into = NamespaceName::from_bytes(reader.bytes()?)?;
        let pick = match reader.read::<u8>()? {
            CHANGED => Pick::Changed,
            WHOLE => Pick::Whole,
            other => return Err(DecodeError::Tag(other)),
        };
        let after = match reader.read::<u8>()? {
            KEEP_LEAVE => After::Keep(Deletes::Leave),
            KEEP_CARRY => After::Keep(Deletes::Carry),
            EVICT => After::Evict,
            other => return Err(DecodeError::Tag(other)),
        };
        let cadence = match reader.read::<u8>()? {
            MANUAL => Cadence::Manual,
            EVERY => {
                Cadence::Every(Period::from_millis(reader.read()?).ok_or(DecodeError::Invalid)?)
            }
            ABOVE => Cadence::Above(NonZeroU64::new(reader.read()?).ok_or(DecodeError::Invalid)?),
            other => return Err(DecodeError::Tag(other)),
        };
        Ok(Self {
            into,
            pick,
            after,
            cadence,
        })
    }
}

impl fmt::Display for Flow {
    /// As [`Flow::parse`] reads it.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.into)?;
        if self.pick == Pick::Whole {
            f.write_str(" whole")?;
        }
        match self.after {
            After::Keep(Deletes::Leave) => {}
            After::Keep(Deletes::Carry) => f.write_str(" carry")?,
            After::Evict => f.write_str(" evict")?,
        }
        match self.cadence {
            Cadence::Manual => Ok(()),
            Cadence::Every(period) => write!(f, " every {}", period.millis()),
            Cadence::Above(bytes) => write!(f, " above {bytes}"),
        }
    }
}

/// A parcel a flush wrote: where it ends, its last key, and its digest.
/// It starts just after the one before it ends, or where the span does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mark {
    last: Vec<u8>,
    digest: ParcelDigest,
}

impl Mark {
    /// The parcel whose last key is `last`, with `digest`.
    #[must_use]
    pub const fn new(last: Vec<u8>, digest: ParcelDigest) -> Self {
        Self { last, digest }
    }
}

/// How far a flush got: how many rounds it ran, and the parcels it
/// wrote in the last, in key order. The default is a flush that never
/// ran.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Flushed {
    round: u64,
    marks: Vec<Mark>,
}

impl Flushed {
    /// The round after this one, which cut the span into `marks`, in key
    /// order.
    #[must_use]
    pub const fn following(&self, marks: Vec<Mark>) -> Self {
        Self {
            round: self.round.saturating_add(1),
            marks,
        }
    }

    /// How many rounds it ran.
    #[must_use]
    pub const fn round(&self) -> u64 {
        self.round
    }

    /// Whether it is the round after `recorded`.
    pub(crate) fn follows(&self, recorded: &Self) -> bool {
        recorded.round.checked_add(1) == Some(self.round)
    }

    /// Whether it wrote, as its `index`th, a parcel that ends at `last`,
    /// starts just after `before`, or where the span does when `None`,
    /// and has `digest`: a parcel it need not write again.
    #[must_use]
    pub fn holds(&self, before: Option<&[u8]>, last: &[u8], digest: &ParcelDigest) -> bool {
        let Some(at) = self
            .marks
            .iter()
            .position(|mark| mark.last == last && mark.digest == *digest)
        else {
            return false;
        };
        let previous = at
            .checked_sub(1)
            .and_then(|index| self.marks.get(index))
            .map(|mark| mark.last.as_slice());
        previous == before
    }

    /// Writes `round u64`, the count of marks, `u32`, then each: its last
    /// key with its length, and its digest.
    ///
    /// # Errors
    ///
    /// When `out` fails, or there are more marks than a `u32` counts.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.round.to_le_bytes())?;
        let count = u32::try_from(self.marks.len()).map_err(io::Error::other)?;
        out.write_all(&count.to_le_bytes())?;
        for mark in &self.marks {
            put_bytes(out, &mark.last)?;
            out.write_all(mark.digest.as_bytes())?;
        }
        Ok(())
    }

    /// Reads what [`Flushed::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When the bytes are not a flush's progress, or its marks are not in
    /// key order.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let round = reader.read()?;
        let count = reader.read::<u32>()?;
        let mut marks: Vec<Mark> = Vec::new();
        for _ in 0..count {
            let last = reader.bytes()?.to_vec();
            if marks.last().is_some_and(|before| before.last >= last) {
                return Err(DecodeError::Invalid);
            }
            let digest = ParcelDigest::new(reader.read()?);
            marks.push(Mark::new(last, digest));
        }
        Ok(Self { round, marks })
    }

    /// Its record.
    pub(crate) fn record(&self) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        self.encode(&mut bytes)?;
        Ok(bytes)
    }
}

/// The key of the progress of the `serial`th move, a flush.
pub(crate) fn key_of(serial: u64) -> Vec<u8> {
    [FLUSHED, &serial.to_be_bytes()].concat()
}

/// The progress of every flush the meta shard's state `kv` records, by
/// serial; `flush` says whether a serial is a flush's.
///
/// # Errors
///
/// When the medium fails, or a record does not decode or is stored under
/// a key that is not a flush's.
pub(crate) fn read<M: Medium>(
    kv: &KvStateOn<M>,
    flush: impl Fn(u64) -> bool,
) -> Result<BTreeMap<u64, Flushed>, Unread<M::Error>> {
    let mut flushed = BTreeMap::new();
    for entry in kv.range(Bound::Included(FLUSHED), Bound::Excluded(FLUSHED_END)) {
        let (key, value) = entry.map_err(Unread::Medium)?;
        let serial = key
            .strip_prefix(FLUSHED)
            .and_then(|serial| <[u8; 8]>::try_from(serial).ok())
            .map(u64::from_be_bytes)
            .filter(|serial| flush(*serial))
            .ok_or(DecodeError::Invalid)?;
        let mut reader = Reader::new(&value);
        let progress = Flushed::decode(&mut reader)?;
        reader.finish()?;
        let _none: Option<Flushed> = flushed.insert(serial, progress);
    }
    Ok(flushed)
}

/// A flush the meta shard records, to run: which move it is, the
/// namespace and span it reads, its flow, and how far it got.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Flushing {
    serial: u64,
    from: NamespaceName,
    span: Span,
    flow: Flow,
    flushed: Flushed,
}

impl Flushing {
    /// The `serial`th move, which flushes the keys of `span` of the
    /// namespace `from` as `flow` says, and got as far as `flushed`.
    #[must_use]
    pub fn new(
        serial: u64,
        (from, span): (NamespaceName, Span),
        flow: Flow,
        flushed: Flushed,
    ) -> Self {
        Self {
            serial,
            from,
            span,
            flow,
            flushed,
        }
    }

    /// Which of the operator's moves it is.
    #[must_use]
    pub const fn serial(&self) -> u64 {
        self.serial
    }

    /// The namespace it reads, and the span of its keys.
    #[must_use]
    pub const fn source(&self) -> (&NamespaceName, &Span) {
        (&self.from, &self.span)
    }

    /// Where it writes them, and how.
    #[must_use]
    pub const fn flow(&self) -> &Flow {
        &self.flow
    }

    /// How far it got.
    #[must_use]
    pub const fn flushed(&self) -> &Flushed {
        &self.flushed
    }

    /// Its next round, which cut the span into `marks`: what [`note`]
    /// records.
    ///
    /// [`note`]: crate::note
    #[must_use]
    pub const fn noting(&self, marks: Vec<Mark>) -> Note {
        Note::new(self.serial, self.flushed.following(marks))
    }
}

/// A round of the `serial`th move, a flush, to record: what [`note`]
/// takes.
///
/// [`note`]: crate::note
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    serial: u64,
    flushed: Flushed,
}

impl Note {
    /// The `serial`th move, a flush, at `flushed`.
    #[must_use]
    pub const fn new(serial: u64, flushed: Flushed) -> Self {
        Self { serial, flushed }
    }

    /// Which move it names.
    #[must_use]
    pub const fn serial(&self) -> u64 {
        self.serial
    }

    /// The round it records.
    #[must_use]
    pub const fn flushed(&self) -> &Flushed {
        &self.flushed
    }

    /// Writes `serial u64`, then the progress.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&self.serial.to_le_bytes());
        self.flushed.encode(out)
    }

    /// Reads what [`Note::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let serial = reader.read()?;
        Ok(Self::new(serial, Flushed::decode(reader)?))
    }
}

/// What [`note`] did.
///
/// [`note`]: crate::note
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Noted {
    /// The round is recorded.
    Recorded,
    /// No flush that goes on has this serial: no move has it, it is no
    /// flush, or it was stopped. Nothing changed.
    Unknown(u64),
    /// The round does not follow the one recorded, this many: another ran
    /// it, or a later one, first. Nothing changed.
    Behind(u64),
}

/// The tag of [`Noted::Recorded`].
const NOTED: u8 = 1;
/// The tag of [`Noted::Unknown`].
const NO_FLUSH: u8 = 2;
/// The tag of [`Noted::Behind`].
const BEHIND: u8 = 3;

impl Noted {
    /// Writes `1` recorded, `2 serial u64` unknown, or `3 round u64`
    /// behind.
    pub(crate) fn encode(self, out: &mut Vec<u8>) {
        match self {
            Self::Recorded => out.push(NOTED),
            Self::Unknown(serial) => {
                out.push(NO_FLUSH);
                out.extend_from_slice(&serial.to_le_bytes());
            }
            Self::Behind(round) => {
                out.push(BEHIND);
                out.extend_from_slice(&round.to_le_bytes());
            }
        }
    }

    /// Reads what [`Noted::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            NOTED => Ok(Self::Recorded),
            NO_FLUSH => Ok(Self::Unknown(reader.read()?)),
            BEHIND => Ok(Self::Behind(reader.read()?)),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::Reader;
    use oleaph_storage::ParcelDigest;
    use proptest::prelude::*;

    use super::{After, Cadence, Deletes, Flow, Flushed, Mark, Pick};

    fn flows() -> impl Strategy<Value = Flow> {
        (
            "[a-z][a-z0-9]{0,8}",
            prop_oneof![Just(Pick::Changed), Just(Pick::Whole)],
            prop_oneof![
                Just(After::Keep(Deletes::Leave)),
                Just(After::Keep(Deletes::Carry)),
                Just(After::Evict)
            ],
            prop_oneof![
                Just(Cadence::Manual),
                (1..u64::MAX).prop_map(|millis| Cadence::Every(
                    crate::namespace::durability::Period::from_millis(millis).unwrap()
                )),
                (1..u64::MAX)
                    .prop_map(|bytes| Cadence::Above(std::num::NonZeroU64::new(bytes).unwrap())),
            ],
        )
            .prop_map(|(into, pick, after, cadence)| {
                Flow::new(into.parse().unwrap())
                    .picking(pick)
                    .after(after)
                    .every(cadence)
            })
    }

    proptest! {
        /// A flow reads back as it was encoded, and as it is shown.
        #[test]
        fn flows_roundtrip(flow in flows()) {
            let mut bytes = Vec::new();
            flow.encode(&mut bytes).unwrap();
            let mut reader = Reader::new(&bytes);
            prop_assert_eq!(Flow::decode(&mut reader).unwrap(), flow.clone(), "decoded");
            reader.finish().unwrap();
            let shown = flow.to_string();
            let words: Vec<&str> = shown.split_whitespace().collect();
            prop_assert_eq!(Flow::parse(&words), Some(flow), "parsed");
        }

        /// Progress reads back as it was encoded; no bytes panic it.
        #[test]
        fn progress_roundtrips(
            round in any::<u64>(),
            lasts in proptest::collection::btree_set(proptest::collection::vec(any::<u8>(), 0..4), 0..6),
            bytes in proptest::collection::vec(any::<u8>(), 0..64),
        ) {
            let marks = lasts.into_iter().map(|last| Mark::new(last, ParcelDigest::new([7; 32]))).collect();
            let flushed = Flushed { round, marks };
            let record = flushed.record().unwrap();
            let mut reader = Reader::new(&record);
            prop_assert_eq!(Flushed::decode(&mut reader).unwrap(), flushed, "decoded");
            reader.finish().unwrap();
            let _any = Flushed::decode(&mut Reader::new(&bytes));
        }
    }

    #[test]
    fn flows_read_their_words_once_each() {
        let parse = |line: &str| Flow::parse(&line.split_whitespace().collect::<Vec<_>>());
        assert_eq!(
            parse("cold"),
            Some(Flow::new("cold".parse().unwrap())),
            "the defaults"
        );
        let flow = parse("cold whole evict above 4096").unwrap();
        assert_eq!(flow.pick(), Pick::Whole, "whole");
        assert_eq!(flow.leaves(), After::Evict, "evict");
        assert_eq!(
            flow.cadence(),
            Cadence::Above(std::num::NonZeroU64::new(4096).unwrap()),
            "above"
        );
        for refused in [
            "",
            "cold evict carry",
            "cold carry evict",
            "cold whole whole",
            "cold every",
            "cold every 0",
            "cold above 0",
            "cold every 5 above 6",
            "cold sometimes",
            "Cold",
        ] {
            assert_eq!(parse(refused), None, "{refused}");
        }
    }

    #[test]
    fn progress_holds_a_parcel_that_ends_and_starts_where_it_did() {
        let digest = |byte| ParcelDigest::new([byte; 32]);
        let flushed = Flushed::default().following(vec![
            Mark::new(b"c".to_vec(), digest(1)),
            Mark::new(b"f".to_vec(), digest(2)),
        ]);
        assert!(flushed.holds(None, b"c", &digest(1)), "the first");
        assert!(flushed.holds(Some(b"c"), b"f", &digest(2)), "the second");
        assert!(
            !flushed.holds(Some(b"b"), b"f", &digest(2)),
            "started elsewhere"
        );
        assert!(
            !flushed.holds(None, b"f", &digest(2)),
            "started at the span"
        );
        assert!(!flushed.holds(Some(b"c"), b"f", &digest(3)), "other keys");
        assert!(!flushed.holds(None, b"g", &digest(1)), "ends elsewhere");
        assert_eq!(flushed.round(), 1, "the first round");
        assert!(flushed.follows(&Flushed::default()), "after none");
        assert!(!flushed.follows(&flushed), "not after itself");
        assert!(
            !Flushed::default().follows(&flushed),
            "not after a later one"
        );
        assert!(
            Flushed::decode(&mut Reader::new(&[0; 12])).unwrap() == Flushed::default(),
            "none"
        );
    }
}
