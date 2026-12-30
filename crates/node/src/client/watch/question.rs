//! What one asks a node about what it keeps of the work it did, and what it
//! answers, as both go between them.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::time::Duration;

use oleaph_codec::{DecodeError, Reader, put_bytes, put_count};
use oleaph_logs::{Found, Later, Moment, Place, Query};
use oleaph_meta::SpaceName;
use oleaph_shard::SpaceId;
use oleaph_statements::{Statement, Summary};

use crate::args::looking::Source;

/// What a node is asked.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Inquiry {
    /// What a space logged: it is told a [`Logged`].
    Logs(Question),
    /// What a space was asked: it is told a [`Counted`].
    Statements(Counting),
    /// To note the values of what a space is asked: it is told nothing.
    Values(Revealing),
    /// What a space logged since it was last asked: it is told a [`News`].
    Tail(Tailing),
}

/// What is told of the logs of a space, by what logged it. What is not asked
/// for but has logs is there with nothing.
pub type Logged = Vec<(Source, Found)>;

/// What is new in the logs of a space, by what logged it, and where to go on
/// from. What logged nothing new is left out.
pub type News = Vec<(Source, Later)>;

/// How often each statement was asked, and what came of it.
pub type Counted = Vec<(Statement, Summary)>;

const LOGS: u8 = 0;
const STATEMENTS: u8 = 1;
const VALUES: u8 = 2;
const TAIL: u8 = 3;

impl Inquiry {
    /// It, as [`Inquiry::decode`] reads it: a tag, then what is asked.
    ///
    /// # Errors
    ///
    /// When a text in it is too long to encode.
    pub fn encode(&self) -> io::Result<Vec<u8>> {
        let (tag, asked) = match self {
            Self::Logs(question) => (LOGS, question.encode()?),
            Self::Statements(counting) => (STATEMENTS, counting.encode()?),
            Self::Values(revealing) => (VALUES, revealing.encode()?),
            Self::Tail(tailing) => (TAIL, tailing.encode()?),
        };
        Ok([vec![tag], asked].concat())
    }

    /// Reads what [`Inquiry::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When it wrote something else.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let read = match reader.read()? {
            LOGS => Self::Logs(Question::decode(&mut reader)?),
            STATEMENTS => Self::Statements(Counting::decode(&mut reader)?),
            VALUES => Self::Values(Revealing::decode(&mut reader)?),
            TAIL => Self::Tail(Tailing::decode(&mut reader)?),
            other => return Err(DecodeError::Tag(other)),
        };
        reader.finish()?;
        Ok(read)
    }
}

/// Since when the statements that a space was asked are asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Counting {
    space: SpaceId,
    /// What the registry knows its controllers by. Only a node of the cluster
    /// may leave it out.
    name: Option<SpaceName>,
    since: Moment,
}

impl Counting {
    /// Those that `space` was asked since `since`. A client has to control it,
    /// and tell its `name`.
    #[must_use]
    pub fn new((space, name): (SpaceId, Option<SpaceName>), since: Moment) -> Self {
        Self { space, name, since }
    }

    /// The space, its name if told, and since when.
    pub(crate) fn into_parts(self) -> (SpaceId, Option<SpaceName>, Moment) {
        (self.space, self.name, self.since)
    }

    fn encode(&self) -> io::Result<Vec<u8>> {
        encode((self.space, self.name.as_ref()), self.since.millis())
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let (space, name, since) = decode(reader)?;
        let since = Moment::from_millis(since);
        Ok(Self { space, name, since })
    }
}

/// `space u32, millis u64, bytes(name)`, which is empty when there is none.
fn encode((space, name): (SpaceId, Option<&SpaceName>), millis: u64) -> io::Result<Vec<u8>> {
    let mut out = space.get().to_le_bytes().to_vec();
    out.extend_from_slice(&millis.to_le_bytes());
    put_bytes(&mut out, name.map_or("", SpaceName::as_str).as_bytes())?;
    Ok(out)
}

/// Reads what [`encode`] wrote.
fn decode(reader: &mut Reader<'_>) -> Result<(SpaceId, Option<SpaceName>, u64), DecodeError> {
    let space = SpaceId::new(reader.read()?);
    let millis = reader.read()?;
    let name = match reader.bytes()? {
        [] => None,
        name => Some(spelled(name)?),
    };
    Ok((space, name, millis))
}

