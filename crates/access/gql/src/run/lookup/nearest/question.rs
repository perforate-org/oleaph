//! What is asked for once for some rows, and what makes one ranking of what is told.

use leaph_gql::Value;
use oleaph_data::{PropertyId, Reading};
use oleaph_fuse::{Fusion, Pulls, Share, Weights, fused, reranked};
use oleaph_graph::GlobalVertexId;

use super::with;
use crate::catalog::index::scoring::{Look, Told, Topic, Vector};
use crate::catalog::permit::criterion::Criterion;
use crate::plan::expr::Expr;
use crate::plan::looking::{Again, Alike, Asked, Counts, Nearest, Onward, Wanted};
use crate::row::Row;
use crate::run::eval::Sight;
use crate::run::fault::{Bounding, Fault};

/// How many of the best by each of two rankings are put together, or ranked again,
/// at least: as many as Oleaph Search takes.
const WINDOW: u32 = 50;

/// What is asked for once for some of the rows.
#[derive(Debug)]
pub(super) struct Question {
    /// The first of these, which has in every place that this reads what they all
    /// have.
    row: Row,
    /// What is looked for: what the vertices are to be near to, and then the words
    /// that their texts are to have, if some are wanted.
    looks: Vec<Look>,
    /// How the two are put together.
    fusion: Fusion,
    /// What the best are looked at again for.
    again: Option<Closer>,
    /// How many vertices there are to be at most.
    most: usize,
    /// How much the links of what is found by way of these count for, and how many of
    /// that there are to be at most.
    onward: (Pulls, usize),
}

/// A closer look at the best.
#[derive(Debug)]
pub(super) struct Closer {
    look: Look,
    /// How much it counts for.
    share: Share,
}

/// The text that `value` is, for a look that is for one; `None` where it is NULL.
fn text(value: &Value, or: Fault) -> Result<Option<&str>, Fault> {
    if let Value::Text(text) = value {
        Ok(Some(text))
    } else if matches!(value, Value::Null) {
        Ok(None)
    } else {
        Err(or)
    }
}

/// The values that `alike` stands for, for `row`, but for NULL, which nothing is
/// equal to.
fn values(sight: &Sight<'_>, alike: &Alike, row: &Row) -> Result<Vec<Value>, Fault> {
    let mut all = match alike {
        Alike::This(one) => vec![sight.eval(one, row)?],
        Alike::Any(each) => {
            let each = each.iter().map(|one| sight.eval(one, row));
            each.collect::<Result<_, _>>()?
        }
        Alike::In(list) => {
            let list = sight.eval(list, row)?;
            if let Value::List(each) = list {
                each
            } else if matches!(list, Value::Null) {
                Vec::new()
            } else {
                return Err(Fault::NotAList);
            }
        }
    };
    all.retain(|value| !matches!(value, Value::Null));
    Ok(all)
}

/// What is so of the vertices that go with `asked` for `row`, if an index says it that
/// has the properties `beside`.
pub(in crate::run::lookup) fn criterion(
    sight: &Sight<'_>,
    row: &Row,
    (asked, beside): (&[Asked], &[PropertyId]),
) -> Result<Option<Criterion>, Fault> {
    let mut all = Vec::with_capacity(asked.len());
    for (property, op, alike) in asked {
        let values = values(sight, alike, row)?;
        let one = if values.is_empty() {
            Some(Criterion::Any(Vec::new()))
        } else {
            Criterion::asked((*property, (*op).into()), &values, beside)
        };
        let Some(one) = one else {
            return Ok(None);
        };
        all.push(one);
    }
    Ok(Some(Criterion::All(all)))
}

/// What `nearest` looks for where its `value` is that; `None` where it is NULL.
fn topic(nearest: &Nearest, value: &Value) -> Result<Option<Topic>, Fault> {
    if matches!(value, Value::Null) {
        return Ok(None);
    }
    match nearest.reading {
        Reading::Vector(shape) => {
            let vector = Vector::of(value).and_then(|vector| shape.fit(vector.numbers()));
            let vector = vector.ok_or_else(|| Fault::Unlike(shape.length()))?;
            Ok(Some(Topic::Vector(vector.into(), shape.likeness())))
        }
        Reading::Meaning | Reading::Words => {
            let text = text(value, Fault::Meaningless)?;
            Ok(text.map(|text| Topic::Meaning(text.into())))
        }
    }
}

/// The number that `weight` is for `row`, or `own` where nothing says any.
fn weight(sight: &Sight<'_>, weight: Option<&Expr>, own: f64, row: &Row) -> Result<f64, Fault> {
    let Some(weight) = weight else {
        return Ok(own);
    };
    sight.eval(weight, row)?.as_f64().ok_or(Fault::Weightless)
}

/// How what `wanted` finds is put together with what is near, for `row`.
fn fusion(sight: &Sight<'_>, wanted: &Wanted, row: &Row) -> Result<Fusion, Fault> {
    let (own, by): (_, fn(Weights) -> Fusion) = match wanted.by {
        Counts::Scores => (Weights::OF_SCORES, Fusion::Scores),
        Counts::Places => (Weights::OF_PLACES, Fusion::Places),
    };
    let (words, near) = &wanted.weights;
    let words = weight(sight, words.as_ref(), own.words(), row)?;
    let near = weight(sight, near.as_ref(), own.meaning(), row)?;
    Weights::new(words, near).map(by).ok_or(Fault::Weightless)
}

