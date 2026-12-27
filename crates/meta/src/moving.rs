//! Moves: a span of a crash fault tolerant namespace's keys that the
//! region's [operator](crate::Operator) moves to another medium, or into
//! a Byzantine fault tolerant namespace, as its meta shard records them.
//!
//! The operator signs each move, never a node on its own. The meta
//! shard takes it only with the signature of the operator it records,
//! and with a serial no smaller than the next it expects, so that a move
//! is not played twice, then records it under `move/<serial u64 BE>`.
//! The replicas that hold the span carry it out from there, and record
//! how far they got. A move may also be a flush, which copies the span
//! into another crash fault tolerant namespace now and then, as the
//! [`flow`](Flow) says, rather than once.

mod flow;
pub(crate) mod operator;
mod run;

use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, Write};
use std::ops::Bound;
use std::str::FromStr;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_crypto::{Principal, Signature, SigningKey, VerifyingKey};
use oleaph_storage::{KvStateOn, Span, Spans};

pub use self::flow::{After, Cadence, Deletes, Flow, Flushed, Flushing, Mark, Note, Noted, Pick};
pub use self::run::{advance, moves, note, operate, order};
use crate::Unread;
use crate::moving::operator::{Handover, OPERATOR};
use crate::namespace::{Assurance, Namespace, NamespaceName};

/// The key of the serial the next move must have at least, `u64`.
pub(crate) const NEXT_MOVE: &[u8] = b"next-move";
/// The prefix of every move's key.
const MOVES: &[u8] = b"move/";
/// The first key after every move's.
const MOVES_END: &[u8] = b"move0";

/// What a signature on a move is over, before the move.
const MOVE: &[u8] = b"oleaph-region move";

/// Where a namespace's replicas keep a span of its keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Medium {
    /// In memory, as every span is kept until it is moved.
    Memory,
    /// In pages on disk, read into memory as they are needed.
    Pages,
}

/// The tag of [`Medium::Memory`].
const MEMORY: u8 = 0;
/// The tag of [`Medium::Pages`].
const PAGES: u8 = 1;

impl Medium {
    const fn tag(self) -> u8 {
        match self {
            Self::Memory => MEMORY,
            Self::Pages => PAGES,
        }
    }

    const fn from_tag(tag: u8) -> Result<Self, DecodeError> {
        match tag {
            MEMORY => Ok(Self::Memory),
            PAGES => Ok(Self::Pages),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// A medium that is neither `memory` nor `pages`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
#[error("the medium is `memory` or `pages`")]
pub struct BadMedium;

impl FromStr for Medium {
    type Err = BadMedium;

    fn from_str(name: &str) -> Result<Self, BadMedium> {
        match name {
            "memory" => Ok(Self::Memory),
            "pages" => Ok(Self::Pages),
            _ => Err(BadMedium),
        }
    }
}

impl fmt::Display for Medium {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Memory => "memory",
            Self::Pages => "pages",
        })
    }
}

/// Where a move takes its span.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Destination {
    /// The same keys of the same namespace, kept in another medium.
    Medium(Medium),
    /// The same keys of the Byzantine fault tolerant namespace so called,
    /// whose committee takes the operator's word for them.
    Namespace(NamespaceName),
    /// The same keys of another crash fault tolerant namespace, written
    /// there now and then as the flow says: a flush.
    Flush(Flow),
}

/// The tag of [`Destination::Medium`].
const TO_MEDIUM: u8 = 0;
/// The tag of [`Destination::Namespace`].
const TO_NAMESPACE: u8 = 1;
/// The tag of [`Destination::Flush`].
const TO_FLUSH: u8 = 2;

impl Destination {
    fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        match self {
            Self::Medium(medium) => out.write_all(&[TO_MEDIUM, medium.tag()]),
            Self::Namespace(name) => {
                out.write_all(&[TO_NAMESPACE])?;
                put_bytes(out, name.as_str().as_bytes())
            }
            Self::Flush(flow) => {
                out.write_all(&[TO_FLUSH])?;
                flow.encode(out)
            }
        }
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            TO_MEDIUM => Medium::from_tag(reader.read()?).map(Self::Medium),
            TO_NAMESPACE => NamespaceName::from_bytes(reader.bytes()?).map(Self::Namespace),
            TO_FLUSH => Flow::decode(reader).map(Self::Flush),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

impl fmt::Display for Destination {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Medium(medium) => write!(f, "{medium}"),
            Self::Namespace(name) => write!(f, "namespace {name}"),
            Self::Flush(flow) => write!(f, "flush {flow}"),
        }
    }
}

/// The operator's word to move a span of a namespace's keys: the `serial`th
/// it gives.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Move {
    serial: u64,
    namespace: NamespaceName,
    span: Span,
    to: Destination,
}

impl Move {
    /// The `serial`th move: the keys of `span` in the namespace so called,
    /// to `to`.
    pub(crate) const fn new(
        serial: u64,
        namespace: NamespaceName,
        span: Span,
        to: Destination,
    ) -> Self {
        Self {
            serial,
            namespace,
            span,
            to,
        }
    }

    /// Whether the keys may move as it says: out of a crash fault
    /// tolerant namespace, into a Byzantine fault tolerant one if into
    /// any, and flushed into another crash fault tolerant one if flushed.
    /// `namespace` looks a namespace up by its name.
    fn fits<E>(
        &self,
        mut namespace: impl FnMut(&NamespaceName) -> Result<Option<Namespace>, E>,
    ) -> Result<Result<(), Ordered>, E> {
        let Some(source) = namespace(&self.namespace)? else {
            return Ok(Err(Ordered::Unknown(self.namespace.clone())));
        };
        if source.assurance() != Assurance::Cft {
            return Ok(Err(Ordered::Unmovable(source)));
        }
        let (name, assurance) = match &self.to {
            Destination::Medium(_) => return Ok(Ok(())),
            Destination::Namespace(name) => (name, Assurance::Bft),
            Destination::Flush(flow) if *flow.into() == self.namespace => {
                return Ok(Err(Ordered::Looped));
            }
            Destination::Flush(flow) => (flow.into(), Assurance::Cft),
        };
        let Some(target) = namespace(name)? else {
            return Ok(Err(Ordered::Unknown(name.clone())));
        };
        Ok(if target.assurance() == assurance {
            Ok(())
        } else if assurance == Assurance::Bft {
            Err(Ordered::Unfit(target))
        } else {
            Err(Ordered::Untrusting(target))
        })
    }

