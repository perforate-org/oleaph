//! Reads of a shard's graph and keys as of a moment on the clock the
//! shards share,
//! as [`Call::AsOf`](super::Call::AsOf) asks for them.
//!
//! ```text
//! as-of     = u64(moment) count u32 look*
//! look      = 1 graph-read | 2 roster | 3 bytes(key) | 4 bytes(fragment)
//!           | 5 u32(vgp) | 6 walk | 7 common
//!           | 8 sweep | 9 roster | 10 bytes(question)
//!           | 11 span count u32 bytes(key)* | 12 roster
//! found     = count u32 sight*
//! walk      = count u32 step* count u32 vertex*
//! sight     = 1 finding | 2 page | 3 value | 4 bytes(carried)
//!           | 5 shard u64(version) | 6 walked
//!           | 8 swept | 9 u64 | 11 u64(version)
//! walked    = u32(taken) finding
//! sweep     = window
//! swept     = count u32 (bytes(key) bytes(value))* value(next)
//! unsettled = 1 open u64(closed) | 2 forgotten
//! ```
//!
//! `step` is as [`Step::encode`] writes it, `common` as [`Common::encode`]
//! and `finding` as [`found`](oleaph_graph::found) does.

use std::io;

use oleaph_codec::{DecodeError, Reader};
use oleaph_graph::{
    Ask as _, Common, Finding, Found, GlobalVertexId, GraphRead, Neighbors, Refusal, Roster, Step,
    found,
};
use oleaph_shard::Shard;
use oleaph_storage::{Deadline, Lifetime, Quota, Span, Unsettled, Version, Window};

use super::places::Swept;
use super::places::pairs::{put_value, read_value};
use super::{AS_OF, MOST_LATEST, THEN, UNSETTLED, put_bytes, put_count};

const VERTEX: u8 = 1;
const VERTICES: u8 = 2;
const VALUE: u8 = 3;
const ROWS: u8 = 4;
const START: u8 = 5;
const WALK: u8 = 6;
const COMMON: u8 = 7;
const SWEEP: u8 = 8;
const COUNT: u8 = 9;
const QUERY: u8 = 10;
const MIND: u8 = 11;
const LIFETIME: u8 = 12;
const GONE: u8 = 13;
const TIED: u8 = 14;

const OPEN: u8 = 1;
const FORGOTTEN: u8 = 2;

/// One read as of a moment.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Look {
    /// Of a vertex: a [`Sight::Vertex`].
    Vertex(GraphRead),
    /// Of which vertices there are: a [`Sight::Vertices`], a page of them.
    Vertices(Roster),
    /// Of what a key holds: a [`Sight::Value`].
    Value(Vec<u8>),
    /// Of how long that is there: a [`Sight::Lifetime`].
    Lifetime(Vec<u8>),
    /// Of how far the shard takes some rows of a query: a [`Sight::Rows`].
    /// The bytes are of a [`Fragment`](oleaph_gql::Fragment) whose rows all
    /// want partitions that the shard holds.
    Rows(Vec<u8>),
    /// Of where a transaction starts that read the shard, which holds this
    /// key, as of the moment: a [`Sight::Start`].
    Start(Vec<u8>),
    /// Of how far some hops lead from vertices that the shard holds: a
    /// [`Sight::Walked`].
    Walk(Walk),
    /// Of what one hop leads to from both of two vertices, which the shard
    /// holds: a [`Sight::Vertex`] of [`Neighbors`](oleaph_graph::Neighbors).
    Common(Common),
    /// Of the entries of a span, the first of whose keys the shard holds: a
    /// [`Sight::Swept`].
    Sweep(Window),
    /// Of how many vertices there are, all that the roster would list a page
    /// after another: a [`Sight::Count`].
    Count(Roster),
    /// Of what a whole query comes to, all of whose space the shard holds: a
    /// [`Sight::Rows`]. The bytes are of a [`Question`](oleaph_gql::Question).
    Query(Vec<u8>),
    /// Of which vertices of those that the roster lists have an edge: a
    /// [`Sight::Vertices`], a page of them. What was changed since may count or
    /// not.
    Tied(Roster),
    /// Of nothing that a span holds: whoever has it watched hears once any of
    /// that changes. A [`Sight::Minded`].
    Mind(Mind),
}

