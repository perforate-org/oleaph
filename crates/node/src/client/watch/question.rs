//! What one asks a node about the logs of an app, and what it answers, as
//! both go between them.

use std::io;

use oleaph_codec::{DecodeError, Reader, put_bytes, put_count};
use oleaph_logs::{Found, Place, Query};
use oleaph_meta::SpaceName;
use oleaph_storage::AppName;

/// Which logs of the apps that run in a place are asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    place: Place,
    of: Of,
    query: Query,
}

/// Whose logs of a space are asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Of {
    /// Those of an app. A client has to control the space, whose name the
    /// registry knows its controllers by.
    App(SpaceName, AppName),
    /// Those of every app, or of the one named, which only a node of the
    /// cluster may ask for. It is told which other apps have logs too.
    Any(Option<AppName>),
}

const ANY: u8 = 0;
const APP: u8 = 1;
const ONE: u8 = 2;

impl Question {
    /// What `query` asks for of the logs `of` apps of `place`.
    #[must_use]
    pub const fn new(place: Place, of: Of, query: Query) -> Self {
        Self { place, of, query }
    }

    /// The same of them, but what `query` asks for.
    #[must_use]
    pub fn asking(&self, query: Query) -> Self {
        Self {
            query,
            ..self.clone()
        }
    }

    /// The place, whose logs they are, and what is asked for of them.
    pub(crate) fn into_parts(self) -> (Place, Of, Query) {
        (self.place, self.of, self.query)
    }

    /// It, as [`Question::decode`] reads it: `bytes(place)`, then `0`,
    /// `1 | bytes(name) | bytes(app)` or `2 | bytes(app)`, then the query.
    ///
    /// # Errors
    ///
    /// When a text in it is too long to encode.
    pub fn encode(&self) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        put_bytes(&mut out, self.place.to_string().as_bytes())?;
        match &self.of {
            Of::Any(None) => out.push(ANY),
            Of::Any(Some(app)) => {
                out.push(ONE);
                put_bytes(&mut out, app.as_str().as_bytes())?;
            }
            Of::App(name, app) => {
                out.push(APP);
                put_bytes(&mut out, name.as_str().as_bytes())?;
                put_bytes(&mut out, app.as_str().as_bytes())?;
            }
        }
        self.query.encode(&mut out)?;
        Ok(out)
    }

    /// Reads what [`Question::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When it wrote something else.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let read = Self {
            place: named(&mut reader)?,
            of: match reader.read()? {
                ANY => Of::Any(None),
                ONE => Of::Any(Some(named(&mut reader)?)),
                APP => Of::App(named(&mut reader)?, named(&mut reader)?),
                other => return Err(DecodeError::Tag(other)),
            },
            query: Query::decode(&mut reader)?,
        };
        reader.finish()?;
        Ok(read)
    }
}

/// Reads a length-prefixed name off the front of `reader`.
fn named<N: std::str::FromStr>(reader: &mut Reader<'_>) -> Result<N, DecodeError> {
    let text = std::str::from_utf8(reader.bytes()?).ok();
    text.and_then(|text| text.parse().ok())
        .ok_or(DecodeError::Invalid)
}

/// What a node answers to a [`Question`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Told {
    /// What it keeps of what is asked for, by app. An app that is not asked
    /// for but has logs is there with nothing.
    Found(Vec<(AppName, Found)>),
    /// Whoever asks controls no such space, as far as the node can tell.
    Barred,
    /// It could not look, for the reason given.
    Failed(String),
}

const FOUND: u8 = 0;
const BARRED: u8 = 1;
const FAILED: u8 = 2;

impl Told {
    /// It, as [`Told::decode`] reads it: `0 | count u32 | (bytes(app) |
    /// found)*`, `1`, or `2 | bytes(reason)`.
    ///
    /// # Errors
    ///
    /// When there is too much to encode.
    pub fn encode(&self) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        match self {
            Self::Found(found) => {
                out.push(FOUND);
                put_count(&mut out, found.len())?;
                for (app, entries) in found {
                    put_bytes(&mut out, app.as_str().as_bytes())?;
                    entries.encode(&mut out)?;
                }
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
    ///
    /// # Errors
    ///
    /// When it wrote something else.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let told = match reader.read()? {
            FOUND => {
                let count = reader.read::<u32>()?;
                let found = (0..count)
                    .map(|_| Ok((named(&mut reader)?, Found::decode(&mut reader)?)))
                    .collect::<Result<_, DecodeError>>();
                Self::Found(found?)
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
    use oleaph_logs::{Found, Place, Query};

    use super::{Of, Question, Told};

    fn shop() -> Of {
        Of::App("games".parse().unwrap(), "shop".parse().unwrap())
    }

    fn games() -> Place {
        Place::Area {
            shard: 90,
            prefix: [0, 0, 0, 0, 0, 0, 0, 7].into(),
        }
    }

    fn question(of: Of) -> Question {
        Question::new(games(), of, Query::last(3))
    }

    #[test]
    fn a_question_reads_as_it_was_written() {
        let more = question(shop()).asking(Query::last(4));
        assert_eq!(more.into_parts(), (games(), shop(), Query::last(4)));
        let one = question(Of::Any(Some("shop".parse().unwrap())));
        assert_eq!(Question::decode(&one.encode().unwrap()), Ok(one));
        let mut unknown = question(Of::Any(None)).encode().unwrap();
        assert_eq!(Question::decode(&unknown), Ok(question(Of::Any(None))));
        // The tag follows the place and its length.
        let tag = games().to_string().len() + 4;
        assert_eq!(std::mem::replace(&mut unknown[tag], 3), 0);
        assert!(Question::decode(&unknown).is_err());
        let bytes = question(shop()).encode().unwrap();
        assert_eq!(Question::decode(&bytes), Ok(question(shop())));
        for short in 0..bytes.len() {
            assert!(Question::decode(&bytes[..short]).is_err(), "{short}");
        }
        assert!(Question::decode(&[bytes, vec![0]].concat()).is_err());
    }

    #[test]
    fn an_answer_reads_as_it_was_written() {
        let answers = [
            Told::Found(Vec::new()),
            Told::Found(vec![
                ("shop".parse().unwrap(), Found::default()),
                ("site".parse().unwrap(), Found::default()),
            ]),
            Told::Barred,
            Told::Failed("the disk".to_owned()),
        ];
        for told in answers {
            let bytes = told.encode().unwrap();
            assert_eq!(Told::decode(&bytes), Ok(told));
            assert!(Told::decode(&[bytes, vec![0]].concat()).is_err());
        }
        assert!(Told::decode(&[]).is_err());
        assert!(Told::decode(&[9]).is_err());
    }
}
