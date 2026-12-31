//! Where the rows of a query came to in a part of the graph.
//!
//! ```text
//! carried = mark? count u32 ((1 u32(times) | 2 u32(vgp) | 3 | 4) placed)* details afar
//!           u64(read)
//! placed  = u32(step) owes? row
//! owes?   = 0 | 1 u64(vertex)
//! mark?   = 0 | 1 u64
//! afar    = as [`afar`](crate::run::facts::afar)
//! ```

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::iter::repeat_n;

use oleaph_codec::{DecodeError, Reader, put_count};
use oleaph_graph::{GlobalVertexId, Vgp};

use crate::catalog::mark;
use crate::plan::Step;
use crate::row::Row;
use crate::run::facts::afar::Afar;
use crate::run::facts::gathered::is_within_bounds;
use crate::run::group::wanted::Wanted;
use crate::spread::details::Details;

const DONE: u8 = 1;
const WANTING: u8 = 2;
const WHOLE: u8 = 3;
const LEFT: u8 = 4;

/// A row and the step it is to take next.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Placed {
    pub step: u32,
    /// The vertex that has to be there, as whoever asks sees the graph, or
    /// the row is none: it was not looked at where the row came to it.
    pub owes: Option<GlobalVertexId>,
    pub row: Row,
}

impl Placed {
    /// `row`, at `step`, which owes nothing.
    pub(crate) const fn new(step: u32, row: Row) -> Self {
        let owes = None;
        Self { step, owes, row }
    }

    /// The step of `steps` that it takes next; `None` when that one wants
    /// the other rows too, or is none.
    pub(super) fn next<'s>(&self, steps: &'s [Step]) -> Option<&'s Step> {
        let next = steps.get(usize::try_from(self.step).ok()?)?;
        next.is_by_row().then_some(next)
    }

    /// It at the step before, if that makes rows alike one: they may have
    /// come from several places.
    pub(super) fn among(self, steps: &[Step]) -> Self {
        let before = self.step.checked_sub(1);
        let place = before.and_then(|step| usize::try_from(step).ok());
        let is_alike = |at| matches!(steps.get(at), Some(Step::Alike { .. }));
        match before {
            Some(step) if place.is_some_and(is_alike) => Self { step, ..self },
            _ => self,
        }
    }

    /// Which rows are wanted where it is, before the next of `steps`.
    pub(super) fn wanted<'s>(&self, steps: &'s [Step]) -> Wanted<'s> {
        let at = usize::try_from(self.step).unwrap_or(usize::MAX);
        Wanted::by(steps.get(at..).unwrap_or_default())
    }

    pub(super) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&self.step.to_le_bytes());
        out.push(u8::from(self.owes.is_some()));
        let owes = self.owes.iter();
        out.extend(owes.flat_map(|vertex| vertex.to_bits().to_le_bytes()));
        self.row.encode(out)
    }

    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            step: reader.read()?,
            owes: match reader.read::<u8>()? {
                0 => None,
                1 => {
                    let vertex = GlobalVertexId::from_bits(reader.read()?);
                    Some(vertex.ok_or(DecodeError::Invalid)?)
                }
                other => return Err(DecodeError::Tag(other)),
            },
            row: Row::decode(reader)?,
        })
    }
}

/// What a row waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Standing {
    /// The other rows: it took every step that it takes by itself.
    Done,
    /// A partition held elsewhere.
    Wanting(Vgp),
    /// The whole graph: no one part of it has all that its step reads.
    Whole,
    /// Its turn: the fragment had done enough.
    Left,
}

impl Standing {
    fn encode(self, out: &mut Vec<u8>) {
        match self {
            Self::Done => out.push(DONE),
            Self::Wanting(vgp) => {
                out.push(WANTING);
                vgp.encode(out);
            }
            Self::Whole => out.push(WHOLE),
            Self::Left => out.push(LEFT),
        }
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            DONE => Ok(Self::Done),
            WANTING => Ok(Self::Wanting(Vgp::decode(reader)?)),
            WHOLE => Ok(Self::Whole),
            LEFT => Ok(Self::Left),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// Whether a row owes a look at a vertex.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Due {
    /// It does, and takes no step before.
    Owed,
    Paid,
}

/// How far some rows are that have steps ahead: how many are at each step,
/// those apart that owe something before it.
///
/// One that any of them moved on from is another: the first step that a row
/// left has fewer, for only rows before it could have come to it.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Mark(BTreeMap<(u32, Due), usize>);

impl Mark {
    /// That of these rows and `placed`.
    pub(super) fn and(mut self, placed: &Placed) -> Self {
        let due = placed.owes.map_or(Due::Paid, |_| Due::Owed);
        let there = self.0.entry((placed.step, due)).or_default();
        *there = there.saturating_add(1);
        self
    }
}

/// Where the rows of a fragment came to.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Carried {
    /// The newest mark that a part of the graph said it has.
    indexes: Option<mark::Mark>,
    rows: Vec<(Standing, Placed)>,
    /// What the answer may show of the graph.
    details: Details,
    /// What the hops ahead of the rows want to know of the vertices there.
    afar: Afar,
    /// How many vertices and edges were read for them, as
    /// [`Tallied`](crate::Tallied) says.
    read: u64,
}

