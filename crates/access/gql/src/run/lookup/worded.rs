//! The vertices whose texts go with some words, the best first, and after them,
//! where they are wanted, those whose texts have none of the words.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU32;
use std::sync::Arc;

use leaph_gql::Value;
use oleaph_graph::GlobalVertexId;

use super::{MORE, listed, scored};
use crate::catalog::index::IndexId;
use crate::catalog::index::scoring::{Among, Look, Topic};
use crate::plan::Worded;
use crate::plan::expr::{Expr, Order};
use crate::row::Row;
use crate::row::element::Element;
use crate::run::Broken;
use crate::run::eval::Sight;
use crate::run::eval::known::Known;
use crate::run::fault::Fault;
use crate::run::graph::Graph;

/// What is left to be asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Left {
    /// So many of the best, those given among them.
    Best(u32),
    /// Only those that an index does not tell of.
    Others,
}

/// What comes after the vertices that a row was given.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Rest {
    /// What the order goes by first, such as how well a text goes with the words: none
    /// of the others is before that.
    fit: f64,
    /// What is to be asked for next.
    left: Left,
    /// Those given.
    given: BTreeSet<GlobalVertexId>,
}

impl Rest {
    /// The one that a row keeps as `value`, if it is one.
    pub(super) fn of(value: &Value) -> Option<Self> {
        let Value::List(parts) = value else {
            return None;
        };
        let [Value::Float64(fit), most, given @ ..] = parts.as_slice() else {
            return None;
        };
        let left = if let Value::Uint32(most) = most {
            Left::Best(*most)
        } else {
            Left::Others
        };
        let given = given.iter().map(|given| Element::of(given)?.vertex());
        Some(Self {
            fit: *fit,
            left,
            given: given.collect::<Option<_>>()?,
        })
    }

    /// That of a row that was given nothing: none is before `fit`, and what is `left`
    /// is to be asked for.
    pub(super) const fn new(fit: f64, left: Left) -> Self {
        Self {
            fit,
            left,
            given: BTreeSet::new(),
        }
    }

    /// That after `vertices`, too: none of the others is before `fit`, and what is
    /// `left` is to be asked for next.
    pub(super) fn after(&self, fit: f64, left: Left, vertices: &[GlobalVertexId]) -> Self {
        let given = self.given.iter().chain(vertices);
        Self {
            fit,
            left,
            given: given.copied().collect(),
        }
    }

    /// What is to be asked for next.
    pub(super) const fn left(&self) -> Left {
        self.left
    }

    /// Whether `vertex` was given.
    pub(super) fn has(&self, vertex: GlobalVertexId) -> bool {
        self.given.contains(&vertex)
    }

    /// What a row keeps of it.
    pub(super) fn into_value(self) -> Value {
        let given = self.given.into_iter();
        let given = given.map(|vertex| Element::Node(vertex).into_value());
        let most = match self.left {
            Left::Best(most) => Value::Uint32(most),
            Left::Others => Value::Null,
        };
        Value::List(
            [Value::Float64(self.fit), most]
                .into_iter()
                .chain(given)
                .collect(),
        )
    }

    /// Whether a row that comes after it may be before one of which `held` are
    /// the values that `by`, first how well a text goes with the words, orders
    /// rows by.
    pub(super) fn may_be_before(&self, by: &[(Expr, Order)], held: &[Value]) -> bool {
        let Some(((_, order), last)) = by.first().zip(held.first()) else {
            return true;
        };
        match order.compare(&Value::Float64(self.fit), last) {
            Ok(Ordering::Greater) => false,
            // The rest of the order may tell them apart.
            Ok(Ordering::Equal) => by.len() > 1,
            Ok(Ordering::Less) | Err(_) => true,
        }
    }
}

/// What a row is to have next.
#[derive(Debug, Clone)]
struct Turn {
    /// The row, no more than itself.
    row: Row,
    /// The words, unless they are NULL.
    words: Option<Arc<str>>,
    /// What comes next, and after the vertices that it was given.
    rest: Rest,
}

/// What an index is asked for.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Ask {
    index: IndexId,
    words: Arc<str>,
    /// How many of the best.
    most: u32,
}

/// What there is to find vertices for rows in.
struct Found {
    /// What the indexes tell of.
    best: BTreeMap<Ask, Vec<(GlobalVertexId, f64)>>,
    /// All of those of which some have none of the words.
    others: Vec<GlobalVertexId>,
}

/// What a row is given.
struct Given {
    /// The vertices, each with its score.
    vertices: Vec<(GlobalVertexId, Value)>,
    /// What comes after them, if anything may.
    rest: Option<Rest>,
}

impl Turn {
    /// The first of `row`, or the next.
    fn of(sight: &Sight<'_>, worded: &Worded, row: &Row) -> Result<Self, Fault> {
        let words = scored::words(sight, &worded.score, row)?;
        let best = worded.best.as_ref();
        let rest = best.and_then(|best| Rest::of(&row.held(best.rest).value()));
        let is_over = best.map(|best| (best.rest, Value::Null));
        Ok(Self {
            row: row.with(is_over),
            rest: rest.unwrap_or_else(|| {
                let most = best.map_or(u32::MAX, |best| best.first);
                let left = words.as_ref().map_or(Left::Others, |_| Left::Best(most));
                Rest::new(f64::INFINITY, left)
            }),
            words,
        })
    }