/// How much links count for where `said` says it, each as it does by itself where it does
/// not.
fn pulls(said: &Value) -> Option<Pulls> {
    let Value::Record(fields) = said else {
        return None;
    };
    let own = Pulls::default();
    let (mut rank, mut beside) = (own.rank(), own.beside());
    for (name, value) in fields {
        let pull = match name.as_str() {
            "pagerank" => &mut rank,
            "adjacent" => &mut beside,
            _ => return None,
        };
        *pull = value.as_f64()?;
    }
    Pulls::new(rank, beside)
}

/// What `onward` asks for, for `row`.
fn linked(sight: &Sight<'_>, onward: &Onward, row: &Row) -> Result<(Pulls, usize), Fault> {
    let pulls = match &onward.pulls {
        None => Pulls::default(),
        Some(said) => pulls(&sight.eval(said, row)?).ok_or(Fault::Pulless)?,
    };
    let most = Bounding::Limit.rows(&sight.eval(&onward.most, row)?)?;
    Ok((pulls, most))
}

impl Closer {
    /// That of `again` for `row`; `None` where it is for NULL.
    fn of(sight: &Sight<'_>, again: &Again, row: &Row) -> Result<Option<Self>, Fault> {
        let to = sight.eval(&again.to, row)?;
        let share = match &again.share {
            None => Share::OF_LATE,
            Some(share) => {
                let share = sight.eval(share, row)?.as_f64();
                share.and_then(Share::new).ok_or(Fault::Shareless)?
            }
        };
        let to = text(&to, Fault::Meaningless)?;
        Ok(to.map(|to| Self {
            look: Look {
                index: again.index,
                topic: Topic::Answer(to.into()),
            },
            share,
        }))
    }

    /// What is looked for.
    pub(super) const fn look(&self) -> &Look {
        &self.look
    }

    /// Ranks what was `found` by what the look `told` too.
    pub(super) fn rank(&self, found: &mut Vec<(GlobalVertexId, f64)>, mut told: Told) {
        told.sort_unstable_by_key(|(vertex, _)| *vertex);
        let score = |vertex: &GlobalVertexId| {
            let at = told.binary_search_by_key(vertex, |(vertex, _)| *vertex);
            let (_, score) = told.get(at.ok()?)?;
            Some(*score)
        };
        let again: Vec<_> = found.iter().map(|(vertex, _)| score(vertex)).collect();
        *found = reranked(std::mem::take(found), &again, self.share);
    }
}

impl Question {
    /// What `row` asks for, if that is anything.
    pub(super) fn of(
        sight: &Sight<'_>,
        nearest: &Nearest,
        row: &Row,
    ) -> Result<Option<Self>, Fault> {
        let topic = topic(nearest, &sight.eval(&nearest.to, row)?)?;
        let index = nearest.index;
        let mut looks = vec![topic.map(|topic| Look { index, topic })];
        let by = if let Some(wanted) = &nearest.words {
            let words = sight.eval(&wanted.words, row)?;
            let words = text(&words, Fault::Wordless)?;
            looks.push(words.map(|words| Look {
                index: wanted.index,
                topic: Topic::Words(words.into()),
            }));
            fusion(sight, wanted, row)?
        } else {
            Fusion::default()
        };
        let again = nearest.again.as_ref();
        let again = again
            .map(|again| Closer::of(sight, again, row))
            .transpose()?;
        let most = Bounding::Limit.rows(&sight.eval(&nearest.most, row)?)?;
        let onward = nearest.onward.as_ref();
        let onward = onward.map(|onward| linked(sight, onward, row));
        let onward = onward.transpose()?.unwrap_or_default();
        // Nothing is near to NULL, nor goes with it.
        let is_null = again.as_ref().is_some_and(Option::is_none);
        let looks = looks.into_iter().collect::<Option<Vec<_>>>();
        Ok(looks.filter(|_| most > 0 && !is_null).map(|looks| Self {
            row: row.clone(),
            looks,
            fusion: by,
            again: again.flatten(),
            most,
            onward,
        }))
    }

    /// What is so of the vertices that go with `asked`, if an index says it that has the
    /// properties `beside`.
    pub(super) fn criterion(
        &self,
        sight: &Sight<'_>,
        asked: (&[Asked], &[PropertyId]),
    ) -> Result<Option<Criterion>, Fault> {
        criterion(sight, &self.row, asked)
    }

    /// A row with each of `vertices`, as `nearest` has it, and all that is asked with.
    pub(super) fn rows(
        &self,
        nearest: &Nearest,
        vertices: &[GlobalVertexId],
    ) -> impl Iterator<Item = Row> {
        vertices
            .iter()
            .map(|vertex| with(nearest, &self.row, *vertex))
    }

    /// What is looked for in the indexes.
    pub(super) fn looks(&self) -> &[Look] {
        &self.looks
    }

    /// What the best are looked at again for.
    pub(super) const fn again(&self) -> Option<&Closer> {
        self.again.as_ref()
    }

    /// How many vertices there are to be at most.
    pub(super) const fn most(&self) -> usize {
        self.most
    }

    /// How much the links of what is found by way of these count for, and how many of that
    /// there are to be at most.
    pub(super) const fn onward(&self) -> (Pulls, usize) {
        self.onward
    }

    /// How many of the best there are to be by each look.
    pub(super) fn window(&self) -> u32 {
        let most = u32::try_from(self.most).unwrap_or(u32::MAX);
        if self.looks.len() == 1 && self.again.is_none() {
            most
        } else {
            most.max(WINDOW)
        }
    }

    /// One ranking of what each look `told`, the best first.
    pub(super) fn ranked(&self, told: Vec<Told>) -> Told {
        let window = usize::try_from(self.window()).unwrap_or(usize::MAX);
        match told.as_slice() {
            [near, words] => fused(words, near, self.fusion, window),
            _ => told.into_iter().flatten().collect(),
        }
    }
}