    /// Its span and the medium it goes to, when it moves keys of the
    /// namespace so called to a medium.
    fn keeps(&self, namespace: &NamespaceName) -> Option<(&Span, Medium)> {
        match &self.to {
            Destination::Medium(medium) if self.namespace == *namespace => {
                Some((&self.span, *medium))
            }
            Destination::Medium(_) | Destination::Namespace(_) | Destination::Flush(_) => None,
        }
    }

    /// The flush it is, unless it moves its keys otherwise: its serial,
    /// the namespace it reads, its span and its flow, with `flushed`, how
    /// far it got.
    fn flushing(&self, flushed: Flushed) -> Option<Flushing> {
        match &self.to {
            Destination::Flush(flow) => Some(Flushing::new(
                self.serial,
                (self.namespace.clone(), self.span.clone()),
                flow.clone(),
                flushed,
            )),
            Destination::Medium(_) | Destination::Namespace(_) => None,
        }
    }

    /// What the operator signs to give it.
    fn statement(&self) -> Vec<u8> {
        let mut bytes = MOVE.to_vec();
        // Writing to a vector does not fail.
        let _written = self.encode(&mut bytes);
        bytes
    }

    /// Writes the serial, `u64`, the namespace's name with its length, the
    /// span, and the destination: a medium's tag, or a namespace's name.
    fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.serial.to_le_bytes())?;
        put_bytes(out, self.namespace.as_str().as_bytes())?;
        self.span.encode(out)?;
        self.to.encode(out)
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let serial = reader.read()?;
        let namespace = NamespaceName::from_bytes(reader.bytes()?)?;
        let span = Span::decode(reader)?;
        Ok(Self::new(
            serial,
            namespace,
            span,
            Destination::decode(reader)?,
        ))
    }
}

impl fmt::Display for Move {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            serial,
            namespace,
            span,
            to,
        } = self;
        write!(f, "move {serial}: {namespace} ")?;
        show_key(f, span.start())?;
        f.write_str("..")?;
        if let oleaph_storage::End::Before(end) = span.end() {
            show_key(f, end)?;
        }
        write!(f, " to {to}")
    }
}

/// Writes `key` as text where it is printable ASCII, else as hex.
fn show_key(f: &mut fmt::Formatter<'_>, key: &[u8]) -> fmt::Result {
    if key.iter().all(u8::is_ascii_graphic) {
        f.write_str(&String::from_utf8_lossy(key))
    } else {
        f.write_str("0x")?;
        key.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

/// A move of a span of keys, which the operator signed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Order {
    given: Move,
    signature: Signature,
}

/// Why the meta shard did not take an [`Order`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Unordered {
    /// No operator has claimed the region: nobody may move its keys.
    Unoperated,
    /// The signature is not the operator's.
    Forged,
    /// The next move must have this serial at least.
    Stale(u64),
}

impl Order {
    /// `given`, with `signature`, made by [`Order::sign`].
    pub(crate) const fn new(given: Move, signature: Signature) -> Self {
        Self { given, signature }
    }

    /// `given`, signed with `by`, the operator's key.
    pub(crate) fn sign(given: Move, by: &SigningKey) -> Self {
        let signature = by.sign(&given.statement());
        Self::new(given, signature)
    }

    /// Who gave it, if the meta shard may take it: the operator the
    /// handover `operator` names signed it, and its serial is `next` at
    /// least.
    fn signer(&self, operator: Option<&Handover>, next: u64) -> Result<Principal, Unordered> {
        let operator = operator.ok_or(Unordered::Unoperated)?;
        let by = operator
            .signed(&self.given.statement(), &self.signature)
            .ok_or(Unordered::Forged)?;
        if self.given.serial < next {
            return Err(Unordered::Stale(next));
        }
        Ok(by)
    }

    /// Its record, if the meta shard may take it: the operator the
    /// handover `operator` names signed it, its serial is `next` at least,
    /// it moves the keys of a crash fault tolerant namespace, and those go
    /// into a Byzantine fault tolerant one if into any. `namespace` looks a
    /// namespace up by its name.
    ///
    /// # Errors
    ///
    /// What `namespace` fails with.
    pub(crate) fn admit<E>(
        &self,
        operator: Option<&Handover>,
        next: u64,
        namespace: impl FnMut(&NamespaceName) -> Result<Option<Namespace>, E>,
    ) -> Result<Result<Moving, Ordered>, E> {
        let by = match self.signer(operator, next) {
            Ok(by) => by,
            Err(unordered) => return Ok(Err(Ordered::Unordered(unordered))),
        };
        if let Err(refused) = self.given.fits(namespace)? {
            return Ok(Err(refused));
        }
        Ok(Ok(Moving::new(self.clone(), by, Stage::Ordered)))
    }

    /// Writes the move, then the signature.
    ///
    /// # Errors
    ///
    /// When `out` fails or a key is too long for its prefix.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.given.encode(out)?;
        self.signature.encode(out)
    }

    /// Reads what [`Order::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When the bytes are not an order.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let given = Move::decode(reader)?;
        Ok(Self::new(given, Signature::decode(reader)?))
    }
}

impl fmt::Display for Order {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.given.fmt(f)
    }
}

