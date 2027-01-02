//! What a query answers, once the graph is out of it.

pub mod frame;
#[cfg(feature = "json")]
pub mod json;
pub(crate) mod pages;

use std::collections::BTreeMap;
use std::io;

use leaph_gql::Value;
use oleaph_codec::{DecodeError, Reader, put_count};
use oleaph_graph::GlobalVertexId;

use super::aftermath::Aftermath;
use super::recalled::Recalled;
use crate::catalog::Catalog;
use crate::parsed::defining::falling::Remark;
use crate::plan::Slot;
use crate::plan::column::ResultColumn;
use crate::row::element::Element;
use crate::row::{Row, put_value, read_value};
use crate::run::Broken;
use crate::run::eval::known::Known;
use crate::run::facts::gathered::weight::Weigh;
use crate::run::fault::Fault;
use crate::run::graph::Graph;
use crate::run::graph::Notice;
use crate::spread::shown::Shown;

/// What asking comes to: an answer, or what tells one.
pub trait Outcome {
    /// Whether nothing was found or changed, so far as it is known.
    fn is_nothing(&self) -> bool;
}

impl Outcome for Answer {
    fn is_nothing(&self) -> bool {
        self.is_none()
    }
}

/// The rows that a query comes to.
///
/// What a query returns of the graph is a record here. A node has the
/// fields `id`, `labels` and `properties`; an edge `label`, `from`, `to` and
/// `properties`, where `from` and `to` are the ids of nodes; a path `nodes`
/// and `edges`. An id is NULL where one transaction added the node, returned
/// it and took it away again.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Answer {
    columns: Vec<ResultColumn>,
    rows: Vec<Vec<Value>>,
    count: usize,
    after: Aftermath,
}

impl Answer {
    /// `rows` of as many values as there are `columns`.
    #[must_use]
    pub const fn new(columns: Vec<ResultColumn>, rows: Vec<Vec<Value>>) -> Self {
        Self {
            count: rows.len(),
            columns,
            rows,
            after: Aftermath::none(),
        }
    }

    /// The answer of what changed `count` rows and returns nothing.
    const fn counting(count: usize) -> Self {
        Self {
            columns: Vec::new(),
            rows: Vec::new(),
            count,
            after: Aftermath::none(),
        }
    }

    /// That of what declares something and returns nothing, of which `remarks` are to be
    /// made.
    #[must_use]
    pub fn declaring(remarks: Vec<Remark>) -> Self {
        Self {
            after: Aftermath::declaring(remarks),
            ..Self::counting(0)
        }
    }

    /// What there is to say of what was declared.
    #[must_use]
    pub fn remarks(&self) -> &[Remark] {
        self.after.remarks()
    }

    /// How many rows it has, or of the table that a change was made to where
    /// that returns nothing and was [asked](crate::Text::counted) to count
    /// them.
    #[must_use]
    pub const fn count(&self) -> usize {
        self.count
    }

    /// Its columns. Two may be called the same.
    #[must_use]
    pub fn columns(&self) -> &[ResultColumn] {
        &self.columns
    }

    /// Its rows, each a value for each column.
    #[must_use]
    pub fn rows(&self) -> &[Vec<Value>] {
        &self.rows
    }

    /// Lets its rows go. How many there were it still tells.
    pub fn forget(&mut self) {
        self.rows = Vec::new();
    }

    /// Whether all it says is that something is none.
    #[must_use]
    pub fn is_none(&self) -> bool {
        matches!(self.rows(), [row] if *row == [Value::Int64(0)])
    }

    /// The numbers that sequences came to by it, the last of them last.
    #[must_use]
    pub fn recalled(&self) -> &[Recalled] {
        self.after.recalled()
    }

