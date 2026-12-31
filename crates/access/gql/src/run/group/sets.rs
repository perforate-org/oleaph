//! Several groupings of the same rows.
//!
//! The rows are put in groups once, by all keys. Those of a grouping by fewer
//! are made of the groups of another that has these keys and is the smallest so
//! far, without a look at the rows, unless what is made of a group takes them.

use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap};

use leaph_gql::{GroupKey, Value};
use leaph_gql_eval::aggregate::Accumulator;

use super::{Group, accumulator, add, times};
use crate::plan::expr::{Expr, Fold};
use crate::plan::{Sets, Slot};
use crate::row::Row;
use crate::run::eval::Sight;
use crate::run::facts::gathered::is_within_bounds;
use crate::run::fault::Fault;

/// The groups of one grouping.
struct Grouping<'s> {
    /// The places of its keys.
    keys: &'s BTreeSet<usize>,
    groups: Vec<Joint>,
}

/// A group of one grouping.
struct Joint {
    /// What it has of every key, those too that its grouping lacks.
    key: Vec<Value>,
    /// The places of the groups by all keys that it is made of.
    of: Vec<usize>,
    /// What each fold has come to, but for those that take the rows.
    folded: Vec<Accumulator>,
}

impl Joint {
    /// Takes in the groups that `other` is made of.
    fn join(&mut self, other: &Self) -> Result<(), Fault> {
        self.of.extend(&other.of);
        for (all, more) in self.folded.iter_mut().zip(&other.folded) {
            if let Some(joined) = all.joined(more)? {
                *all = joined;
            }
        }
        Ok(())
    }
}

/// Rows that are alike in all keys.
#[derive(Default)]
struct Finest<'r> {
    groups: Vec<(Vec<Value>, Vec<&'r Row>)>,
}

impl<'r> Finest<'r> {
    /// `rows` by the keys `by`.
    fn of(sight: &Sight<'_>, by: &[Expr], rows: &'r [Row]) -> Result<Self, Fault> {
        let mut places = HashMap::new();
        let mut finest = Self::default();
        for row in rows {
            let key = by.iter().map(|key| sight.eval(key, row));
            let key = key.collect::<Result<Vec<_>, _>>()?;
            let group: Group = key.iter().cloned().map(GroupKey::new).collect();
            let next = finest.groups.len();
            let place = *places.entry(group).or_insert(next);
            match finest.groups.get_mut(place) {
                Some((_, alike)) => alike.push(row),
                None => finest.groups.push((key, vec![row])),
            }
        }
        Ok(finest)
    }

    /// The rows of the groups in the places `of`.
    fn rows(&self, of: &[usize]) -> impl Iterator<Item = &'r Row> {
        let groups = of.iter().filter_map(|place| self.groups.get(*place));
        groups.flat_map(|(_, rows)| rows.iter().copied())
    }
}

/// How the groups are made.
struct Making<'a, 'r> {
    sight: &'a Sight<'a>,
    folds: &'a [(Slot, Fold)],
    /// Where a row has how many it stands for.
    times: Slot,
    finest: Finest<'r>,
    /// What the folds make of nothing, and whether they take the rows.
    fresh: Vec<(Accumulator, Source)>,
}

/// What a fold of a group goes by.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    /// What it came to for the groups that it is made of.
    Groups,
    /// All rows.
    Rows,
}

