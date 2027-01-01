//! The edges of a vertex a few at a time, in the order that an index beside it
//! has them in, for as long as the next may be among the first few rows.
//!
//! The index has an order for any two values, where a sort refuses to compare
//! some. Rows that would come after the first few are not looked at, so a
//! query may have an answer with an index and none without.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use futures_util::future::try_join;
use leaph_gql::Value;
use oleaph_codec::{Order as Way, Reader};
use oleaph_graph::GlobalVertexId;
use oleaph_shares::{Full, Lease};

use super::Entries;
use super::near::{held, page};
use super::wanted::{has_null, sought};
use super::worded::Rest;
use crate::catalog::index::entry::{Shelf, Sought, Stretch, against};
use crate::plan::expr::{Expr, Order, is_down};
use crate::plan::looking::Reading;
use crate::plan::{Hop, Paging, Slot};
use crate::row::Row;
use crate::row::element::Edge;
use crate::run::Broken;
use crate::run::eval::function;
use crate::run::eval::known::Known;
use crate::run::fault::Fault;
use crate::run::graph::Graph;
use crate::run::lookup::walk::{self, by_edge};

/// The most entries of one vertex that are read at once.
const MOST: u32 = 1 << 10;

/// Where a page of entries ended that others may come after.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Cursor {
    /// How many are to be read next.
    most: u32,
    /// The key of the last.
    key: Vec<u8>,
    /// The value that it has, with what comes after that.
    value: Vec<u8>,
}

impl Cursor {
    /// The one that a row keeps as `value`, if it is one.
    fn of(value: &Value) -> Option<Self> {
        let Value::Bytes(bytes) = value else {
            return None;
        };
        let mut reader = Reader::new(bytes);
        Some(Self {
            most: reader.read().ok()?,
            key: reader.bytes().ok()?.to_vec(),
            value: reader.bytes().ok()?.to_vec(),
        })
    }

    /// What a row keeps of it.
    fn into_value(self) -> Value {
        let [key, value] = [self.key, self.value].map(|part| {
            let len = u32::try_from(part.len()).unwrap_or(u32::MAX);
            [&len.to_le_bytes(), part.as_slice()].concat()
        });
        Value::Bytes([&self.most.to_le_bytes(), key.as_slice(), &value].concat())
    }

    /// Whether a row that comes after it by its value may be before one of
    /// which `held` are the values that `by` orders rows by.
    fn may_be_before(&self, by: &[(Expr, Order)], held: &[Value]) -> bool {
        let (Some((_, order)), Some(last)) = (by.first(), held.first()) else {
            return true;
        };
        let (way, nulls) = direction(*order);
        if *last == Value::Null {
            return nulls == Nulls::Last;
        }
        match (against(&self.value, last), way) {
            (Some(Ordering::Less), Way::Ascending)
            | (Some(Ordering::Greater), Way::Descending)
            // The rest of the value may tell them apart.
            | (None, _) => true,
            // So may the rest of the order.
            (Some(Ordering::Equal), _) => by.len() > 1,
            (Some(Ordering::Greater), Way::Ascending)
            | (Some(Ordering::Less), Way::Descending) => false,
        }
    }
}

/// What a row is to have next of the edges of its vertex.
struct Turn {
    /// The row, no more than itself.
    row: Row,
    vertex: GlobalVertexId,
    /// Where all entries lie that are alike as is wanted.
    shelf: Shelf,
    /// Where the entries with a value lie that are left.
    stretch: Stretch,
    /// How many of them are to be read.
    most: u32,
    nulls: Nulls,
}

/// When the edges come that have no value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Nulls {
    /// Not at all, or no more.
    Never,
    /// Now, however many of the others do.
    Now,
    /// After all others.
    Last,
}

/// Which way round an index has values in `order`, and when those come that
/// are none.
fn direction(order: Order) -> (Way, Nulls) {
    let is_first = order.compare(&Value::Null, &Value::Int64(0)) == Ok(Ordering::Less);
    (
        if is_down(order) {
            Way::Descending
        } else {
            Way::Ascending
        },
        if is_first { Nulls::Now } else { Nulls::Last },
    )
}