/// A span whose changes somebody wants to hear of, without reading it: all of
/// it is on one shard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mind {
    span: Span,
    ends: Vec<Vec<u8>>,
}

impl Mind {
    /// `span`. That what one of `ends`, some of its keys, holds is gone by
    /// itself is a change too.
    #[must_use]
    pub const fn new(span: Span, ends: Vec<Vec<u8>>) -> Self {
        Self { span, ends }
    }

    /// The span.
    #[must_use]
    pub const fn span(&self) -> &Span {
        &self.span
    }

    /// The keys of it whose lifetimes count.
    pub(crate) fn ends(&self) -> &[Vec<u8>] {
        &self.ends
    }

    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        self.span.encode(out)?;
        put_count(out, self.ends.len())?;
        self.ends.iter().try_for_each(|key| put_bytes(out, key))
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let span = Span::decode(reader)?;
        let count = reader.read::<u32>()?;
        if usize::try_from(count).map_or(true, |count| count > MOST_LATEST) {
            return Err(DecodeError::Invalid);
        }
        let ends = (0..count).map(|_| Ok(reader.bytes()?.to_vec()));
        let ends = ends.collect::<Result<_, DecodeError>>()?;
        Ok(Self { span, ends })
    }
}

/// Hops one after another, from some vertices on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Walk {
    starts: Vec<GlobalVertexId>,
    steps: Vec<Step>,
}

impl Walk {
    /// Where `steps` lead from `starts`, at most [`MOST_LATEST`] of them.
    #[must_use]
    pub const fn new(starts: Vec<GlobalVertexId>, steps: Vec<Step>) -> Self {
        Self { starts, steps }
    }

    /// Where it starts.
    pub(crate) fn starts(&self) -> &[GlobalVertexId] {
        &self.starts
    }

    /// The hops, in their order.
    pub(crate) fn steps(&self) -> &[Step] {
        &self.steps
    }

    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_count(out, self.steps.len())?;
        for step in &self.steps {
            step.encode(out);
        }
        found::encode_page(&self.starts, out).map_err(io::Error::other)
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let steps = (0..reader.read::<u32>()?)
            .map(|_| Step::decode(reader))
            .collect::<Result<_, _>>()?;
        let starts = found::decode_page(reader)?;
        Ok(Self { starts, steps })
    }
}

/// The vertices reached, or why the graph read none of one on the way.
pub(crate) type Reached = Result<Vec<GlobalVertexId>, Refusal>;

/// How far a [`Walk`] was taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Walked {
    taken: u32,
    found: Finding,
}

impl Walked {
    /// The first `taken` hops, which lead to `reached`, each vertex once.
    #[must_use]
    pub fn new(taken: u32, reached: Result<Vec<GlobalVertexId>, Refusal>) -> Self {
        let found = reached.map(Found::Neighbors);
        Self { taken, found }
    }

    /// The vertices it came to, and those of `steps`, the walk's, that are
    /// left to take. `None` when it is no answer to the walk: it took none
    /// of them, or more than there are, or came to no vertices.
    pub(crate) fn into_reached(self, steps: &[Step]) -> Option<(Reached, &[Step])> {
        let taken = usize::try_from(self.taken).ok()?;
        let left = steps.get(taken..).filter(|_| taken > 0)?;
        let reached = match self.found {
            Ok(found) => Ok(Neighbors::found(found)?),
            Err(refusal) => Err(refusal),
        };
        Some((reached, left))
    }

    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&self.taken.to_le_bytes());
        found::encode(&self.found, out).map_err(io::Error::other)
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            taken: reader.read()?,
            found: found::decode(reader)?,
        })
    }
}

/// What a [`Look`] finds.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Sight {
    /// What the graph read of the vertex.
    Vertex(Finding),
    /// The vertices, ascending; [`Roster::rest`] tells what is left.
    Vertices(Vec<GlobalVertexId>),
    /// The value, if the key held one.
    Value(Option<Vec<u8>>),
    /// How long the value is there, if the key held one.
    Lifetime(Option<Lifetime>),
    /// Where the rows came to: the bytes of a
    /// [`Carried`](oleaph_gql::Carried).
    Rows(Vec<u8>),
    /// The shard, and the last version of which all was read: what was
    /// read stands if nothing past that wrote it.
    Start {
        /// The shard as it is now.
        shard: Shard,
        /// The version.
        at: Version,
    },
    /// How far the shard took the hops, and where to.
    Walked(Walked),
    /// The entries, and where the rest is.
    Swept(Swept),
    /// How many vertices there are.
    Count(u64),
    /// The last version of which all is seen: what is read from then on is to
    /// be of that at least, for no change to be missed.
    Minded(Version),
}

