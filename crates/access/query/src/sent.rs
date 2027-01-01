//! Queries on their way to the node that runs them, and what it says of
//! them.
//!
//! ```text
//! sent   = task asker part counted u8 count u32 (text count u32 (bytes(name) bytes(value))*)*
//! task   = 0 errand | 1 u64(space) u64(moment)
//! counted = 0 where they run | 1 where they were asked
//! asker  = 0 trusted | 1 nobody who signed | 2 bytes(principal)
//!        | 3 bytes(principal) delivery [28]
//!        | 4 trusted, and others hear what they are told
//! part   = 0 all of the graph | 1 sub graph
//! ran    = report count u32 u64(rows)*
//! report = 1 count u32 answer* | 2 outrun | 3 declined | 4 unknown
//!        | 5 alike
//! ```

use std::collections::BTreeMap;
use std::io;

use oleaph_client::Errand;
use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_crypto::Principal;
use oleaph_gql::{Answer, Heeded, Parsed, SubGraph, Text, Value};
use oleaph_shard::SpaceId;
use oleaph_storage::{Deadline, Delivery};

use crate::asker::{Asker, Asking};

/// A query and its parameters.
pub(crate) type Asked<'a> = (Parsed, &'a BTreeMap<String, Value>);

/// A query as it is written and its parameters.
pub(crate) type Written = (Text, BTreeMap<String, Value>);

/// What queries are sent for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Task {
    /// They may change the graph, by this errand.
    Change(Errand),
    /// They read a space as of a moment, and change nothing.
    Read(SpaceId, Deadline),
}

impl Task {
    fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Self::Change(errand) => {
                out.push(CHANGE);
                errand.encode(out);
            }
            Self::Read(space, moment) => {
                out.push(READ);
                out.extend_from_slice(&space.get().to_le_bytes());
                out.extend_from_slice(&moment.nanos().to_le_bytes());
            }
        }
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(match reader.read::<u8>()? {
            CHANGE => Self::Change(Errand::decode(reader)?),
            READ => Self::Read(
                SpaceId::new(reader.read()?),
                Deadline::from_nanos(reader.read()?),
            ),
            tag => return Err(DecodeError::Tag(tag)),
        })
    }
}

const CHANGE: u8 = 0;
const READ: u8 = 1;

/// Where queries that are sent are counted: once, whoever they come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Counting {
    /// Where they run: whoever sends them, as a program that asks through a
    /// driver, counts nothing.
    Run,
    /// Where they were asked, which is a node too.
    Asked,
}

const TRUSTED: u8 = 0;
const NOBODY: u8 = 1;
const SOMEBODY: u8 = 2;
const SIGNED: u8 = 3;
const HEEDED: u8 = 4;
const GRANTED: u8 = 5;

const DONE: u8 = 1;
const OUTRUN: u8 = 2;
const DECLINED: u8 = 3;
const UNKNOWN: u8 = 4;
const ALIKE: u8 = 5;