/// For how long the values of what a space is asked are to be noted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Revealing {
    /// The space, and its name as that of a [`Counting`].
    of: (SpaceId, Option<SpaceName>),
    lasting: Duration,
}

impl Revealing {
    /// Those of `space`, for as long as `lasting` from when a node is told. A
    /// client has to control it, and tell its `name`.
    #[must_use]
    pub const fn new(of: (SpaceId, Option<SpaceName>), lasting: Duration) -> Self {
        Self { of, lasting }
    }

    /// The space, its name if told, and for how long.
    pub(crate) fn into_parts(self) -> ((SpaceId, Option<SpaceName>), Duration) {
        (self.of, self.lasting)
    }

    fn encode(&self) -> io::Result<Vec<u8>> {
        let millis = u64::try_from(self.lasting.as_millis()).unwrap_or(u64::MAX);
        let (space, name) = &self.of;
        encode((*space, name.as_ref()), millis)
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let (space, name, millis) = decode(reader)?;
        Ok(Self::new((space, name), Duration::from_millis(millis)))
    }
}

/// How far whoever asks for all that a space logs has read it on a node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tailing {
    /// The space, and its name as that of a [`Counting`].
    of: (SpaceId, Option<SpaceName>),
    /// What logged it: everything there if none is named.
    sources: BTreeSet<Source>,
    /// Where each source is read on from: from its start, if it is not there.
    places: BTreeMap<Source, Place>,
}

impl Tailing {
    /// What `sources` of a space logged after `places`. A client has to
    /// control the space, and tell its name.
    #[must_use]
    pub const fn new(
        of: (SpaceId, Option<SpaceName>),
        sources: BTreeSet<Source>,
        places: BTreeMap<Source, Place>,
    ) -> Self {
        Self {
            of,
            sources,
            places,
        }
    }

    /// The space, and its name if told.
    pub(crate) const fn space(&self) -> (SpaceId, Option<&SpaceName>) {
        (self.of.0, self.of.1.as_ref())
    }

    /// Where `source` is read on from, if it is asked for. Nobody but a node
    /// may ask for the logs of one, and none asks like this.
    pub(crate) fn from(&self, source: &Source) -> Option<Place> {
        let asked = self.sources.is_empty() || self.sources.contains(source);
        let place = || self.places.get(source).copied().unwrap_or(Place::START);
        (asked && *source != Source::Node).then(place)
    }

    /// The space as [`encode`] writes it, a count and each source, a count and
    /// each place after its source.
    fn encode(&self) -> io::Result<Vec<u8>> {
        let mut out = encode(self.space(), 0)?;
        put_count(&mut out, self.sources.len())?;
        for source in &self.sources {
            put_bytes(&mut out, source.to_string().as_bytes())?;
        }
        put_count(&mut out, self.places.len())?;
        for (source, place) in &self.places {
            put_bytes(&mut out, source.to_string().as_bytes())?;
            place.encode(&mut out);
        }
        Ok(out)
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let (space, name, _) = decode(reader)?;
        let sources = (0..reader.read::<u32>()?).map(|_| named(reader));
        let sources = sources.collect::<Result<_, DecodeError>>()?;
        let places =
            (0..reader.read::<u32>()?).map(|_| Ok((named(reader)?, Place::decode(reader)?)));
        let places = places.collect::<Result<_, DecodeError>>()?;
        Ok(Self::new((space, name), sources, places))
    }
}

/// Which logs of a space are asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    space: SpaceId,
    of: Of,
    query: Query,
}

/// Whose logs of a space are asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Of {
    /// Those of one source. A client has to control the space, whose name the
    /// registry knows its controllers by.
    Named(SpaceName, Source),
    /// Those of all, or of the one named, which only a node of the
    /// cluster may ask for. It is told what else has logs too.
    Any(Option<Source>),
}

const ANY: u8 = 0;
const NAMED: u8 = 1;
const ONE: u8 = 2;

impl Question {
    /// What `query` asks for of the logs `of` `space`.
    #[must_use]
    pub const fn new(space: SpaceId, of: Of, query: Query) -> Self {
        Self { space, of, query }
    }

    /// The same of them, but what `query` asks for.
    #[must_use]
    pub fn asking(&self, query: Query) -> Self {
        Self {
            query,
            ..self.clone()
        }
    }