impl Look {
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Vertex(read) => {
                out.push(VERTEX);
                read.encode(out);
            }
            Self::Vertices(roster) => {
                out.push(VERTICES);
                roster.encode(out);
            }
            Self::Value(key) => {
                out.push(VALUE);
                put_bytes(out, key)?;
            }
            Self::Lifetime(key) => {
                out.push(LIFETIME);
                put_bytes(out, key)?;
            }
            Self::Rows(fragment) => {
                out.push(ROWS);
                put_bytes(out, fragment)?;
            }
            Self::Start(key) => {
                out.push(START);
                put_bytes(out, key)?;
            }
            Self::Walk(walk) => {
                out.push(WALK);
                walk.encode(out)?;
            }
            Self::Common(common) => {
                out.push(COMMON);
                common.encode(out);
            }
            Self::Sweep(window) => {
                out.push(SWEEP);
                window.encode(out)?;
            }
            Self::Count(roster) => {
                out.push(COUNT);
                roster.encode(out);
            }
            Self::Query(question) => {
                out.push(QUERY);
                put_bytes(out, question)?;
            }
            Self::Tied(roster) => {
                out.push(TIED);
                roster.encode(out);
            }
            Self::Mind(mind) => {
                out.push(MIND);
                mind.encode(out)?;
            }
        }
        Ok(())
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            VERTEX => Ok(Self::Vertex(GraphRead::decode(reader)?)),
            VERTICES => Ok(Self::Vertices(Roster::decode(reader)?)),
            VALUE => Ok(Self::Value(reader.bytes()?.to_vec())),
            LIFETIME => Ok(Self::Lifetime(reader.bytes()?.to_vec())),
            ROWS => Ok(Self::Rows(reader.bytes()?.to_vec())),
            START => Ok(Self::Start(reader.bytes()?.to_vec())),
            WALK => Ok(Self::Walk(Walk::decode(reader)?)),
            COMMON => Ok(Self::Common(Common::decode(reader)?)),
            SWEEP => Ok(Self::Sweep(Window::decode(reader)?)),
            COUNT => Ok(Self::Count(Roster::decode(reader)?)),
            QUERY => Ok(Self::Query(reader.bytes()?.to_vec())),
            MIND => Ok(Self::Mind(Mind::decode(reader)?)),
            TIED => Ok(Self::Tied(Roster::decode(reader)?)),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

impl Sight {
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Vertex(found) => {
                out.push(VERTEX);
                found::encode(found, out).map_err(io::Error::other)
            }
            Self::Vertices(page) => {
                out.push(VERTICES);
                found::encode_page(page, out).map_err(io::Error::other)
            }
            Self::Value(value) => {
                out.push(VALUE);
                put_value(out, value.as_deref())
            }
            Self::Lifetime(None) => {
                out.push(GONE);
                Ok(())
            }
            Self::Lifetime(Some(lifetime)) => {
                out.push(LIFETIME);
                lifetime.encode(out);
                Ok(())
            }
            Self::Rows(carried) => {
                out.push(ROWS);
                put_bytes(out, carried)
            }
            Self::Start { shard, at } => {
                out.push(START);
                shard.encode(out)?;
                out.extend_from_slice(&at.get().to_le_bytes());
                Ok(())
            }
            Self::Walked(walked) => {
                out.push(WALK);
                walked.encode(out)
            }
            Self::Swept(swept) => {
                out.push(SWEEP);
                swept.encode(out)
            }
            Self::Count(count) => {
                out.push(COUNT);
                out.extend_from_slice(&count.to_le_bytes());
                Ok(())
            }
            Self::Minded(at) => {
                out.push(MIND);
                out.extend_from_slice(&at.get().to_le_bytes());
                Ok(())
            }
        }
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            VERTEX => Ok(Self::Vertex(found::decode(reader)?)),
            VERTICES => Ok(Self::Vertices(found::decode_page(reader)?)),
            VALUE => Ok(Self::Value(read_value(reader)?)),
            LIFETIME => Ok(Self::Lifetime(Some(Lifetime::decode(reader)?))),
            GONE => Ok(Self::Lifetime(None)),
            ROWS => Ok(Self::Rows(reader.bytes()?.to_vec())),
            START => Ok(Self::Start {
                shard: Shard::decode(reader)?,
                at: Version::new(reader.read()?),
            }),
            WALK => Ok(Self::Walked(Walked::decode(reader)?)),
            SWEEP => Ok(Self::Swept(Swept::decode(reader)?)),
            COUNT => Ok(Self::Count(reader.read()?)),
            MIND => Ok(Self::Minded(Version::new(reader.read()?))),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// Reads of a shard, all as of one moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AsOf {
    moment: Deadline,
    looks: Vec<Look>,
    quota: Quota,
}

