//! What one asks a node about the logs of an app, and what it answers, as
//! both go between them.

use std::io;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_logs::{Found, Owner, Query};
use oleaph_meta::SpaceName;
use oleaph_shard::SpaceId;
use oleaph_storage::AppName;

/// Which logs of an app of a space are asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    space: SpaceId,
    name: SpaceName,
    app: AppName,
    query: Query,
}

impl Question {
    /// What `query` asks for of the logs of `app`, which runs in the space
    /// with this id and name.
    #[must_use]
    pub fn new((space, name): (SpaceId, SpaceName), app: AppName, query: Query) -> Self {
        Self {
            space,
            name,
            app,
            query,
        }
    }

    /// The same of the app, but what `query` asks for.
    #[must_use]
    pub fn asking(&self, query: Query) -> Self {
        Self {
            query,
            ..self.clone()
        }
    }

    /// The space, whose logs they are, if an app may have such a name, and
    /// what is asked for of them.
    pub(crate) fn into_parts(self) -> ((SpaceId, SpaceName), Option<Owner>, Query) {
        let owner = Owner::new(self.space.get().into(), self.app.as_str());
        ((self.space, self.name), owner, self.query)
    }

    /// It, as [`Question::decode`] reads it:
    /// `space u32 | bytes(name) | bytes(app) | query`.
    ///
    /// # Errors
    ///
    /// When a text in it is too long to encode.
    pub fn encode(&self) -> io::Result<Vec<u8>> {
        let mut out = self.space.get().to_le_bytes().to_vec();
        put_bytes(&mut out, self.name.as_str().as_bytes())?;
        put_bytes(&mut out, self.app.as_str().as_bytes())?;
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
            space: SpaceId::new(reader.read()?),
            name: named(&mut reader)?,
            app: named(&mut reader)?,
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
    /// What it keeps of what is asked for.
    Found(Found),
    /// Whoever asks controls no such space, as far as the node can tell.
    Barred,
    /// It could not look, for the reason given.
    Failed(String),
}

const FOUND: u8 = 0;
const BARRED: u8 = 1;
const FAILED: u8 = 2;

impl Told {
    /// It, as [`Told::decode`] reads it: `0 | found`, `1`, or
    /// `2 | bytes(reason)`.
    ///
    /// # Errors
    ///
    /// When there is too much to encode.
    pub fn encode(&self) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        match self {
            Self::Found(found) => {
                out.push(FOUND);
                found.encode(&mut out)?;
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
            FOUND => Self::Found(Found::decode(&mut reader)?),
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
    use oleaph_logs::{Found, Owner, Query};
    use oleaph_shard::SpaceId;

    use super::{Question, Told};

    fn question() -> Question {
        let space = (SpaceId::new(7), "games".parse().unwrap());
        Question::new(space, "shop".parse().unwrap(), Query::last(3))
    }

    #[test]
    fn a_question_reads_as_it_was_written() {
        let bytes = question().encode().unwrap();
        assert_eq!(Question::decode(&bytes), Ok(question()));
        let more = question().asking(Query::last(4));
        assert_ne!(more, question());
        let (space, owner, query) = more.into_parts();
        assert_eq!(space, (SpaceId::new(7), "games".parse().unwrap()));
        assert_eq!(owner, Owner::new(7, "shop"));
        assert_eq!(query, Query::last(4));
        for short in 0..bytes.len() {
            assert!(Question::decode(&bytes[..short]).is_err(), "{short}");
        }
        assert!(Question::decode(&[bytes, vec![0]].concat()).is_err());
    }

    #[test]
    fn an_answer_reads_as_it_was_written() {
        let answers = [
            Told::Found(Found::default()),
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