    /// What it has others told once what it changed is so, for whoever asked
    /// to tell them, in this order.
    pub fn notices(&self) -> impl Iterator<Item = Notice> + '_ {
        self.after.notices()
    }

    /// It, with what `make` makes of each of its values.
    ///
    /// # Errors
    ///
    /// The first of `make`.
    pub fn map<E>(mut self, make: impl Fn(Value) -> Result<Value, E>) -> Result<Self, E> {
        for value in self.rows.iter_mut().flatten() {
            *value = make(std::mem::replace(value, Value::Null))?;
        }
        Ok(self)
    }

    /// Appends it to `out`.
    ///
    /// # Errors
    ///
    /// When it is too large to encode.
    pub fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        self.after.encode(out)?;
        put_count(out, self.columns.len())?;
        for column in &self.columns {
            column.encode(out)?;
        }
        put_count(out, self.count)?;
        let mut values = self.rows.iter().flatten();
        values.try_for_each(|value| put_value(out, value))
    }

    /// Reads what [`Self::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it is no answer.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let after = Aftermath::decode(reader)?;
        let answer = Self::decode_rows(reader)?;
        Ok(Self { after, ..answer })
    }

    /// Reads its columns and rows off the front of `reader`.
    fn decode_rows(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let columns = (0..reader.read::<u32>()?).map(|_| ResultColumn::decode(reader));
        let columns: Vec<_> = columns.collect::<Result<_, _>>()?;
        let count = reader.read::<u32>()?;
        if columns.is_empty() {
            // They take no bytes, however many are said to come.
            let count = usize::try_from(count).map_err(|_| DecodeError::Invalid)?;
            return Ok(Self::counting(count));
        }
        let rows = (0..count).map(|_| {
            let row = columns.iter().map(|_| read_value(reader));
            row.collect()
        });
        let rows = rows.collect::<Result<_, _>>()?;
        Ok(Self::new(columns, rows))
    }
}

/// An answer as of before the vertices that its query added have a place in
/// the graph: it shows them, but for their ids.
#[derive(Debug, Clone, PartialEq)]
pub struct Unplaced(Answer);

impl Unplaced {
    /// That of a change of `count` rows, which returns nothing.
    pub(crate) const fn counting(count: usize) -> Self {
        Self(Answer::counting(count))
    }

    /// Its rows: a new vertex is known by what it goes by until then.
    pub(crate) fn into_rows(self) -> Vec<Vec<Value>> {
        self.0.rows
    }

    /// It, where the query added nothing.
    pub(crate) fn whole(self) -> Answer {
        self.0
    }

    /// It, of which `after` comes beside its rows.
    #[must_use]
    pub fn with(self, after: Aftermath) -> Self {
        Self(Answer { after, ..self.0 })
    }

    /// Whether it has the id of a new vertex.
    #[must_use]
    pub fn is_awaiting(&self) -> bool {
        self.0.rows.iter().flatten().any(is_awaiting)
    }

    /// It as the answer, each vertex of
    /// [`Changes::added`](crate::Changes::added) by what `placed` has for it.
    /// The id of one that was taken away again, and so never has a place, is
    /// NULL.
    #[must_use]
    pub fn placed(self, placed: &BTreeMap<GlobalVertexId, GlobalVertexId>) -> Answer {
        let mut answer = self.0;
        for value in answer.rows.iter_mut().flatten() {
            place(value, placed);
        }
        answer
    }
}

/// Whether `value` has the id of a new vertex: that is all that it has left
/// of the graph.
fn is_awaiting(value: &Value) -> bool {
    if let Value::List(entries) = value {
        entries.iter().any(is_awaiting)
    } else if let Value::Record(fields) = value {
        fields.iter().any(|(_, field)| is_awaiting(field))
    } else {
        Element::of(value).is_some()
    }
}

/// Puts the ids of new vertices, as they are `placed`, into `value`: they are
/// all that it has left of the graph.
fn place(value: &mut Value, placed: &BTreeMap<GlobalVertexId, GlobalVertexId>) {
    if let Some(Element::Id(vertex)) = Element::of(value) {
        let id = placed.get(vertex).map(|vertex| vertex.to_bits());
        *value = id.map_or(Value::Null, Value::Uint64);
    } else if let Value::List(entries) = value {
        for entry in entries {
            place(entry, placed);
        }
    } else if let Value::Record(fields) = value {
        for (_, field) in fields {
            place(field, placed);
        }
    }
}

/// An answer, and whether the catalog lacked a name that it wants.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "either it lacked a name or it did not"
)]
pub enum Answered<A = Answer> {
    /// It had them all.
    Named(A),
    /// It lacked one, for which a number stands: a newer one has it.
    Numbered(A),
}

