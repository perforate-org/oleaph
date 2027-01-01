//! What is said of what is declared, for people to read.

use std::collections::BTreeMap;

use oleaph_codec::{DecodeError, Reader, put_bytes, put_count};
use oleaph_data::PropertyId;

use super::Rows;
use super::view::routine::Callee;
use crate::catalog::index::IndexId;
use crate::catalog::name::Name;

/// What something may be said of.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[expect(
    clippy::exhaustive_enums,
    reason = "whoever tells of them has to know all"
)]
pub enum Subject {
    /// The table of these rows.
    Table(Rows),
    /// Its column for this property.
    Column(Rows, PropertyId),
    /// The key, the reference or the condition that it has by this name.
    Rule(Rows, Name),
    /// An index, of a table or not.
    Index(IndexId),
    /// The sequence that is called this.
    Sequence(Name),
    /// The view that is called this.
    View(Name),
    /// The enumerated type that is called this.
    Type(Name),
    /// The schema that is called this.
    Schema(Name),
    /// The function that this tells from all others.
    Function(Callee),
}

const TABLE: u8 = 0;
const COLUMN: u8 = 1;
const RULE: u8 = 2;
const INDEX: u8 = 3;
const SEQUENCE: u8 = 4;
const VIEW: u8 = 5;
const TYPE: u8 = 6;
const SCHEMA: u8 = 7;
const FUNCTION: u8 = 8;

impl Subject {
    /// Appends `tag u8`, and `rows u8 | label u16`, and with that `property u16`
    /// or `name`, or `index u32`, or `name`, or a [callee](Callee::encode).
    fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        let mut put = |tag: u8, rows: Rows| {
            out.extend_from_slice(&[tag, rows.tag()]);
            out.extend_from_slice(&rows.number().to_le_bytes());
        };
        match self {
            Self::Table(rows) => put(TABLE, *rows),
            Self::Column(rows, property) => {
                put(COLUMN, *rows);
                out.extend_from_slice(&property.get().to_le_bytes());
            }
            Self::Rule(rows, name) => {
                put(RULE, *rows);
                name.encode(out)?;
            }
            Self::Index(id) => {
                out.push(INDEX);
                out.extend_from_slice(&id.get().to_le_bytes());
            }
            Self::Sequence(name) => {
                out.push(SEQUENCE);
                name.encode(out)?;
            }
            Self::View(name) => {
                out.push(VIEW);
                name.encode(out)?;
            }
            Self::Type(name) => {
                out.push(TYPE);
                name.encode(out)?;
            }
            Self::Schema(name) => {
                out.push(SCHEMA);
                name.encode(out)?;
            }
            Self::Function(callee) => {
                out.push(FUNCTION);
                callee.encode(out)?;
            }
        }
        Ok(())
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(match reader.read::<u8>()? {
            TABLE => Self::Table(rows(reader)?),
            COLUMN => Self::Column(rows(reader)?, PropertyId::new(reader.read()?)),
            RULE => Self::Rule(rows(reader)?, Name::decode(reader)?),
            INDEX => Self::Index(IndexId::decode(reader)?),
            SEQUENCE => Self::Sequence(Name::decode(reader)?),
            VIEW => Self::View(Name::decode(reader)?),
            TYPE => Self::Type(Name::decode(reader)?),
            SCHEMA => Self::Schema(Name::decode(reader)?),
            FUNCTION => Self::Function(Callee::decode(reader)?),
            other => return Err(DecodeError::Tag(other)),
        })
    }
}

/// The rows that `tag u8 | label u16` at the front of `reader` say.
fn rows(reader: &mut Reader<'_>) -> Result<Rows, DecodeError> {
    let rows = Rows::of(reader.read()?, reader.read()?);
    rows.ok_or(DecodeError::Invalid)
}

/// What is said, and of what.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Comments(BTreeMap<Subject, Box<str>>);