    /// What the indexes of `worded` are to be asked for it.
    fn asks(&self, worded: &Worded) -> Vec<Ask> {
        let (Some(words), Left::Best(most)) = (&self.words, self.rest.left()) else {
            return Vec::new();
        };
        let indexes = worded.score.indexes.iter();
        let asks = indexes.map(|(_, index)| Ask {
            index: *index,
            words: Arc::clone(words),
            most,
        });
        asks.collect()
    }

    /// Whether only those are left that have none of the words.
    const fn is_after_the_best(&self) -> bool {
        matches!(self.rest.left(), Left::Others)
    }

    /// What it is given next, of `found`.
    fn next(&self, sight: &Sight<'_>, worded: &Worded, found: &Found) -> Result<Given, Fault> {
        let is_new = |vertex: &GlobalVertexId| !self.rest.has(*vertex);
        let Left::Best(most) = self.rest.left() else {
            let score = self
                .words
                .as_ref()
                .map_or(Value::Null, |_| Value::Float64(0.0));
            let others = found.others.iter().copied().filter(is_new);
            return Ok(Given {
                vertices: others.map(|vertex| (vertex, score.clone())).collect(),
                rest: None,
            });
        };
        let mut vertices = Vec::new();
        let mut fit = None;
        for ask in self.asks(worded) {
            let best = found.best.get(&ask).map_or(&[][..], Vec::as_slice);
            for (vertex, score) in best.iter().filter(|(vertex, _)| is_new(vertex)) {
                let is_there = sight.has(*vertex);
                // Another of the indexes may have it too.
                let index = worded.score.index(sight.labels(*vertex)?);
                let is_it = is_there && index == Some(ask.index);
                vertices.extend(is_it.then_some((*vertex, Value::Float64(*score))));
            }
            let is_full = u32::try_from(best.len()).is_ok_and(|told| told >= most);
            if let Some((_, last)) = best.last().filter(|_| is_full) {
                fit = Some(fit.map_or(*last, |fit| f64::max(fit, *last)));
            }
        }
        let given: Vec<_> = vertices.iter().map(|(vertex, _)| *vertex).collect();
        let others = worded.best.as_ref().and_then(|best| best.others);
        // Whoever asked for all there can be has them.
        let left = NonZeroU32::new(u32::MAX.saturating_sub(most));
        let rest = match fit.zip(left) {
            Some((fit, _)) => {
                let more = Left::Best(most.saturating_mul(MORE));
                Some(self.rest.after(fit, more, &given))
            }
            None => others.map(|_| self.rest.after(0.0, Left::Others, &given)),
        };
        Ok(Given { vertices, rest })
    }
}

/// What is to be found for `turns`.
async fn found<G: Graph>(
    known: &mut Known<'_, G>,
    worded: &Worded,
    turns: &[Turn],
) -> Result<Found, Broken<G::Error>> {
    let asks: BTreeSet<_> = turns.iter().flat_map(|turn| turn.asks(worded)).collect();
    let looks = asks.iter().map(|ask| {
        let topic = Topic::Words(Arc::clone(&ask.words));
        let index = ask.index;
        (Look { index, topic }, Among::Best(ask.most))
    });
    let told = scored::each_told(known, looks).await?;
    let others = worded.best.as_ref().and_then(|best| best.others);
    let others = others.filter(|_| turns.iter().any(Turn::is_after_the_best));
    Ok(Found {
        best: asks.into_iter().zip(told).collect(),
        others: match others {
            Some(others) => listed(known, others).await?,
            None => Vec::new(),
        },
    })
}

/// A row for each vertex that `worded` finds for one of `rows`, or for each of
/// the first few, or of those that come after the ones before. The last says
/// what comes after it, if anything may.
pub(in crate::run) async fn worded<G: Graph>(
    known: &mut Known<'_, G>,
    worded: &Worded,
    rows: &[Row],
) -> Result<Vec<Row>, Broken<G::Error>> {
    let turns = known.settle(|sight| {
        let turns = rows.iter().map(|row| Turn::of(sight, worded, row));
        turns.collect::<Result<Vec<_>, _>>()
    });
    let mut turns = turns.await?;
    let mut out = known.facts().gather();
    while !turns.is_empty() {
        let found = found(known, worded, &turns).await?;
        let next = known.settle(|sight| {
            let next = turns.iter().map(|turn| turn.next(sight, worded, &found));
            next.collect::<Result<Vec<_>, _>>()
        });
        let next = next.await?;
        let mut again = Vec::new();
        for (turn, Given { vertices, rest }) in turns.into_iter().zip(next) {
            if vertices.is_empty() {
                let Turn { row, words, .. } = turn;
                again.extend(rest.map(|rest| Turn { row, words, rest }));
                continue;
            }
            out.add(vertices.into_iter().map(|(vertex, score)| {
                let vertex = (worded.vertex, Element::Node(vertex).into_value());
                turn.row.with([vertex, (worded.score.slot, score)])
            }))?;
            if let (Some(best), Some(last)) = (&worded.best, out.last_mut()) {
                let rest = rest.map_or(Value::Null, Rest::into_value);
                last.put(best.rest, rest);
            }
        }
        turns = again;
    }
    Ok(out.done())
}