impl<'a> Making<'a, '_> {
    /// Nothing folded yet.
    fn none(&self) -> Vec<Accumulator> {
        let fresh = self.fresh.iter();
        fresh.map(|(accumulator, _)| accumulator.clone()).collect()
    }

    /// Adds `rows` to those of `folded` that go by `source`.
    fn add<'x>(
        &self,
        source: Source,
        rows: impl Iterator<Item = &'x Row>,
        folded: &mut [Accumulator],
    ) -> Result<(), Fault> {
        let kinds = self.folds.iter().zip(&self.fresh).zip(folded);
        let mut own: Vec<_> = kinds.filter(|((_, (_, own)), _)| *own == source).collect();
        if own.is_empty() {
            return Ok(());
        }
        for row in rows {
            let row = (row, times(self.times, row));
            for (((_, fold), _), all) in &mut own {
                add(self.sight, fold, row, all)?;
            }
        }
        Ok(())
    }

    /// The groups by all `keys`.
    fn finest(&self, keys: &'a BTreeSet<usize>) -> Result<Grouping<'a>, Fault> {
        let groups = self.finest.groups.iter().enumerate();
        let groups = groups.map(|(place, (key, rows))| {
            let mut folded = self.none();
            self.add(Source::Groups, rows.iter().copied(), &mut folded)?;
            Ok(Joint {
                key: key.clone(),
                of: vec![place],
                folded,
            })
        });
        Ok(Grouping {
            keys,
            groups: groups.collect::<Result<_, Fault>>()?,
        })
    }

    /// The groups by `keys`, made of those `finer`.
    fn coarser(
        &self,
        keys: &'a BTreeSet<usize>,
        finer: &Grouping<'_>,
    ) -> Result<Grouping<'a>, Fault> {
        let mut places = HashMap::new();
        let mut groups: Vec<Joint> = Vec::new();
        for joint in &finer.groups {
            let key = keys.iter().filter_map(|place| joint.key.get(*place));
            let key: Group = key.cloned().map(GroupKey::new).collect();
            let next = groups.len();
            let place = *places.entry(key).or_insert(next);
            let Some(group) = groups.get_mut(place) else {
                groups.push(Joint {
                    key: joint.key.clone(),
                    of: joint.of.clone(),
                    folded: joint.folded.clone(),
                });
                continue;
            };
            group.join(joint)?;
        }
        // All rows are one group where nothing tells them apart, even none.
        if keys.is_empty() && groups.is_empty() {
            groups.push(Joint {
                key: Vec::new(),
                of: Vec::new(),
                folded: self.none(),
            });
        }
        Ok(Grouping { keys, groups })
    }

    /// The row of `group`, of a grouping by `keys`, whose places are `slots`.
    fn row(&self, group: &Joint, keys: &BTreeSet<usize>, slots: &[Slot]) -> Result<Row, Fault> {
        let mut out = self
            .finest
            .rows(&group.of)
            .next()
            .cloned()
            .unwrap_or_default();
        for (place, slot) in slots.iter().enumerate() {
            let value = group.key.get(place).filter(|_| keys.contains(&place));
            out.put(*slot, value.cloned().unwrap_or(Value::Null));
        }
        let mut folded = group.folded.clone();
        self.add(Source::Rows, self.finest.rows(&group.of), &mut folded)?;
        for ((slot, _), value) in self.folds.iter().zip(folded) {
            out.put(*slot, value.finish()?);
        }
        out.put(self.times, Value::Null);
        Ok(out)
    }
}

/// A row for each group of each of the groupings `sets` of `rows` by the keys
/// `by`: the first of the group with what `folds` make of it. A row counts as
/// many times as it has in `times`.
///
/// There may be too few where there are more than any step may give.
pub(super) fn fold(
    sight: &Sight<'_>,
    (by, sets): (&[Expr], &Sets),
    folds: &[(Slot, Fold)],
    times: Slot,
    rows: &[Row],
) -> Result<Vec<Row>, Fault> {
    let fresh = folds.iter().map(|(_, fold)| {
        let none = accumulator(fold)?;
        let source = match none.joined(&none)? {
            Some(_) => Source::Groups,
            None => Source::Rows,
        };
        Ok((none, source))
    });
    let making = Making {
        sight,
        folds,
        times,
        finest: Finest::of(sight, by, rows)?,
        fresh: fresh.collect::<Result<_, Fault>>()?,
    };
    let all = (0..by.len()).collect();
    let mut made = vec![making.finest(&all)?];
    let mut wanted: Vec<_> = sets.each.iter().collect();
    wanted.sort_by_key(|keys| Reverse(keys.len()));
    let mut out = Vec::new();
    for keys in wanted {
        let finer = made.iter().filter(|finer| finer.keys.is_superset(keys));
        let Some(finer) = finer.min_by_key(|finer| finer.groups.len()) else {
            continue;
        };
        let grouping = making.coarser(keys, finer)?;
        for group in &grouping.groups {
            if !is_within_bounds(out.len()) {
                return Ok(out);
            }
            out.push(sight.keeping(making.row(group, keys, &sets.keys)?)?);
        }
        made.push(grouping);
    }
    Ok(out)
}