/// The answer of `rows`, whose `columns` are in these `places`, by the
/// names in `catalog`.
pub(crate) async fn answer<G: Graph>(
    known: &mut Known<'_, G>,
    columns: &[ResultColumn],
    places: &[(String, Slot)],
    rows: &[Row],
    catalog: &Catalog,
) -> Result<Answered<Unplaced>, Broken<G::Error>> {
    let (shown, is_strange) = known
        .settle(|sight| {
            let shown = Shown::new(sight, catalog);
            let show = |row: &Row| -> Result<Vec<_>, Fault> {
                let values = places
                    .iter()
                    .map(|(_, slot)| shown.value(&row.held(*slot).value()));
                let values: Vec<_> = values.collect::<Result<_, _>>()?;
                sight.making(Weigh::weigh_all(&values))?;
                Ok(values)
            };
            let all: Vec<_> = rows.iter().map(show).collect::<Result<_, _>>()?;
            Ok((all, shown.is_strange()))
        })
        .await?;
    let answer = Unplaced(Answer::new(columns.to_vec(), shown));
    Ok(if is_strange {
        Answered::Numbered(answer)
    } else {
        Answered::Named(answer)
    })
}

#[cfg(test)]
mod tests {
    use leaph_gql::Value;
    use leaph_gql::ast::{Keyword, ValueType};
    use leaph_sql::schema::Steps;
    use oleaph_codec::Reader;

    use super::{Answer, Unplaced};
    use crate::catalog::source::Source;
    use crate::catalog::table::sequence::Separate;
    use crate::plan::column::ResultColumn;
    use crate::query::aftermath::Aftermath;
    use crate::query::recalled::Recalled;
    use crate::run::graph::Notice;

    /// Numbers that a sequence came to, in each way that there is.
    fn numbers() -> Vec<Recalled> {
        let kind = ValueType::Int64 {
            keyword: Keyword::new("INT64"),
        };
        let kept = Source::new(&kind).unwrap();
        let sequence = Separate::new(kept, Steps::of(&kind), None).sequence();
        let given = Recalled::given(&sequence, 7);
        vec![given, Recalled::set(&sequence, -40)]
    }

    #[test]
    fn an_answer_comes_back_as_it_was() {
        let column = |name: &str| ResultColumn::new(name.to_owned());
        let columns = vec![column("a"), column("b").scaled(38)];
        let rows = vec![vec![Value::Uint64(1), Value::Null]; 3];
        let whole = Answer::new(columns, rows);
        assert_eq!(whole.count(), 3);
        let notice = Notice::new("jobs".to_owned(), "done".to_owned()).unwrap();
        let after = Aftermath::new(numbers(), vec![notice.clone()]);
        let counted = Unplaced(whole.clone()).with(after).whole();
        assert!(counted.notices().eq([notice]));
        assert_eq!(counted.recalled(), numbers());
        for answer in [whole, counted, Answer::default(), Answer::counting(7)] {
            let mut bytes = Vec::new();
            answer.encode(&mut bytes).unwrap();
            let mut reader = Reader::new(&bytes);
            assert_eq!(Answer::decode(&mut reader), Ok(answer));
            assert_eq!(reader.finish(), Ok(()));
        }
    }

    #[test]
    fn an_answer_is_made_of_other_values_in_the_same_places() {
        let columns = || vec![ResultColumn::new("a".to_owned())];
        let answer = |values: [Value; 2]| {
            let rows = values.map(|value| vec![value]);
            Answer::new(columns(), rows.to_vec())
        };
        let listed = |value| {
            if value == Value::Null {
                return Err("nothing to list");
            }
            Ok(Value::List(vec![value]))
        };
        let [one, two] = [1, 2].map(Value::Int64);
        let lists = [&one, &two].map(|value| Value::List(vec![value.clone()]));
        assert_eq!(answer([one.clone(), two]).map(listed), Ok(answer(lists)));
        assert_eq!(
            answer([one, Value::Null]).map(listed),
            Err("nothing to list")
        );
    }

    #[test]
    fn rows_without_columns_are_only_counted() {
        // Nothing beside them, no columns, and two rows.
        let [none, two] = [0_u32, 2].map(u32::to_le_bytes);
        let bytes = [none, none, none, two].concat();
        let read = Answer::decode(&mut Reader::new(&bytes)).unwrap();
        assert_eq!((read.count(), read.rows().len()), (2, 0));
    }

    #[test]
    fn an_answer_without_ids_waits_for_none() {
        let rows = vec![vec![Value::Uint64(1), Value::Null]];
        let columns = ["a", "b"].map(|name| ResultColumn::new(name.to_owned()));
        let shown = Unplaced(Answer::new(columns.into(), rows));
        assert!(!shown.is_awaiting());
        assert!(!Unplaced::counting(2).is_awaiting());
    }
}