impl FromIterator<Self> for Carried {
    /// What several parts of a graph made of their rows.
    fn from_iter<I: IntoIterator<Item = Self>>(iter: I) -> Self {
        let mut all = Self::default();
        for part in iter {
            all.indexes = all.indexes.max(part.indexes);
            all.rows.extend(part.rows);
            all.details.extend(part.details);
            all.afar.extend(part.afar);
            all.read = all.read.saturating_add(part.read);
        }
        all
    }
}

impl Carried {
    /// `rows`, of a graph that has `indexes`, with `details` of what they
    /// show, and what is told `afar`.
    pub(super) const fn of(
        rows: Vec<(Standing, Placed)>,
        indexes: Option<mark::Mark>,
        details: Details,
        afar: Afar,
    ) -> Self {
        Self {
            indexes,
            rows,
            details,
            afar,
            read: 0,
        }
    }

    /// It, for which `read` vertices and edges were read.
    pub(super) fn reading(self, read: u64) -> Self {
        Self { read, ..self }
    }

    /// How many vertices and edges were read for the rows.
    pub(crate) const fn read(&self) -> u64 {
        self.read
    }

    /// The last rows of a query, of a graph that has `indexes`, with
    /// `details` of what they show.
    pub(super) fn done(rows: Vec<Row>, indexes: mark::Mark, details: Details) -> Self {
        let rows = rows
            .into_iter()
            .map(|row| (Standing::Done, Placed::new(0, row)));
        Self {
            indexes: Some(indexes),
            rows: rows.collect(),
            details,
            afar: Afar::default(),
            read: 0,
        }
    }

    /// That whoever asked a whole query of a part of the graph is to see to
    /// it: the part is not to do so much.
    #[must_use]
    pub fn declined() -> Self {
        Self {
            rows: vec![(Standing::Whole, Placed::new(0, Row::default()))],
            ..Self::default()
        }
    }

    /// The last rows of a query, if they are.
    pub(super) fn into_done(self) -> Option<Vec<Row>> {
        let rows = self.rows.into_iter();
        let done =
            rows.map(|(standing, placed)| (standing == Standing::Done).then_some(placed.row));
        done.collect()
    }

    /// How far its rows are; `None` once one waits for something else than
    /// a part of the graph to take it on.
    pub(crate) fn mark(&self) -> Option<Mark> {
        let mut rows = self.rows.iter();
        rows.try_fold(Mark::default(), |mark, (standing, placed)| match standing {
            Standing::Wanting(_) | Standing::Left => Some(mark.and(placed)),
            Standing::Done | Standing::Whole => None,
        })
    }

    /// The newest mark of the graph that they met.
    pub(crate) const fn indexes(&self) -> Option<mark::Mark> {
        self.indexes
    }

    /// What was told of the graph beside the rows.
    pub(crate) fn take_details(&mut self) -> Details {
        std::mem::take(&mut self.details)
    }

    /// What was told of vertices to those that the rows go on to.
    pub(crate) fn take_afar(&mut self) -> Afar {
        std::mem::take(&mut self.afar)
    }

    /// The rows, and what each waits for.
    pub(crate) fn into_rows(self) -> Vec<(Standing, Placed)> {
        self.rows
    }

    /// Its bytes.
    ///
    /// # Errors
    ///
    /// As [`Fragment::encode`](crate::Fragment::encode).
    pub fn encode(&self) -> io::Result<Vec<u8>> {
        // Many rows that wait for the others may be alike by now.
        let mut entries: Vec<(Standing, u32, Vec<u8>)> = Vec::new();
        let mut done: HashMap<Vec<u8>, usize> = HashMap::new();
        for (standing, placed) in &self.rows {
            let mut bytes = Vec::new();
            placed.encode(&mut bytes)?;
            let next = entries.len();
            let place = if *standing == Standing::Done {
                *done.entry(bytes.clone()).or_insert(next)
            } else {
                next
            };
            if let Some((_, times, _)) = entries.get_mut(place) {
                *times = times.checked_add(1).ok_or(io::ErrorKind::InvalidInput)?;
            } else {
                entries.push((*standing, 1, bytes));
            }
        }
        let mut out = Vec::new();
        out.push(u8::from(self.indexes.is_some()));
        out.extend(self.indexes.iter().flat_map(|mark| mark.encode()));
        put_count(&mut out, entries.len())?;
        for (standing, times, placed) in entries {
            standing.encode(&mut out);
            if standing == Standing::Done {
                out.extend_from_slice(&times.to_le_bytes());
            }
            out.extend_from_slice(&placed);
        }
        self.details.encode(&mut out)?;
        self.afar.encode(&mut out)?;
        out.extend_from_slice(&self.read.to_le_bytes());
        Ok(out)
    }