impl AsOf {
    /// `looks` as of `moment`; at most [`MOST_LATEST`] of them.
    #[must_use]
    pub const fn new(moment: Deadline, looks: Vec<Look>) -> Self {
        Self {
            moment,
            looks,
            quota: Quota::MOST,
        }
    }

    /// The same, whose values are to fit `quota`: when they come to more, the
    /// shard refuses it ([`TooMuch`](oleaph_storage::Failure::TooMuch)) as soon as
    /// they do.
    #[must_use]
    pub fn within(self, quota: Quota) -> Self {
        Self { quota, ..self }
    }

    /// How much its values may come to.
    pub(super) const fn quota(&self) -> Quota {
        self.quota
    }

    /// Appends the reads, tagged.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.push(AS_OF);
        out.extend_from_slice(&self.moment.nanos().to_le_bytes());
        out.extend_from_slice(&self.quota.bytes().to_le_bytes());
        put_count(out, self.looks.len())?;
        self.looks.iter().try_for_each(|look| look.encode(out))
    }

    /// Reads what [`AsOf::encode`] wrote past its tag.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let moment = Deadline::from_nanos(reader.read()?);
        let quota = Quota::of(reader.read()?);
        let count = reader.read::<u32>()?;
        if usize::try_from(count).map_or(true, |count| count > MOST_LATEST) {
            return Err(DecodeError::Invalid);
        }
        let looks = (0..count)
            .map(|_| Look::decode(reader))
            .collect::<Result<_, _>>()?;
        Ok(Self {
            moment,
            looks,
            quota,
        })
    }

    /// The moment the shard is read as of.
    #[must_use]
    pub const fn moment(&self) -> Deadline {
        self.moment
    }

    /// The reads, in their order.
    #[must_use]
    pub fn looks(&self) -> &[Look] {
        &self.looks
    }
}

/// Appends what each look found, tagged.
pub(super) fn put_found(out: &mut Vec<u8>, found: &[Sight]) -> io::Result<()> {
    out.push(THEN);
    put_sights(out, found)
}

/// Appends how many `found` are, and each.
pub(super) fn put_sights(out: &mut Vec<u8>, found: &[Sight]) -> io::Result<()> {
    put_count(out, found.len())?;
    found.iter().try_for_each(|sight| sight.encode(out))
}

/// Reads what [`put_sights`] wrote.
pub(super) fn read_sights(reader: &mut Reader<'_>) -> Result<Vec<Sight>, DecodeError> {
    let mut found = Vec::new();
    for _ in 0..reader.read::<u32>()? {
        found.push(Sight::decode(reader)?);
    }
    Ok(found)
}

/// Appends `unsettled`, tagged.
pub(super) fn put_unsettled(out: &mut Vec<u8>, unsettled: Unsettled) {
    out.push(UNSETTLED);
    match unsettled {
        Unsettled::Open { closed } => {
            out.push(OPEN);
            out.extend_from_slice(&closed.nanos().to_le_bytes());
        }
        Unsettled::Forgotten | _ => out.push(FORGOTTEN),
    }
}

/// Reads what [`put_unsettled`] wrote past its tag.
pub(super) fn read_unsettled(reader: &mut Reader<'_>) -> Result<Unsettled, DecodeError> {
    match reader.read::<u8>()? {
        OPEN => Ok(Unsettled::Open {
            closed: Deadline::from_nanos(reader.read()?),
        }),
        FORGOTTEN => Ok(Unsettled::Forgotten),
        other => Err(DecodeError::Tag(other)),
    }
}