    /// The space, whose logs they are, and what is asked for of them.
    pub(crate) fn into_parts(self) -> (SpaceId, Of, Query) {
        (self.space, self.of, self.query)
    }

    /// `space u32`, then `0`, `1 | bytes(name) | bytes(source)` or
    /// `2 | bytes(source)`, then the query.
    fn encode(&self) -> io::Result<Vec<u8>> {
        let mut out = self.space.get().to_le_bytes().to_vec();
        match &self.of {
            Of::Any(None) => out.push(ANY),
            Of::Any(Some(source)) => {
                out.push(ONE);
                put_bytes(&mut out, source.to_string().as_bytes())?;
            }
            Of::Named(name, source) => {
                out.push(NAMED);
                put_bytes(&mut out, name.as_str().as_bytes())?;
                put_bytes(&mut out, source.to_string().as_bytes())?;
            }
        }
        self.query.encode(&mut out)?;
        Ok(out)
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            space: SpaceId::new(reader.read()?),
            of: match reader.read()? {
                ANY => Of::Any(None),
                ONE => Of::Any(Some(named(reader)?)),
                NAMED => Of::Named(named(reader)?, named(reader)?),
                other => return Err(DecodeError::Tag(other)),
            },
            query: Query::decode(reader)?,
        })
    }
}

/// Reads a length-prefixed name off the front of `reader`.
fn named<N: std::str::FromStr>(reader: &mut Reader<'_>) -> Result<N, DecodeError> {
    spelled(reader.bytes()?)
}

/// The name that `bytes` spell.
fn spelled<N: std::str::FromStr>(bytes: &[u8]) -> Result<N, DecodeError> {
    let text = std::str::from_utf8(bytes).ok();
    text.and_then(|text| text.parse().ok())
        .ok_or(DecodeError::Invalid)
}

/// What a node tells of one thing.
pub(crate) trait Part: Sized {
    /// Appends it, as [`Self::decode`] reads it.
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()>;

    /// Reads what [`Self::encode`] appended.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError>;
}

impl Part for (Source, Found) {
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_bytes(out, self.0.to_string().as_bytes())?;
        self.1.encode(out)
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok((named(reader)?, Found::decode(reader)?))
    }
}

impl Part for (Source, Later) {
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_bytes(out, self.0.to_string().as_bytes())?;
        self.1.encode(out)
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok((named(reader)?, Later::decode(reader)?))
    }
}

impl Part for (Statement, Summary) {
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        self.0.encode(out)?;
        self.1.encode(out)
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok((Statement::decode(reader)?, Summary::decode(reader)?))
    }
}

/// What a node answers to an [`Inquiry`], a `P` for each thing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Told<P> {
    /// What it keeps of what is asked for.
    Found(Vec<P>),
    /// Whoever asks controls no such space, as far as the node can tell.
    Barred,
    /// It could not look, for the reason given.
    Failed(String),
}

const FOUND: u8 = 0;
const BARRED: u8 = 1;
const FAILED: u8 = 2;

