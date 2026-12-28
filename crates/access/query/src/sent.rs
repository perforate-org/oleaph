//! Queries on their way to the node that runs them, and what it says of
//! them.
//!
//! ```text
//! sent   = errand count u32 (text count u32 (bytes(name) bytes(value))*)*
//! report = 1 count u32 answer* | 2 outrun | 3 declined | 4 unknown
//!        | 5 alike
//! ```

use std::collections::BTreeMap;
use std::io;

use oleaph_client::Errand;
use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_gql::{Answer, Parsed, Text, Value};

/// A query and its parameters.
pub(crate) type Asked<'a> = (Parsed, &'a BTreeMap<String, Value>);

/// A query as it is written and its parameters.
type Written = (Text, BTreeMap<String, Value>);

const DONE: u8 = 1;
const OUTRUN: u8 = 2;
const DECLINED: u8 = 3;
const UNKNOWN: u8 = 4;
const ALIKE: u8 = 5;

/// `errand` and the queries `asked` that it runs, one after another.
pub(crate) fn encode(errand: &Errand, asked: &[Asked<'_>]) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    errand.encode(&mut out);
    put_count(&mut out, asked.len())?;
    for (parsed, parameters) in asked {
        parsed.text().encode(&mut out)?;
        put_count(&mut out, parameters.len())?;
        for (name, value) in *parameters {
            put_bytes(&mut out, name.as_bytes())?;
            let value = value.to_binary_bytes().map_err(io::Error::other)?;
            put_bytes(&mut out, &value)?;
        }
    }
    Ok(out)
}

/// Reads what [`encode`] wrote, all of `bytes`.
pub(crate) fn decode(bytes: &[u8]) -> Result<(Errand, Vec<Written>), DecodeError> {
    let mut reader = Reader::new(bytes);
    let errand = Errand::decode(&mut reader)?;
    let texts = (0..reader.read::<u32>()?).map(|_| {
        let text = Text::decode(&mut reader)?;
        let parameters = (0..reader.read::<u32>()?).map(|_| {
            let name = read_text(&mut reader)?;
            let value = Value::from_binary_bytes(reader.bytes()?);
            Ok((name, value.map_err(|_| DecodeError::Invalid)?))
        });
        Ok((text, parameters.collect::<Result<_, _>>()?))
    });
    let texts = texts.collect::<Result<_, _>>()?;
    reader.finish()?;
    Ok((errand, texts))
}

/// What a node says of the queries it was sent.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Report {
    /// They ran and what they change is changed: their answers.
    Done(Vec<Answer>),
    /// Other work came first: nothing is changed, and they may run again.
    Outrun,
    /// There are edges like those that they add: nothing is changed, and they
    /// may run again for others that are told apart.
    Alike,
    /// Nothing is changed. Whoever sent them does well to run them itself,
    /// which tells why if they cannot run at all.
    Declined,
    /// It does not know whether anything is changed.
    Unknown,
}

impl Report {
    pub(crate) fn encode(&self) -> io::Result<Vec<u8>> {
        Ok(match self {
            Self::Done(answers) => {
                let mut out = vec![DONE];
                put_count(&mut out, answers.len())?;
                answers
                    .iter()
                    .try_for_each(|answer| answer.encode(&mut out))?;
                out
            }
            Self::Outrun => vec![OUTRUN],
            Self::Alike => vec![ALIKE],
            Self::Declined => vec![DECLINED],
            Self::Unknown => vec![UNKNOWN],
        })
    }

    /// Reads what [`Self::encode`] wrote, all of `bytes`.
    pub(crate) fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let report = match reader.read::<u8>()? {
            DONE => {
                let answers = (0..reader.read::<u32>()?).map(|_| Answer::decode(&mut reader));
                Self::Done(answers.collect::<Result<_, _>>()?)
            }
            OUTRUN => Self::Outrun,
            ALIKE => Self::Alike,
            DECLINED => Self::Declined,
            UNKNOWN => Self::Unknown,
            tag => return Err(DecodeError::Tag(tag)),
        };
        reader.finish()?;
        Ok(report)
    }
}

fn put_count(out: &mut Vec<u8>, count: usize) -> io::Result<()> {
    let count = u32::try_from(count).map_err(io::Error::other)?;
    out.extend_from_slice(&count.to_le_bytes());
    Ok(())
}

fn read_text(reader: &mut Reader<'_>) -> Result<String, DecodeError> {
    let text = str::from_utf8(reader.bytes()?).map_err(|_| DecodeError::Invalid)?;
    Ok(text.to_owned())
}

#[cfg(test)]
mod tests {
    use oleaph_codec::DecodeError;
    use oleaph_gql::{Answer, ResultColumn, Value};

    use super::{Report, decode};

    #[test]
    fn a_report_comes_back_as_it_was() {
        let answer = Answer::new(
            ["a", "b"]
                .map(|name| ResultColumn::new(name.to_owned()))
                .to_vec(),
            vec![vec![Value::Uint64(1), Value::Null]; 2],
        );
        for report in [
            Report::Done(vec![answer, Answer::default()]),
            Report::Outrun,
            Report::Alike,
            Report::Declined,
            Report::Unknown,
        ] {
            let bytes = report.encode().unwrap();
            assert_eq!(Report::decode(&bytes), Ok(report));
            let more = [&bytes[..], &[0]].concat();
            assert_eq!(Report::decode(&more), Err(DecodeError::Trailing));
        }
        assert_eq!(Report::decode(&[9]), Err(DecodeError::Tag(9)));
    }

    #[test]
    fn how_many_rows_changed_comes_without_them() {
        let counted = [
            1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF,
        ];
        let Ok(Report::Done(answers)) = Report::decode(&counted) else {
            panic!("it is a report");
        };
        let [answer] = answers.as_slice() else {
            panic!("of one answer");
        };
        assert!(answer.rows().is_empty(), "nothing is held for them");
        assert_eq!(answer.count(), 0xFFFF_FFFF);
        assert!(decode(&counted).is_err());
    }
}