/// What [`order`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Ordered {
    /// Recorded under its serial: the replicas that hold the span are to
    /// carry it out.
    Recorded(u64),
    /// Not the region's operator's, or played again. Nothing changed.
    Unordered(Unordered),
    /// There is no namespace of this name, where the keys are or where
    /// they go. Nothing changed.
    Unknown(NamespaceName),
    /// The namespace is not crash fault tolerant, whose operator alone
    /// says where its keys go. Nothing changed.
    Unmovable(Namespace),
    /// The namespace the keys go to is not Byzantine fault tolerant.
    /// Nothing changed.
    Unfit(Namespace),
    /// The namespace a flush writes into is not crash fault tolerant: keys
    /// go into a Byzantine fault tolerant one by moving into it, once.
    /// Nothing changed.
    Untrusting(Namespace),
    /// A flush writes into the namespace it reads. Nothing changed.
    Looped,
}

/// The tag of [`Ordered::Recorded`].
const RECORDED: u8 = 1;
/// The tag of [`Unordered::Forged`].
const FORGED: u8 = 2;
/// The tag of [`Unordered::Stale`].
const STALE: u8 = 3;
/// The tag of [`Unordered::Unoperated`].
const UNOPERATED: u8 = 4;
/// The tag of [`Ordered::Unknown`].
const UNKNOWN: u8 = 5;
/// The tag of [`Ordered::Unmovable`].
const UNMOVABLE: u8 = 6;
/// The tag of [`Ordered::Unfit`].
const UNFIT: u8 = 7;
/// The tag of [`Ordered::Untrusting`].
const UNTRUSTING: u8 = 8;
/// The tag of [`Ordered::Looped`].
const LOOPED: u8 = 9;

impl Ordered {
    /// Writes `1 serial u64` recorded, `2` forged, `3 next u64` stale,
    /// `4` unoperated, `5 bytes(name)` unknown, `6 bytes(namespace)`
    /// unmovable, `7 bytes(namespace)` unfit, `8 bytes(namespace)`
    /// untrusting, or `9` looped.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Recorded(serial) => {
                out.push(RECORDED);
                out.extend_from_slice(&serial.to_le_bytes());
            }
            Self::Unordered(Unordered::Forged) => out.push(FORGED),
            Self::Unordered(Unordered::Stale(next)) => {
                out.push(STALE);
                out.extend_from_slice(&next.to_le_bytes());
            }
            Self::Unordered(Unordered::Unoperated) => out.push(UNOPERATED),
            Self::Unknown(name) => {
                out.push(UNKNOWN);
                put_bytes(out, name.as_str().as_bytes())?;
            }
            Self::Unmovable(namespace) => put_namespace(out, UNMOVABLE, *namespace)?,
            Self::Unfit(namespace) => put_namespace(out, UNFIT, *namespace)?,
            Self::Untrusting(namespace) => put_namespace(out, UNTRUSTING, *namespace)?,
            Self::Looped => out.push(LOOPED),
        }
        Ok(())
    }

    /// Reads what [`Ordered::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            RECORDED => Ok(Self::Recorded(reader.read()?)),
            FORGED => Ok(Self::Unordered(Unordered::Forged)),
            STALE => Ok(Self::Unordered(Unordered::Stale(reader.read()?))),
            UNOPERATED => Ok(Self::Unordered(Unordered::Unoperated)),
            UNKNOWN => NamespaceName::from_bytes(reader.bytes()?).map(Self::Unknown),
            UNMOVABLE => Namespace::decode(reader.bytes()?).map(Self::Unmovable),
            UNFIT => Namespace::decode(reader.bytes()?).map(Self::Unfit),
            UNTRUSTING => Namespace::decode(reader.bytes()?).map(Self::Untrusting),
            LOOPED => Ok(Self::Looped),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// Writes `tag`, then `bytes(namespace)`.
fn put_namespace(out: &mut Vec<u8>, tag: u8, namespace: Namespace) -> io::Result<()> {
    out.push(tag);
    let mut encoded = Vec::new();
    namespace.encode(&mut encoded)?;
    put_bytes(out, &encoded)
}

/// How far a recorded move got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Stage {
    /// Recorded: no one has carried it out yet.
    Ordered,
    /// The keys landed where they went, at this version of the shard
    /// there, and left where they were, at this version of the shard
    /// there.
    Moved {
        /// The version of the shard they went to.
        landed: u64,
        /// The version of the shard they came from.
        cleared: u64,
    },
    /// The keys landed where they went, at this version of the shard
    /// there, and are still where they were too: the lock on them waits
    /// for whoever resolves it.
    Landed(u64),
    /// The keys did not move: they are where they were.
    Stopped,
}

/// The tag of [`Stage::Ordered`].
const ORDERED: u8 = 0;
/// The tag of [`Stage::Moved`].
const MOVED: u8 = 1;
/// The tag of [`Stage::Landed`].
const LANDED: u8 = 2;
/// The tag of [`Stage::Stopped`].
const STOPPED: u8 = 3;

impl Stage {
    /// Writes its tag, then `landed u64 cleared u64` when moved, or `at
    /// u64` when landed.
    fn encode(self, out: &mut dyn Write) -> io::Result<()> {
        match self {
            Self::Ordered => out.write_all(&[ORDERED]),
            Self::Moved { landed, cleared } => {
                out.write_all(&[MOVED])?;
                out.write_all(&landed.to_le_bytes())?;
                out.write_all(&cleared.to_le_bytes())
            }
            Self::Landed(at) => {
                out.write_all(&[LANDED])?;
                out.write_all(&at.to_le_bytes())
            }
            Self::Stopped => out.write_all(&[STOPPED]),
        }
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(match reader.read::<u8>()? {
            ORDERED => Self::Ordered,
            MOVED => Self::Moved {
                landed: reader.read()?,
                cleared: reader.read()?,
            },
            LANDED => Self::Landed(reader.read()?),
            STOPPED => Self::Stopped,
            other => return Err(DecodeError::Tag(other)),
        })
    }
}