/// What `row` is to have next as `reading` and `paging` say, where the edges have
/// the row's `values` and are `sought` by the next; `None` when there is nothing.
fn turn(
    row: &Row,
    from: Slot,
    (reading, paging): (&Reading, &Paging),
    (values, sought): (Vec<Value>, Vec<Sought>),
) -> Option<Turn> {
    let vertex = row.held(from).vertex()?;
    if has_null(&sought) {
        // Nothing compares with one.
        return None;
    }
    // Nothing that has an entry is like what can have none.
    let shelf = reading.index.shelf(Some(vertex)).alike(&values)?;
    let (way, nulls) = direction(paging.order);
    let whole = shelf.valued()?;
    let (mut stretch, mut nulls) = if sought.is_empty() {
        (whole, nulls)
    } else {
        (shelf.both(&sought).unwrap_or(whole), Nulls::Never)
    };
    if stretch.is_empty() {
        return None;
    }
    let mut most = paging.first;
    if let Some(cursor) = Cursor::of(&row.held(paging.rest).value()) {
        most = cursor.most;
        match way {
            Way::Ascending => stretch.start = [&cursor.key[..], &[0]].concat(),
            Way::Descending => stretch.end = cursor.key,
        }
        if nulls == Nulls::Now {
            nulls = Nulls::Never;
        }
    }
    Some(Turn {
        row: row.with([(paging.rest, Value::Null)]),
        vertex,
        shelf,
        stretch,
        most: most.clamp(1, MOST),
        nulls,
    })
}

impl Turn {
    /// The cursor at the last of `entries`, if they are as many as were to be
    /// read, so that others may come.
    fn rest(&self, entries: &Entries) -> Option<Cursor> {
        let is_full = u32::try_from(entries.len()).is_ok_and(|read| read >= self.most);
        let (key, kept) = entries.last().filter(|_| is_full)?;
        Some(Cursor {
            most: self.most.saturating_mul(2).min(MOST),
            key: key.clone(),
            value: self.shelf.beyond((key, kept)).to_vec(),
        })
    }

    /// Whether the edges without a value come now, where `entries` were read
    /// of the others.
    fn has_nulls(&self, entries: &Entries) -> bool {
        match self.nulls {
            Nulls::Never => false,
            Nulls::Now => true,
            Nulls::Last => self.rest(entries).is_none(),
        }
    }
}

/// What `reading` looks for, for each of `rows`: the values under the first
/// properties, and what goes for that under the next.
async fn compared<G: Graph>(
    known: &mut Known<'_, G>,
    reading: &Reading,
    rows: &[Row],
) -> Result<Vec<(Vec<Value>, Vec<Sought>)>, Broken<G::Error>> {
    let values = known.settle(|sight| {
        let of = |row| {
            let eval = |value: &Expr| Ok(sight.keeping(sight.eval(value, row)?)?);
            let values = reading.alike.iter().map(eval);
            let values: Vec<_> = values.collect::<Result<_, Fault>>()?;
            function::known(&values)?;
            Ok((values, sought(&reading.by, eval)?))
        };
        rows.iter().map(of).collect::<Result<Vec<_>, _>>()
    });
    values.await
}

/// A row for each of the first few edges that `hop` takes from the vertex of
/// one of `rows`, by the values that an index beside it has, or for those that
/// come after the ones before. The last with a value says where that is, in
/// the place that `paging` has for it, if there may be more; those without one
/// come all at once. So does everything where the index is not to go by.
///
/// It is for queries that change nothing.
pub(in crate::run) async fn paged<G: Graph>(
    known: &mut Known<'_, G>,
    hop: &Hop,
    (reading, paging): (&Reading, &Paging),
    rows: &[Row],
) -> Result<Vec<Row>, Broken<G::Error>> {
    let index = &reading.index;
    let wanted = compared(known, reading, rows).await?;
    let turns = rows.iter().zip(wanted);
    let turns = turns.filter_map(|(row, values)| turn(row, hop.from, (reading, paging), values));
    let turns: Vec<_> = turns.collect();
    let (way, _) = direction(paging.order);
    let pages = turns
        .iter()
        .map(|turn| page(turn.vertex, turn.stretch.clone(), way, turn.most));
    let Some(held) = held(known, index, pages.collect()).await? else {
        let is_begun = |row: &Row| Cursor::of(&row.held(paging.rest).value()).is_some();
        if rows.iter().any(is_begun) {
            // It was to go by before, and all is of one moment.
            return Err(Broken::Lost);
        }
        let all: Vec<_> = turns.into_iter().map(|turn| turn.row).collect();
        return walk::hop(known, hop, &all).await;
    };
    let read_of = |turn: &Turn| held.get(&turn.stretch, turn.most);
    let bare = turns.iter().filter(|turn| turn.has_nulls(read_of(turn)));
    let (nulls, _lease) = nulls(known, hop, reading, bare).await?;
    let mut found = known.facts().gather();
    for turn in &turns {
        let entries = read_of(turn);
        let edges = index
            .edges(entries)
            .map(|edge| Edge::new(edge.ends, edge.number));
        found.add(edges.flat_map(|edge| by_edge(hop, &turn.row, edge)))?;
        if let Some(rest) = turn.rest(entries)
            && let Some(last) = found.last_mut()
        {
            last.put(paging.rest, rest.into_value());
        }
        if turn.has_nulls(entries) {
            let nulls = turn.shelf.nulls().and_then(|lie| nulls.get(&lie));
            let others = nulls.into_iter().flatten();
            found.add(others.flat_map(|edge| by_edge(hop, &turn.row, *edge)))?;
        }
    }
    Ok(found.done())
}