impl Comments {
    /// Each, with what it is said of.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&Subject, &str)> {
        self.0.iter().map(|(subject, text)| (subject, &**text))
    }

    /// These, but for `text` of `subject`, or nothing.
    pub(crate) fn with(&self, subject: &Subject, text: Option<&str>) -> Self {
        let mut next = self.clone();
        let _before = match text {
            Some(text) => next.0.insert(subject.clone(), text.into()),
            None => next.0.remove(subject),
        };
        next
    }

    /// These, where what is said of `subject` is said of `now` instead.
    pub(crate) fn moved(&self, subject: &Subject, now: Subject) -> Self {
        let mut next = self.clone();
        if let Some(text) = next.0.remove(subject) {
            let _before = next.0.insert(now, text);
        }
        next
    }

    /// Those of something that `is_there`; `None` when all are.
    pub(crate) fn only(&self, is_there: impl Fn(&Subject) -> bool) -> Option<Self> {
        let is_whole = self.0.keys().all(&is_there);
        (!is_whole).then(|| {
            let there = self.0.iter().filter(|(subject, _)| is_there(subject));
            let there = there.map(|(subject, text)| (subject.clone(), text.clone()));
            Self(there.collect())
        })
    }

    /// Appends `count u32 | (subject | text)*`, the subjects ascending.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        put_count(out, self.0.len())?;
        for (subject, text) in &self.0 {
            subject.encode(out)?;
            put_bytes(out, text.as_bytes())?;
        }
        Ok(())
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut comments = Self::default();
        for _ in 0..reader.read::<u32>()? {
            let subject = Subject::decode(reader)?;
            let text = std::str::from_utf8(reader.bytes()?);
            let text = text.map_err(|_| DecodeError::Invalid)?;
            let last = comments.0.last_key_value();
            if text.is_empty() || last.is_some_and(|(last, _)| *last >= subject) {
                return Err(DecodeError::Invalid);
            }
            let _none = comments.0.insert(subject, text.into());
        }
        Ok(comments)
    }
}

#[cfg(test)]
mod tests {
    use lara_graph::{EdgeLabel, NodeLabel};
    use leaph_gql::ast::ValueType;
    use oleaph_codec::{DecodeError, Reader};
    use oleaph_data::PropertyId;

    use super::{Comments, Subject};
    use crate::catalog::index::IndexId;
    use crate::catalog::name::Name;
    use crate::catalog::table::Rows;
    use crate::catalog::table::view::routine::Callee;

    /// What reads as an index that has `number`.
    fn index(number: u32) -> IndexId {
        let bytes = number.to_le_bytes();
        IndexId::decode(&mut Reader::new(&bytes)).unwrap()
    }

    /// One of each, in the order that they are kept in.
    fn subjects() -> [Subject; 10] {
        let (nodes, edges) = (
            Rows::Nodes(NodeLabel::new(7)),
            Rows::Edges(EdgeLabel::new(7)),
        );
        let name = || Name::new("s").unwrap();
        [
            Subject::Table(nodes),
            Subject::Table(edges),
            Subject::Column(edges, PropertyId::new(300)),
            Subject::Rule(nodes, name()),
            Subject::Index(index(70_000)),
            Subject::Sequence(name()),
            Subject::View(name()),
            Subject::Type(name()),
            Subject::Schema(name()),
            Subject::Function(Callee::new(name(), [&ValueType::Date, &ValueType::Date]).unwrap()),
        ]
    }

    /// What `bytes` are of, all of them.
    fn read(bytes: &[u8]) -> Result<Comments, DecodeError> {
        let mut reader = Reader::new(bytes);
        let comments = Comments::decode(&mut reader)?;
        reader.finish()?;
        Ok(comments)
    }

    #[test]
    fn comments_are_what_their_bytes_say() {
        let mut comments = Comments::default();
        for (nth, subject) in subjects().iter().enumerate() {
            comments = comments.with(subject, Some(&format!("no. {nth}")));
            let mut bytes = Vec::new();
            comments.encode(&mut bytes).unwrap();
            assert_eq!(read(&bytes).as_ref(), Ok(&comments));
            for end in 0..bytes.len() {
                assert!(read(&bytes[..end]).is_err(), "{end} of {bytes:?}");
            }
        }
        let kept: Vec<_> = comments
            .iter()
            .map(|(subject, _)| subject.clone())
            .collect();
        assert_eq!(kept, subjects());
    }

    #[test]
    fn nothing_is_said_twice_or_with_no_text() {
        let [table, ..] = subjects();
        let mut one = Vec::new();
        let comments = Comments::default().with(&table, Some("x"));
        comments.encode(&mut one).unwrap();
        let (_, each) = one.split_at(4);
        let twice = [&2_u32.to_le_bytes(), each, each].concat();
        assert_eq!(read(&twice), Err(DecodeError::Invalid));
        let mut none = Vec::new();
        let empty = Comments::default().with(&table, Some(""));
        empty.encode(&mut none).unwrap();
        assert_eq!(read(&none), Err(DecodeError::Invalid));
        let mut other = one.clone();
        other[4] = 9;
        assert_eq!(read(&other), Err(DecodeError::Tag(9)));
    }
}