impl fmt::Display for Stage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ordered => f.write_str("ordered"),
            Self::Moved { landed, cleared } => {
                write!(f, "moved, landed at {landed} and cleared at {cleared}")
            }
            Self::Landed(at) => write!(f, "landed at {at}, and not cleared yet"),
            Self::Stopped => f.write_str("stopped"),
        }
    }
}

/// What [`advance`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Advanced {
    /// The move is recorded at the stage it was given.
    Recorded,
    /// No move has this serial. Nothing changed.
    Unknown(u64),
    /// The move got past its order already, to this stage. Nothing
    /// changed.
    Settled(Stage),
}

/// The tag of [`Advanced::Recorded`].
const ADVANCED: u8 = 1;
/// The tag of [`Advanced::Unknown`].
const NO_MOVE: u8 = 2;
/// The tag of [`Advanced::Settled`].
const SETTLED: u8 = 3;

impl Advanced {
    /// Writes `1` recorded, `2 serial u64` unknown, or `3 stage` settled.
    pub(crate) fn encode(self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Recorded => out.push(ADVANCED),
            Self::Unknown(serial) => {
                out.push(NO_MOVE);
                out.extend_from_slice(&serial.to_le_bytes());
            }
            Self::Settled(stage) => {
                out.push(SETTLED);
                stage.encode(out)?;
            }
        }
        Ok(())
    }

    /// Reads what [`Advanced::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            ADVANCED => Ok(Self::Recorded),
            NO_MOVE => Ok(Self::Unknown(reader.read()?)),
            SETTLED => Stage::decode(reader).map(Self::Settled),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// A stage of the `serial`th move, to record: what [`advance`] takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Advance {
    serial: u64,
    stage: Stage,
}

impl Advance {
    /// The `serial`th move, at `stage`.
    #[must_use]
    pub const fn new(serial: u64, stage: Stage) -> Self {
        Self { serial, stage }
    }

    /// Writes `serial u64`, then the stage.
    pub(crate) fn encode(self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&self.serial.to_le_bytes());
        self.stage.encode(out)
    }

    /// Reads what [`Advance::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let serial = reader.read()?;
        Ok(Self::new(serial, Stage::decode(reader)?))
    }

    /// `moving`, the move it names as the meta shard records it, at its
    /// stage: `Err` with what came of it when it is past its order.
    fn apply(self, moving: Moving) -> Result<Moving, Advanced> {
        match moving.stage {
            Stage::Ordered => Ok(Moving {
                stage: self.stage,
                ..moving
            }),
            settled @ (Stage::Moved { .. } | Stage::Landed(_) | Stage::Stopped) => {
                Err(Advanced::Settled(settled))
            }
        }
    }

    /// The key of the record of the move it names.
    fn key(self) -> Vec<u8> {
        key_of(self.serial)
    }
}

/// The key of the record of the `serial`th move.
fn key_of(serial: u64) -> Vec<u8> {
    [MOVES, &serial.to_be_bytes()].concat()
}

/// A move as the meta shard records it: the order, who gave it, and how
/// far it got.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Moving {
    order: Order,
    by: Principal,
    stage: Stage,
}

impl Moving {
    /// `order`, which `by` gave, at `stage`.
    const fn new(order: Order, by: Principal, stage: Stage) -> Self {
        Self { order, by, stage }
    }

    /// Which of the operator's moves it is.
    const fn serial(&self) -> u64 {
        self.order.given.serial
    }

    /// The key of its record.
    fn key(&self) -> Vec<u8> {
        key_of(self.serial())
    }

    /// The span of the namespace so called it keeps in another medium,
    /// and the medium, unless it was stopped.
    fn keeps(&self, namespace: &NamespaceName) -> Option<(&Span, Medium)> {
        if self.stage == Stage::Stopped {
            return None;
        }
        self.order.given.keeps(namespace)
    }

    /// The flush it is, with `flushed`, how far it got, unless it moves
    /// its keys otherwise or was stopped.
    fn flushing(&self, flushed: Flushed) -> Option<Flushing> {
        if self.stage == Stage::Stopped {
            return None;
        }
        self.order.given.flushing(flushed)
    }

    /// Writes the order, the operator with its length, then the stage.
    fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.order.encode(out)?;
        put_bytes(out, self.by.as_bytes())?;
        self.stage.encode(out)
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let order = Order::decode(reader)?;
        let by = Principal::from_bytes(reader.bytes()?).ok_or(DecodeError::Invalid)?;
        Ok(Self::new(order, by, Stage::decode(reader)?))
    }

    /// Its record.
    fn record(&self) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        self.encode(&mut bytes)?;
        Ok(bytes)
    }
}

impl fmt::Display for Moving {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} by {}: {}", self.order.given, self.by, self.stage)
    }
}

/// What the meta shard records of moves: the region's operator, the
/// serial the next move must have at least, every move by serial, and how
/// far each flush got.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Moves {
    operator: Option<Handover>,
    next: u64,
    given: BTreeMap<u64, Moving>,
    flushed: BTreeMap<u64, Flushed>,
}

impl Moves {
    /// The moves the meta shard's state `kv` records.
    ///
    /// # Errors
    ///
    /// When a record does not decode, a move is stored under another
    /// serial's key or at one past the next, or a flush's progress under
    /// a move that is no flush.
    pub fn read<M: oleaph_storage::Medium>(kv: &KvStateOn<M>) -> Result<Self, Unread<M::Error>> {
        let operator = kv
            .get(OPERATOR)
            .map_err(Unread::Medium)?
            .as_deref()
            .map(Handover::from_record)
            .transpose()?;
        let next = next_move(kv.get(NEXT_MOVE).map_err(Unread::Medium)?.as_deref())?;
        let mut moves = BTreeMap::new();
        for entry in kv.range(Bound::Included(MOVES), Bound::Excluded(MOVES_END)) {
            let (key, value) = entry.map_err(Unread::Medium)?;
            let mut reader = Reader::new(&value);
            let moving = Moving::decode(&mut reader)?;
            reader.finish()?;
            if moving.key() != *key || moving.order.given.serial >= next {
                return Err(DecodeError::Invalid.into());
            }
            let _earlier: Option<Moving> = moves.insert(moving.order.given.serial, moving);
        }
        let flushed = flow::read(kv, |serial| {
            moves
                .get(&serial)
                .is_some_and(|moving| matches!(moving.order.given.to, Destination::Flush(_)))
        })?;
        Ok(Self {
            operator,
            next,
            given: moves,
            flushed,
        })
    }