/// `task` and the queries `asked` that it is for, one after another, for
/// whoever is `asking`, and that are counted at `counting`.
pub(crate) fn encode(
    task: &Task,
    (asking, counting): (&Asking, Counting),
    asked: &[Asked<'_>],
) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    task.encode(&mut out);
    match asking.asker() {
        Asker::Trusted(Heeded::Nobody) => out.push(TRUSTED),
        Asker::Trusted(Heeded::Whoever) => out.push(HEEDED),
        Asker::Caller(None) => out.push(NOBODY),
        Asker::Caller(Some(principal)) => {
            out.push(SOMEBODY);
            put_bytes(&mut out, principal.as_bytes())?;
        }
        Asker::Granted(principal) => {
            out.push(GRANTED);
            put_bytes(&mut out, principal.as_bytes())?;
        }
        Asker::Signed(principal, delivery) => {
            out.push(SIGNED);
            put_bytes(&mut out, principal.as_bytes())?;
            out.extend_from_slice(&<[u8; Delivery::LEN]>::from(*delivery));
        }
    }
    out.push(u8::from(asking.part().is_some()));
    asking
        .part()
        .into_iter()
        .try_for_each(|part| part.encode(&mut out))?;
    out.push(match counting {
        Counting::Run => 0,
        Counting::Asked => 1,
    });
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

/// Queries that were sent: what for, for whom, and whether to count them.
pub(crate) type Sent = (Task, (Asking, Counting), Vec<Written>);

/// Reads what [`encode`] wrote, all of `bytes`.
pub(crate) fn decode(bytes: &[u8]) -> Result<Sent, DecodeError> {
    let mut reader = Reader::new(bytes);
    let task = Task::decode(&mut reader)?;
    let who = match reader.read::<u8>()? {
        TRUSTED => Asker::Trusted(Heeded::Nobody),
        HEEDED => Asker::Trusted(Heeded::Whoever),
        NOBODY => Asker::Caller(None),
        SOMEBODY => Asker::Caller(Some(read_principal(&mut reader)?)),
        GRANTED => Asker::Granted(read_principal(&mut reader)?),
        SIGNED => {
            let principal = read_principal(&mut reader)?;
            Asker::Signed(principal, reader.read::<[u8; Delivery::LEN]>()?.into())
        }
        tag => return Err(DecodeError::Tag(tag)),
    };
    let within = match reader.read::<u8>()? {
        0 => None,
        1 => Some(SubGraph::decode(&mut reader)?),
        tag => return Err(DecodeError::Tag(tag)),
    };
    let counting = match reader.read::<u8>()? {
        0 => Counting::Run,
        1 => Counting::Asked,
        tag => return Err(DecodeError::Tag(tag)),
    };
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
    let asking = Asking::new(who).within(within.as_ref());
    Ok((task, (asking, counting), texts))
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

/// What became of queries where they were sent.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Ran {
    pub report: Report,
    /// How many vertices and edges each read, as far as they ran.
    pub reads: Vec<u64>,
}

impl Ran {
    pub(crate) fn encode(&self) -> io::Result<Vec<u8>> {
        let mut out = self.report.encode()?;
        put_count(&mut out, self.reads.len())?;
        out.extend(self.reads.iter().flat_map(|rows| rows.to_le_bytes()));
        Ok(out)
    }

    /// Reads what [`Self::encode`] wrote, all of `bytes`.
    pub(crate) fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let report = Report::read(&mut reader)?;
        let reads = (0..reader.read::<u32>()?).map(|_| reader.read());
        let reads = reads.collect::<Result<_, _>>()?;
        reader.finish()?;
        Ok(Self { report, reads })
    }
}

impl From<Report> for Ran {
    /// They did not run to their end.
    fn from(report: Report) -> Self {
        Self {
            report,
            reads: Vec::new(),
        }
    }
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
        let report = Self::read(&mut reader)?;
        reader.finish()?;
        Ok(report)
    }

    fn read(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(match reader.read::<u8>()? {
            DONE => {
                let answers = (0..reader.read::<u32>()?).map(|_| Answer::decode(reader));
                Self::Done(answers.collect::<Result<_, _>>()?)
            }
            OUTRUN => Self::Outrun,
            ALIKE => Self::Alike,
            DECLINED => Self::Declined,
            UNKNOWN => Self::Unknown,
            tag => return Err(DecodeError::Tag(tag)),
        })
    }
}

fn put_count(out: &mut Vec<u8>, count: usize) -> io::Result<()> {
    let count = u32::try_from(count).map_err(io::Error::other)?;
    out.extend_from_slice(&count.to_le_bytes());
    Ok(())
}

fn read_principal(reader: &mut Reader<'_>) -> Result<Principal, DecodeError> {
    Principal::from_bytes(reader.bytes()?).ok_or(DecodeError::Invalid)
}

fn read_text(reader: &mut Reader<'_>) -> Result<String, DecodeError> {
    let text = str::from_utf8(reader.bytes()?).map_err(|_| DecodeError::Invalid)?;
    Ok(text.to_owned())
}

#[cfg(test)]
mod tests {
    use oleaph_codec::DecodeError;
    use oleaph_gql::{Answer, ResultColumn, Value};

    use super::{Ran, Report, decode};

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
            for reads in [vec![], vec![0, 7]] {
                let ran = Ran {
                    reads,
                    ..Ran::from(Report::decode(&bytes).unwrap())
                };
                let mut encoded = ran.encode().unwrap();
                assert_eq!(Ran::decode(&encoded), Ok(ran));
                encoded.push(0);
                assert_eq!(Ran::decode(&encoded), Err(DecodeError::Trailing));
            }
        }
        assert_eq!(Report::decode(&[9]), Err(DecodeError::Tag(9)));
    }

    #[test]
    fn how_many_rows_changed_comes_without_them() {
        // One answer, with nothing beside its rows, and no columns.
        let words = [1, 0, 0, 0, u32::MAX].map(u32::to_le_bytes);
        let counted = [&[1], words.as_flattened()].concat();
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