    /// What `bytes` say.
    ///
    /// # Errors
    ///
    /// [`DecodeError`] when they say nothing of the kind, or of more rows
    /// than a query may have.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let indexes = match reader.read::<u8>()? {
            0 => None,
            1 => Some(mark::Mark::read(&mut reader)?),
            other => return Err(DecodeError::Tag(other)),
        };
        let mut rows = Vec::new();
        for _ in 0..reader.read::<u32>()? {
            let standing = Standing::decode(&mut reader)?;
            let times = match standing {
                Standing::Done => reader.read::<u32>()?,
                Standing::Wanting(_) | Standing::Whole | Standing::Left => 1,
            };
            let times = usize::try_from(times).map_err(|_| DecodeError::Invalid)?;
            if !is_within_bounds(times.saturating_add(rows.len())) {
                return Err(DecodeError::Invalid);
            }
            let placed = Placed::decode(&mut reader)?;
            rows.extend(repeat_n((standing, placed), times));
        }
        let details = Details::decode(&mut reader)?;
        let afar = Afar::decode(&mut reader)?;
        let read = reader.read()?;
        reader.finish()?;
        Ok(Self {
            indexes,
            rows,
            details,
            afar,
            read,
        })
    }
}

#[cfg(test)]
mod tests {
    use leaph_gql::Value;
    use oleaph_codec::DecodeError;
    use oleaph_graph::{GlobalVertexId, Vgp};

    use super::{Carried, Placed, Standing};
    use crate::catalog::mark::Mark;
    use crate::plan::Slot;
    use crate::row::Row;

    fn placed(held: i64) -> Placed {
        Placed::new(3, Row::of([(Slot::FIRST, Value::Int64(held))]))
    }

    fn carried(rows: Vec<(Standing, Placed)>) -> Carried {
        Carried {
            rows,
            ..Carried::default()
        }
    }

    fn owing(held: i64) -> Placed {
        let owes = GlobalVertexId::from_bits(7);
        Placed {
            owes,
            ..placed(held)
        }
    }

    #[test]
    fn a_row_says_which_vertex_it_owes_a_look_at() {
        let all = carried(vec![
            (Standing::Left, owing(1)),
            (Standing::Whole, placed(2)),
        ]);
        let mut bytes = all.encode().unwrap();
        assert_eq!(Carried::decode(&bytes), Ok(all));
        // Past no mark, the count of rows, the tag and the step.
        assert_eq!(bytes[10], 1);
        bytes[10] = 2;
        assert_eq!(Carried::decode(&bytes), Err(DecodeError::Tag(2)));
    }

    #[test]
    fn a_row_that_owes_no_more_went_on() {
        let mark = |placed: Placed| carried(vec![(Standing::Left, placed)]).mark();
        assert_eq!(mark(owing(1)), mark(owing(2)));
        assert_ne!(mark(owing(1)), mark(placed(1)));
    }

    #[test]
    fn of_several_parts_the_newest_mark_is_told() {
        let [old, new] = [2_u64, 300].map(|mark| Mark::decode(Some(&mark.to_le_bytes())).unwrap());
        let of = |indexes| Carried {
            indexes,
            ..carried(vec![(Standing::Left, placed(1))])
        };
        let all: Carried = [Some(old), Some(new), None].map(of).into_iter().collect();
        assert_eq!((all.indexes(), all.rows.len()), (Some(new), 3));
        assert_eq!(Carried::decode(&all.encode().unwrap()), Ok(all));
        let mut bytes = carried(Vec::new()).encode().unwrap();
        bytes[0] = 2;
        assert_eq!(Carried::decode(&bytes), Err(DecodeError::Tag(2)));
    }

    #[test]
    fn rows_that_are_alike_and_done_are_told_once() {
        let done = |held| (Standing::Done, placed(held));
        let wanting = (Standing::Wanting(Vgp::new(7)), placed(1));
        let alike = carried(vec![done(1); 1000]).encode().unwrap();
        let one = carried(vec![done(1)]).encode().unwrap();
        assert_eq!(alike.len(), one.len());
        let mixed = vec![done(2), wanting.clone(), done(1), wanting.clone(), done(2)];
        let told = Carried::decode(&carried(mixed).encode().unwrap());
        let together = vec![done(2), done(2), wanting.clone(), done(1), wanting];
        assert_eq!(told, Ok(carried(together)));
    }

    #[test]
    fn more_rows_than_a_query_may_have_are_none() {
        let mut bytes = carried(vec![(Standing::Done, placed(1))]).encode().unwrap();
        // How often it comes, past no mark, the count of rows and the tag.
        let (times, most) = (6..10, 1_u32 << 20);
        bytes[times.clone()].copy_from_slice(&most.to_le_bytes());
        assert_eq!(
            Carried::decode(&bytes).map(|told| told.rows.len()),
            Ok(1 << 20)
        );
        bytes[times].copy_from_slice(&(most + 1).to_le_bytes());
        assert_eq!(Carried::decode(&bytes), Err(DecodeError::Invalid));
    }
}