    /// Whether an operator has claimed the region.
    #[must_use]
    pub const fn operated(&self) -> bool {
        self.operator.is_some()
    }

    /// The handover that follows the recorded one, signed with `by`, the
    /// operator's key, or with none recorded the new one's: to `to`, or
    /// to `by`'s own key. `None` when no serial follows the recorded one.
    #[must_use]
    pub fn hand_over(&self, to: Option<VerifyingKey>, by: &SigningKey) -> Option<Handover> {
        Handover::after(self.operator.as_ref(), to, by)
    }

    /// The spans of the namespace so called whose keys its replicas keep
    /// in pages: those the moves to a medium that were not stopped move
    /// there, each in turn after the ones before. Every other key is kept
    /// in memory.
    #[must_use]
    pub fn paged(&self, namespace: &NamespaceName) -> Spans {
        let mut paged = Spans::default();
        for (span, medium) in self
            .given
            .values()
            .filter_map(|moving| moving.keeps(namespace))
        {
            match medium {
                Medium::Pages => paged.insert(span),
                Medium::Memory => paged = paged.without(&Spans::from(span)),
            }
        }
        paged
    }

    /// Every flush that was not stopped, with how far it got, by serial.
    #[must_use]
    pub fn flushes(&self) -> Vec<Flushing> {
        self.given
            .iter()
            .filter_map(|(serial, moving)| {
                let flushed = self.flushed.get(serial).cloned().unwrap_or_default();
                moving.flushing(flushed)
            })
            .collect()
    }

    /// The next move, of the keys of `span` in the namespace so called to
    /// `to`, signed with `by`, the operator's key.
    #[must_use]
    pub fn order(
        &self,
        namespace: NamespaceName,
        span: Span,
        to: Destination,
        by: &SigningKey,
    ) -> Order {
        Order::sign(Move::new(self.next, namespace, span, to), by)
    }

    /// Writes `option(handover)`, `next u64`, the count of moves, `u32`,
    /// and each, then the count of flushes' progress, `u32`, and each, its
    /// serial `u64` and then itself.
    ///
    /// # Errors
    ///
    /// When `out` fails, or there are more moves than a `u32` counts.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        match &self.operator {
            None => out.write_all(&[0])?,
            Some(handover) => {
                out.write_all(&[1])?;
                handover.encode(out)?;
            }
        }
        out.write_all(&self.next.to_le_bytes())?;
        let count = u32::try_from(self.given.len()).map_err(io::Error::other)?;
        out.write_all(&count.to_le_bytes())?;
        self.given
            .values()
            .try_for_each(|moving| moving.encode(out))?;
        let flushes = u32::try_from(self.flushed.len()).map_err(io::Error::other)?;
        out.write_all(&flushes.to_le_bytes())?;
        for (serial, flushed) in &self.flushed {
            out.write_all(&serial.to_le_bytes())?;
            flushed.encode(out)?;
        }
        Ok(())
    }

    /// Reads what [`Moves::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When the bytes are not moves, two have the same serial, one is
    /// past the next, or a flush's progress is not in serial order or
    /// under a move that is no flush.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let operator = match reader.read::<u8>()? {
            0 => None,
            1 => Some(Handover::decode(reader)?),
            other => return Err(DecodeError::Tag(other)),
        };
        let next = reader.read()?;
        let count = reader.read::<u32>()?;
        let mut moves = BTreeMap::new();
        for _ in 0..count {
            let moving = Moving::decode(reader)?;
            let serial = moving.order.given.serial;
            if serial >= next || moves.insert(serial, moving).is_some() {
                return Err(DecodeError::Invalid);
            }
        }
        let mut flushed = BTreeMap::new();
        for _ in 0..reader.read::<u32>()? {
            let serial: u64 = reader.read()?;
            let flush = moves
                .get(&serial)
                .is_some_and(|moving| matches!(moving.order.given.to, Destination::Flush(_)));
            let after = flushed
                .last_key_value()
                .is_none_or(|(last, _)| *last < serial);
            if !(flush && after) {
                return Err(DecodeError::Invalid);
            }
            let _none: Option<Flushed> = flushed.insert(serial, Flushed::decode(reader)?);
        }
        Ok(Self {
            operator,
            next,
            given: moves,
            flushed,
        })
    }
}

impl fmt::Display for Moves {
    /// The operator, or that there is none, then each move, a line each,
    /// a flush with the rounds it ran.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.operator {
            Some(handover) => write!(f, "{handover}")?,
            None => f.write_str("no operator")?,
        }
        for (serial, moving) in &self.given {
            write!(f, "\n{moving}")?;
            if let Some(flushed) = self.flushed.get(serial) {
                write!(f, ", flushed {} times", flushed.round())?;
            }
        }
        Ok(())
    }
}