impl<P: Part> Told<P> {
    /// It, as [`Told::decode`] reads it: `0 | count u32 | part*`, `1`, or
    /// `2 | bytes(reason)`.
    pub(crate) fn encode(&self) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        match self {
            Self::Found(found) => {
                out.push(FOUND);
                put_count(&mut out, found.len())?;
                found.iter().try_for_each(|part| part.encode(&mut out))?;
            }
            Self::Barred => out.push(BARRED),
            Self::Failed(why) => {
                out.push(FAILED);
                put_bytes(&mut out, why.as_bytes())?;
            }
        }
        Ok(out)
    }

    /// Reads what [`Told::encode`] wrote.
    pub(crate) fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let told = match reader.read()? {
            FOUND => {
                let count = reader.read::<u32>()?;
                let found = (0..count).map(|_| P::decode(&mut reader));
                Self::Found(found.collect::<Result<_, DecodeError>>()?)
            }
            BARRED => Self::Barred,
            FAILED => Self::Failed(String::from_utf8_lossy(reader.bytes()?).into_owned()),
            other => return Err(DecodeError::Tag(other)),
        };
        reader.finish()?;
        Ok(told)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use oleaph_logs::{Found, Later, Moment, Place, Query};
    use oleaph_shard::SpaceId;

    use super::{Counting, Inquiry, Logged, Of, Question, Revealing, Source, Tailing, Told};

    fn shop() -> Of {
        Of::Named("games".parse().unwrap(), "shop".parse().unwrap())
    }

    fn question(of: Of) -> Question {
        Question::new(SpaceId::new(7), of, Query::last(3))
    }

    #[test]
    fn a_question_reads_as_it_was_written() {
        let more = question(shop()).asking(Query::last(4));
        assert_eq!(more.into_parts(), (SpaceId::new(7), shop(), Query::last(4)));
        let counting = |name| {
            let space = (SpaceId::new(7), name);
            Inquiry::Statements(Counting::new(space, Moment::from_millis(5)))
        };
        let revealing = |name| {
            let space = (SpaceId::new(7), name);
            Inquiry::Values(Revealing::new(space, Duration::from_secs(5)))
        };
        let tailing = |sources: &[&str]| {
            let space = (SpaceId::new(7), Some("games".parse().unwrap()));
            let sources = sources.iter().map(|name| name.parse().unwrap());
            let places = [("shop".parse().unwrap(), Place::START)];
            Inquiry::Tail(Tailing::new(space, sources.collect(), places.into()))
        };
        for asked in [
            Inquiry::Logs(question(Of::Any(Some("shop".parse().unwrap())))),
            Inquiry::Logs(question(Of::Any(None))),
            Inquiry::Logs(question(Of::Any(Some(Source::Database)))),
            Inquiry::Logs(question(shop())),
            counting(None),
            counting(Some("games".parse().unwrap())),
            revealing(None),
            revealing(Some("games".parse().unwrap())),
            tailing(&[]),
            tailing(&["shop", "@database"]),
        ] {
            let bytes = asked.encode().unwrap();
            assert_eq!(Inquiry::decode(&bytes), Ok(asked));
            for short in 0..bytes.len() {
                assert!(Inquiry::decode(&bytes[..short]).is_err(), "{short}");
            }
            assert!(Inquiry::decode(&[bytes, vec![0]].concat()).is_err());
        }
        // The first tag is that of the inquiry, and the second follows the id
        // of the space.
        for (tag, none) in [(0, 4), (5, 3)] {
            let asked = Inquiry::Logs(question(Of::Any(None)));
            let mut unknown = asked.encode().unwrap();
            unknown[tag] = none;
            assert!(Inquiry::decode(&unknown).is_err(), "{tag}");
        }
    }

    #[test]
    fn a_source_is_read_on_from_where_it_was() {
        let mut bytes = [0; 20];
        bytes[0] = 9;
        let place = Place::decode(&mut oleaph_codec::Reader::new(&bytes)).unwrap();
        let shop: Source = "shop".parse().unwrap();
        let of = |sources: &[&Source]| {
            let sources = sources.iter().map(|source| (*source).clone()).collect();
            Tailing::new(
                (SpaceId::new(7), None),
                sources,
                [(shop.clone(), place)].into(),
            )
        };
        assert_eq!(of(&[]).from(&shop), Some(place));
        assert_eq!(of(&[]).from(&Source::Database), Some(Place::START));
        assert_eq!(of(&[&shop]).from(&Source::Database), None);
        assert_eq!(of(&[]).from(&Source::Node), None);
        assert_eq!(of(&[&Source::Node]).from(&Source::Node), None);
        let told = Told::Found(vec![(shop, Later::new(Found::default(), place))]);
        assert_eq!(Told::decode(&told.encode().unwrap()), Ok(told));
    }

    #[test]
    fn an_answer_reads_as_it_was_written() {
        let found = |app: &str| (app.parse::<Source>().unwrap(), Found::default());
        let answers: [Told<_>; 4] = [
            Told::Found(Logged::new()),
            Told::Found(vec![found("shop"), found("@database")]),
            Told::Barred,
            Told::Failed("the disk".to_owned()),
        ];
        for told in answers {
            let bytes = told.encode().unwrap();
            assert_eq!(Told::decode(&bytes), Ok(told));
            assert!(Told::<(Source, Found)>::decode(&[bytes, vec![0]].concat()).is_err());
        }
        assert!(Told::<(Source, Found)>::decode(&[]).is_err());
        assert!(Told::<(Source, Found)>::decode(&[9]).is_err());
    }
}