/// The edges that `hop` takes for each of `turns` and that have no value where
/// `reading` has the others in order, by where the entries of those lie: those
/// that the index says so of and, unless they are to be alike in anything, those
/// without any property. With them comes what counts them.
async fn nulls<'t, G: Graph>(
    known: &Known<'_, G>,
    hop: &Hop,
    reading: &Reading,
    turns: impl Iterator<Item = &'t Turn>,
) -> Result<(BTreeMap<Stretch, Vec<Edge>>, Lease), Broken<G::Error>> {
    let (graph, facts) = known.parts();
    let mut lease = facts.lease();
    let lie = turns.filter_map(|turn| Some((turn.shelf.nulls()?, turn.vertex)));
    let lie: BTreeMap<_, _> = lie.collect();
    if lie.is_empty() {
        return Ok((BTreeMap::new(), lease));
    }
    let pages = lie.iter();
    let pages = pages.map(|(at, vertex)| page(*vertex, at.clone(), Way::Ascending, u32::MAX));
    let pages: Vec<_> = pages.collect();
    let read = async { graph.paged(&pages).await.map_err(Broken::Unread) };
    let vertices = lie.values().copied();
    let vertices: BTreeSet<_> = vertices.filter(|_| reading.alike.is_empty()).collect();
    let (read, bare) = try_join(read, facts.bare_edges(graph, &vertices, hop)).await?;
    let nulls = lie.into_iter().zip(read).map(|((lie, vertex), page)| {
        let told = reading.index.edges(&page.entries);
        let told = told.map(|edge| Edge::new(edge.ends, edge.number));
        let bare = bare.get(&vertex).iter().copied();
        let edges: Vec<_> = bare.chain(told).collect();
        lease.add(size_of_val(edges.as_slice()))?;
        Ok((lie, edges))
    });
    let nulls = nulls.collect::<Result<_, Full>>()?;
    Ok((nulls, lease))
}

/// Where rows ended that others may come after.
#[derive(Debug)]
enum Ended {
    /// Among the entries of an index.
    Entries(Cursor),
    /// Among texts, the best first.
    Texts(Rest),
}

impl Ended {
    /// What a row keeps of it as `value`, if that is one.
    fn of(value: &Value) -> Option<Self> {
        let rest = || Rest::of(value).map(Self::Texts);
        Cursor::of(value).map(Self::Entries).or_else(rest)
    }

    /// Whether a row that comes after it may be before one of which `held` are
    /// the values that `by` orders rows by.
    fn may_be_before(&self, by: &[(Expr, Order)], held: &[Value]) -> bool {
        match self {
            Self::Entries(cursor) => cursor.may_be_before(by, held),
            Self::Texts(rest) => rest.may_be_before(by, held),
        }
    }
}

/// Rows of a [`Step::Page`](crate::plan::Step::Page), or of a
/// [`Step::Worded`](crate::plan::Step::Worded), that others may come after.
#[derive(Debug)]
pub(in crate::run) struct Ahead(Vec<(Ended, Row)>);

impl Ahead {
    /// Those of `rows`, which keep where that is in `rest` and are to go on
    /// without it.
    pub(in crate::run) fn of(rest: Slot, rows: &mut [Row]) -> Self {
        let mut ahead = Vec::new();
        for row in rows {
            if let Some(ended) = Ended::of(&row.held(rest).value()) {
                ahead.push((ended, row.clone()));
                row.put(rest, Value::Null);
            }
        }
        Self(ahead)
    }

    /// Those of which one that comes after may be before a row that has `last`
    /// for what `by` orders rows by; all when it has not come yet.
    pub(in crate::run) fn before(self, by: &[(Expr, Order)], last: Option<&[Value]>) -> Vec<Row> {
        let is_open = |ended: &Ended| last.is_none_or(|last| ended.may_be_before(by, last));
        let rows = self.0.into_iter();
        rows.filter(|(ended, _)| is_open(ended))
            .map(|(_, row)| row)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::Ahead;
    use crate::plan::Slot;
    use crate::row::Row;

    #[test]
    fn nothing_is_ahead_of_rows_that_were_told_of_whole() {
        let ahead = Ahead::of(Slot::FIRST, &mut [Row::default()]);
        assert_eq!(ahead.before(&[], None), []);
    }
}