/// The serial stored as `next-move`, or `0` when none is.
pub(crate) fn next_move(stored: Option<&[u8]>) -> Result<u64, DecodeError> {
    stored.map_or(Ok(0), |bytes| {
        let raw: [u8; 8] = bytes.try_into().map_err(|_| DecodeError::Invalid)?;
        Ok(u64::from_le_bytes(raw))
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use oleaph_storage::Sure as _;
    use std::collections::BTreeMap;
    use std::convert::Infallible;

    use oleaph_storage::{End, Span};
    use proptest::prelude::*;

    use super::{
        Advance, Advanced, Destination, Flow, Flushed, Medium, Move, Moves, Moving, Order, Ordered,
        Stage, Unordered,
    };
    use crate::NamespaceName;
    use crate::moving::operator::Handover;
    use crate::moving::operator::tests::{operator, signer};
    use crate::namespace::{Assurance, Namespace};

    fn logs() -> NamespaceName {
        "logs".parse().unwrap()
    }

    fn cold(serial: u64) -> Move {
        let span = Span::new("2025", End::Before(b"2026".to_vec())).unwrap();
        Move::new(serial, logs(), span, Destination::Medium(Medium::Pages))
    }

    /// The principal of the key seeded with `seed`.
    fn principal(seed: u8) -> oleaph_crypto::Principal {
        oleaph_crypto::Principal::of(&signer(seed).verifying_key())
    }

    /// Admits `order` as the meta shard does where `logs` is crash fault
    /// tolerant and `ledger` Byzantine fault tolerant.
    fn admitted(order: &Order, operator: Option<&Handover>, next: u64) -> Result<Moving, Ordered> {
        let namespaces = |name: &NamespaceName| -> Result<Option<Namespace>, Infallible> {
            Ok(match name.as_str() {
                "logs" => Some(Namespace::new(
                    oleaph_shard::NamespaceId::new(1),
                    Assurance::Cft,
                )),
                "ledger" => Some(Namespace::new(
                    oleaph_shard::NamespaceId::new(2),
                    Assurance::Bft,
                )),
                "archive" => Some(Namespace::new(
                    oleaph_shard::NamespaceId::new(3),
                    Assurance::Cft,
                )),
                _ => None,
            })
        };
        let Ok(admitted) = order.admit(operator, next, namespaces);
        admitted
    }

    #[test]
    fn only_the_operator_moves_keys_and_each_move_once() {
        let claim = Handover::sign(operator(1, 0), &signer(1));
        let order = Order::sign(cold(3), &signer(1));
        let unordered = |unordered| Err(Ordered::Unordered(unordered));
        assert_eq!(
            admitted(&order, None, 0),
            unordered(Unordered::Unoperated),
            "none"
        );
        assert_eq!(
            admitted(&order, Some(&claim), 3),
            Ok(Moving::new(order.clone(), principal(1), Stage::Ordered)),
            "the operator's"
        );
        assert_eq!(
            admitted(&Order::sign(cold(3), &signer(2)), Some(&claim), 3),
            unordered(Unordered::Forged),
            "another's"
        );
        assert_eq!(
            admitted(&order, Some(&claim), 4),
            unordered(Unordered::Stale(4)),
            "taken before"
        );
        let tampered = Order::new(cold(4), order.signature);
        assert_eq!(
            admitted(&tampered, Some(&claim), 0),
            unordered(Unordered::Forged),
            "the signature covers the move"
        );
    }

    #[test]
    fn keys_move_out_of_a_cft_namespace_and_into_a_bft_one() {
        let claim = Handover::sign(operator(1, 0), &signer(1));
        let span = || Span::FULL;
        let into = |name: &str| Destination::Namespace(name.parse().unwrap());
        let order = |namespace: &str, to| {
            Order::sign(
                Move::new(0, namespace.parse().unwrap(), span(), to),
                &signer(1),
            )
        };
        assert!(
            admitted(&order("logs", into("ledger")), Some(&claim), 0).is_ok(),
            "cft into bft"
        );
        assert!(
            matches!(
                admitted(
                    &order("ledger", Destination::Medium(Medium::Pages)),
                    Some(&claim),
                    0
                ),
                Err(Ordered::Unmovable(_))
            ),
            "not out of a bft namespace"
        );
        assert!(
            matches!(
                admitted(&order("logs", into("logs")), Some(&claim), 0),
                Err(Ordered::Unfit(_))
            ),
            "not into a cft one"
        );
        assert_eq!(
            admitted(&order("logs", into("audit")), Some(&claim), 0),
            Err(Ordered::Unknown("audit".parse().unwrap())),
            "into one there is"
        );
        assert_eq!(
            admitted(&order("metrics", into("ledger")), Some(&claim), 0),
            Err(Ordered::Unknown("metrics".parse().unwrap())),
            "out of one there is"
        );
    }

    #[test]
    fn the_next_handover_and_move_follow_the_recorded_ones() {
        let mut moves = Moves::default();
        assert_eq!(moves.to_string(), "no operator", "none yet");
        assert!(!moves.operated(), "none yet");
        let claim = moves.hand_over(None, &signer(1)).unwrap();
        assert_eq!(claim.follows(None), Ok(()), "a claim");
        moves.operator = Some(claim);
        moves.next = 7;
        assert!(moves.operated(), "by its claimant");
        let given = moves.order(
            logs(),
            Span::FULL,
            Destination::Medium(Medium::Pages),
            &signer(1),
        );
        assert_eq!(
            given.to_string(),
            "move 7: logs .. to pages",
            "the next serial"
        );
        let moving = admitted(&given, moves.operator.as_ref(), 7).unwrap();
        let _none = moves.given.insert(7, moving);
        let shown = moves.to_string();
        assert!(
            shown.starts_with(&format!("operator {}, handover 0\nmove 7: ", principal(1))),
            "{shown}"
        );
    }

    #[test]
    fn the_meta_shard_reads_each_move_under_its_own_serial() {
        use oleaph_storage::{Command, KvState, Version, WriteBatch};

        let moving = |serial| {
            Moving::new(
                Order::sign(cold(serial), &signer(1)),
                principal(1),
                Stage::Ordered,
            )
        };
        let state = |records: &[(u64, Moving)], next: u64| {
            let mut kv = KvState::default();
            let mut write =
                WriteBatch::new().put(super::NEXT_MOVE.to_vec(), next.to_le_bytes().to_vec());
            for (serial, given) in records {
                let key = [super::MOVES, &serial.to_be_bytes()].concat();
                write = write.put(key, given.record().unwrap());
            }
            let _outcome = kv.apply(Version::new(1), Command::Kv(write)).sure();
            kv
        };
        assert_eq!(
            moving(3).key(),
            [b"move/".as_slice(), &3_u64.to_be_bytes()].concat(),
            "keyed by serial"
        );
        let read = Moves::read(&state(&[(0, moving(0)), (3, moving(3))], 4)).unwrap();
        assert_eq!(
            read.given.keys().copied().collect::<Vec<_>>(),
            [0, 3],
            "both"
        );
        assert_eq!(read.next, 4, "the next serial");
        assert!(
            Moves::read(&state(&[(2, moving(3))], 4)).is_err(),
            "under another serial"
        );
        assert!(
            Moves::read(&state(&[(3, moving(3))], 3)).is_err(),
            "not yet given"
        );
    }

    #[test]
    fn moves_show_their_span_and_destination() {
        let moving = Moving::new(
            Order::sign(cold(3), &signer(1)),
            principal(1),
            Stage::Ordered,
        );
        let shown = moving.to_string();
        assert!(
            shown.starts_with("move 3: logs 2025..2026 to pages by "),
            "{shown}"
        );
        assert!(shown.ends_with(": ordered"), "{shown}");
        let open = Move::new(
            0,
            logs(),
            Span::new(vec![0, 255], End::Unbounded).unwrap(),
            Destination::Namespace("ledger".parse().unwrap()),
        );
        assert_eq!(
            open.to_string(),
            "move 0: logs 0x00ff.. to namespace ledger"
        );
    }

    /// The moves to a medium that were not stopped say, in order, which
    /// spans of a namespace are kept in pages; other namespaces' moves and
    /// moves into a namespace say nothing of it.
    #[test]
    fn moves_to_a_medium_say_which_spans_are_paged() {
        let span = |start: &str, end: &str| {
            Span::new(start, End::Before(end.as_bytes().to_vec())).unwrap()
        };
        let moving = |serial, namespace: &str, keys: Span, to, stage| {
            let given = Move::new(serial, namespace.parse().unwrap(), keys, to);
            Moving::new(Order::sign(given, &signer(1)), principal(1), stage)
        };
        let pages = Destination::Medium(Medium::Pages);
        let memory = Destination::Medium(Medium::Memory);
        let given = [
            moving(0, "logs", span("a", "m"), pages.clone(), Stage::Ordered),
            moving(1, "logs", span("c", "e"), memory, Stage::Ordered),
            moving(2, "logs", span("x", "z"), pages.clone(), Stage::Stopped),
            moving(3, "other", span("p", "q"), pages, Stage::Ordered),
            moving(
                4,
                "logs",
                span("a", "z"),
                Destination::Namespace("ledger".parse().unwrap()),
                Stage::Ordered,
            ),
        ];
        let moves = Moves {
            operator: None,
            next: 5,
            given: given
                .into_iter()
                .map(|given| (given.serial(), given))
                .collect(),
            flushed: BTreeMap::new(),
        };
        assert_eq!(moves.paged(&logs()).to_string(), "[a, c) [e, m)", "logs");
        assert_eq!(
            moves.paged(&"other".parse().unwrap()).to_string(),
            "[p, q)",
            "other"
        );
        assert!(moves.paged(&"none".parse().unwrap()).is_empty(), "none");
    }

    /// A flush reads a crash fault tolerant namespace and writes into
    /// another, which it names.
    #[test]
    fn a_flush_writes_into_another_cft_namespace() {
        let claim = Handover::sign(operator(1, 0), &signer(1));
        let flush = |into: &str| {
            let flow = Flow::new(into.parse().unwrap());
            let given = Move::new(0, logs(), Span::FULL, Destination::Flush(flow));
            admitted(&Order::sign(given, &signer(1)), Some(&claim), 0)
        };
        assert!(flush("archive").is_ok(), "into another cft one");
        assert_eq!(flush("logs"), Err(Ordered::Looped), "not into itself");
        assert!(
            matches!(flush("ledger"), Err(Ordered::Untrusting(_))),
            "not into a bft one"
        );
        assert_eq!(
            flush("nowhere"),
            Err(Ordered::Unknown("nowhere".parse().unwrap())),
            "into one there is"
        );
    }

    /// The flushes that go on are listed with how far they got; the meta
    /// shard reads their progress only under a flush's serial.
    #[test]
    fn flushes_are_listed_with_their_progress() {
        use oleaph_storage::{Command, KvState, Version, WriteBatch};

        let flush = |serial, stage| {
            let flow = Flow::new("archive".parse().unwrap());
            let given = Move::new(serial, logs(), Span::FULL, Destination::Flush(flow));
            Moving::new(Order::sign(given, &signer(1)), principal(1), stage)
        };
        let ran = Flushed::default().following(Vec::new());
        let state = |progress: &[u64]| {
            let mut write =
                WriteBatch::new().put(super::NEXT_MOVE.to_vec(), 4_u64.to_le_bytes().to_vec());
            for given in [
                Moving::new(
                    Order::sign(cold(0), &signer(1)),
                    principal(1),
                    Stage::Ordered,
                ),
                flush(1, Stage::Stopped),
                flush(2, Stage::Ordered),
            ] {
                write = write.put(given.key(), given.record().unwrap());
            }
            for serial in progress {
                write = write.put(super::flow::key_of(*serial), ran.record().unwrap());
            }
            let mut kv = KvState::default();
            let _outcome = kv.apply(Version::new(1), Command::Kv(write)).sure();
            kv
        };
        let moves = Moves::read(&state(&[1, 2])).unwrap();
        let flushes = moves.flushes();
        assert_eq!(flushes.len(), 1, "the one that goes on");
        let first = flushes.first().unwrap();
        assert_eq!(first.serial(), 2, "the second");
        assert_eq!(first.flushed(), &ran, "with its progress");
        assert_eq!(first.source(), (&logs(), &Span::FULL), "its source");
        assert_eq!(first.flow().into().as_str(), "archive", "its flow");
        let note = first.noting(Vec::new());
        assert_eq!(note.serial(), 2, "noted for its serial");
        assert!(note.flushed().follows(&ran), "the next round");
        assert!(
            moves.to_string().contains("to flush archive by "),
            "{moves}"
        );
        assert!(moves.to_string().contains(", flushed 1 times"), "{moves}");
        assert!(
            Moves::read(&state(&[0])).is_err(),
            "not under a move to pages"
        );
        assert!(Moves::read(&state(&[3])).is_err(), "not under no move");

        // Encoded, each flush's progress comes once, in serial order, and
        // under a flush.
        let mut bytes = Vec::new();
        Moves::read(&state(&[]))
            .unwrap()
            .encode(&mut bytes)
            .unwrap();
        let moves_alone = bytes.strip_suffix(&0_u32.to_le_bytes()).unwrap().to_vec();
        let with = |serials: &[u64]| {
            let mut tail = moves_alone.clone();
            let count = u32::try_from(serials.len()).unwrap();
            tail.extend_from_slice(&count.to_le_bytes());
            for serial in serials {
                tail.extend_from_slice(&serial.to_le_bytes());
                ran.encode(&mut tail).unwrap();
            }
            Moves::decode(&mut oleaph_codec::Reader::new(&tail))
        };
        assert!(with(&[1, 2]).is_ok(), "in order");
        assert!(with(&[2, 1]).is_err(), "out of order");
        assert!(with(&[2, 2]).is_err(), "twice");
        assert!(with(&[0]).is_err(), "under a move to pages");
    }

    #[test]
    fn media_have_names() {
        for medium in [Medium::Memory, Medium::Pages] {
            assert_eq!(medium.to_string().parse(), Ok(medium), "{medium}");
        }
        assert!("disk".parse::<Medium>().is_err(), "no other");
    }

    #[test]
    fn a_move_advances_once_past_its_order() {
        let moving = Moving::new(
            Order::sign(cold(3), &signer(1)),
            principal(1),
            Stage::Ordered,
        );
        let moved = Stage::Moved {
            landed: 5,
            cleared: 9,
        };
        let advance = Advance::new(3, moved);
        assert_eq!(advance.key(), moving.key(), "the record of its move");
        let advanced = advance.apply(moving.clone()).unwrap();
        assert_eq!(
            advanced,
            Moving::new(moving.order.clone(), principal(1), moved),
            "at its stage"
        );
        for stage in [moved, Stage::Landed(5), Stage::Stopped] {
            let settled = Moving::new(moving.order.clone(), principal(1), stage);
            assert_eq!(
                Advance::new(3, Stage::Stopped).apply(settled),
                Err(Advanced::Settled(stage)),
                "not again: {stage}"
            );
        }
        let shown: Vec<String> = [Stage::Ordered, moved, Stage::Landed(5), Stage::Stopped]
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(
            shown,
            [
                "ordered",
                "moved, landed at 5 and cleared at 9",
                "landed at 5, and not cleared yet",
                "stopped"
            ],
            "shown"
        );
    }

    /// Every stage, with versions drawn.
    pub(crate) fn stages() -> impl Strategy<Value = Stage> {
        prop_oneof![
            Just(Stage::Ordered),
            (any::<u64>(), any::<u64>())
                .prop_map(|(landed, cleared)| Stage::Moved { landed, cleared }),
            any::<u64>().prop_map(Stage::Landed),
            Just(Stage::Stopped),
        ]
    }

    fn destinations() -> impl Strategy<Value = Destination> {
        prop_oneof![
            Just(Destination::Medium(Medium::Memory)),
            Just(Destination::Medium(Medium::Pages)),
            "[a-z][a-z0-9]{0,8}".prop_map(|name| Destination::Namespace(name.parse().unwrap())),
            "[a-z][a-z0-9]{0,8}"
                .prop_map(|name| Destination::Flush(Flow::new(name.parse().unwrap()))),
        ]
    }

    fn movings() -> impl Strategy<Value = Moving> {
        (
            0..u64::MAX,
            proptest::collection::vec(any::<u8>(), 0..6),
            proptest::option::of(proptest::collection::vec(any::<u8>(), 1..6)),
            destinations(),
            any::<u8>(),
            stages(),
        )
            .prop_filter_map("an empty span", |(serial, start, end, to, seed, stage)| {
                let end = end.map_or(End::Unbounded, |end| {
                    End::Before([start.as_slice(), &end].concat())
                });
                let span = Span::new(start, end)?;
                let given = Move::new(serial, logs(), span, to);
                let by = principal(seed);
                Some(Moving::new(Order::sign(given, &signer(seed)), by, stage))
            })
    }

    proptest! {
        #[test]
        fn moves_roundtrip(
            moving in proptest::collection::vec(movings(), 0..4),
            claimed in any::<bool>(),
        ) {
            let given: BTreeMap<u64, Moving> = moving.into_iter().map(|moving| (moving.order.given.serial, moving)).collect();
            let flushed = given
                .iter()
                .filter(|(_, given)| matches!(given.order.given.to, Destination::Flush(_)))
                .map(|(serial, _)| (*serial, Flushed::default().following(Vec::new())))
                .collect();
            let moves = Moves {
                operator: claimed.then(|| Handover::sign(operator(1, 0), &signer(1))),
                next: u64::MAX,
                given,
                flushed,
            };
            let mut bytes = Vec::new();
            moves.encode(&mut bytes).unwrap();
            let mut reader = oleaph_codec::Reader::new(&bytes);
            prop_assert_eq!(Moves::decode(&mut reader).unwrap(), moves);
            prop_assert!(reader.finish().is_ok());
        }

        #[test]
        fn arbitrary_moves_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..200)) {
            drop(Moves::decode(&mut oleaph_codec::Reader::new(&bytes)));
        }
    }
}
