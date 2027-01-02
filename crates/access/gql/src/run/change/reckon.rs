//! What the clauses of a catalog come to for a row.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::Arc;

use leaph_gql::{Value, ast};
use leaph_sql::schema::{TriggerEvent, Version};
use oleaph_data::{PropertyId, Record};

use super::{Assigned, kept, recorded};
use crate::catalog::index::entry::Seen;
use crate::catalog::index::part::Reckons;
use crate::catalog::source::Clause;
use crate::catalog::table::Rows;
use crate::catalog::table::view::reactions::{Does, Reaction};
use crate::plan::Slot;
use crate::plan::change::Made;
use crate::plan::expr::Expr;
use crate::plan::lower;
use crate::row::Row;
use crate::row::element::Owner;
use crate::run::Broken;
use crate::run::eval::Sight;
use crate::run::eval::known::Known;
use crate::run::facts::Facts;
use crate::run::fault::Fault;
use crate::run::graph::Graph;

/// A clause as rows are held against it: each column is in the place beside its
/// property.
type Lowered = Rc<(Expr, Vec<(PropertyId, Slot)>)>;

/// What a trigger does, with the place of each column that it reads, and of which
/// version of the row that is.
type Reacting = Rc<(Expr, Vec<(Version, PropertyId, Slot)>)>;

/// What the triggers of its tables make of a row that something is to be done to.
pub(super) enum Fate {
    /// It is as it was to be.
    Same,
    /// It is this.
    Other(Record),
    /// Nothing is done to it.
    Left,
}

impl Fate {
    /// That of something that is to be `other`, if that is not what it is.
    pub(super) fn of(other: Option<Record>) -> Self {
        other.map_or(Self::Same, Self::Other)
    }
}

/// What something was that is there, and what it is to be.
type Versions<'v> = (Option<Seen<'v>>, Option<Seen<'v>>);

/// Something new, as its tables have it.
pub(super) struct Added {
    /// What it was to keep before the triggers saw it.
    pub asked: Record,
    /// What it keeps, where that is something else.
    pub kept: Option<Record>,
}

impl Added {
    /// What `row` has of it, where triggers `made` it before.
    pub(super) fn before(made: &Made, row: &Row) -> Result<Self, Fault> {
        Ok(Self {
            asked: of_row(made, row, made.asked)?,
            kept: Some(of_row(made, row, made.kept)?),
        })
    }
}

/// The record that the place `slot` of `row` has of something to be `made`.
fn of_row(made: &Made, row: &Row, slot: Slot) -> Result<Record, Fault> {
    let value = row.held(slot).value();
    let Value::Record(fields) = &*value else {
        return Err(Fault::NotKept);
    };
    let column = |name: &String| made.columns.iter().find(|(known, _)| known == name);
    let fields = fields.iter().filter_map(|(name, field)| {
        let (_, column) = column(name)?;
        Some(kept(field).map(|bytes| (*column, bytes)))
    });
    recorded(fields.collect::<Result<_, _>>()?)
}

/// `rows`, each with what the triggers of its table make of what it is to add, but for those that
/// they leave out.
pub(super) async fn react<G: Graph>(
    known: &mut Known<'_, G>,
    made: &Made,
    rows: Vec<Row>,
) -> Result<Vec<Row>, Broken<G::Error>> {
    let labels = [made.label];
    let all = known
        .settle(|sight| {
            let reckoner = Reckoner::default();
            let one = |row: &Row| {
                let asked = of_row(made, row, made.asked)?;
                let Some(added) = reckoner.added(sight, Seen::Node(&labels, &asked))? else {
                    return Ok(None);
                };
                let record = added.kept.unwrap_or(added.asked);
                let field = |(name, column): &(String, PropertyId)| {
                    Ok::<_, Fault>((name.clone(), value_of(Some(&record), *column)?))
                };
                let fields = made.columns.iter().map(field).collect::<Result<_, _>>()?;
                Ok(Some(Value::Record(fields)))
            };
            rows.iter().map(one).collect::<Result<Vec<_>, Fault>>()
        })
        .await?;
    let rows = rows.into_iter().zip(all);
    let rows = rows.filter_map(|(mut row, record)| {
        row.put(made.kept, record?);
        Some(row)
    });
    Ok(rows.collect())
}

/// Whoever works out what clauses come to, each of which is made out once.
#[derive(Debug, Default)]
pub(crate) struct Reckoner {
    /// Nothing: a clause says all there is to know of but the row.
    facts: Facts,
    lowered: RefCell<Vec<(Clause, Lowered)>>,
    reacting: RefCell<Vec<(Arc<Does>, Reacting)>>,
}

impl Reckoner {
    /// `clause` as rows are held against it.
    fn lowered(&self, clause: &Clause) -> Result<Lowered, Fault> {
        let mut all = self.lowered.borrow_mut();
        if let Some((_, lowered)) = all.iter().find(|(of, _)| of == clause) {
            return Ok(Rc::clone(lowered));
        }
        let lowered = lower::clause(clause).map_err(|_| Fault::NotKept)?;
        let lowered = Rc::new(lowered);
        all.push((clause.clone(), Rc::clone(&lowered)));
        Ok(lowered)
    }

    /// What `does` says, by what the query that `facts` are for was given.
    fn reacting(&self, does: &Arc<Does>, facts: &Facts) -> Result<Reacting, Fault> {
        let mut all = self.reacting.borrow_mut();
        if let Some((_, lowered)) = all.iter().find(|(of, _)| Arc::ptr_eq(of, does)) {
            return Ok(Rc::clone(lowered));
        }
        let names = does.reads().iter().map(|(name, ..)| name.as_str());
        let (says, slots) =
            lower::reaction(does.value(), names, facts.all_given()).map_err(|_| Fault::NotKept)?;
        let reads = does.reads().iter().zip(slots);
        let reads = reads.map(|((_, version, property), slot)| (*version, *property, slot));
        let lowered = Rc::new((says, reads.collect()));
        all.push((Arc::clone(does), Rc::clone(&lowered)));
        Ok(lowered)
    }

    /// What the triggers of its tables make of something that `was` there and `is` to be,
    /// of which `written` are written.
    fn fate(
        &self,
        sight: &Sight<'_>,
        (was, is): Versions<'_>,
        written: &BTreeSet<PropertyId>,
    ) -> Result<Fate, Fault> {
        let declared = sight.facts().reactions();
        let tables = declared.iter();
        let tables = tables.filter_map(|(rows, all)| Some((event(rows, (was, is), written)?, all)));
        let reactions = tables.flat_map(|(event, all)| {
            let is_written = |column| written.contains(&column);
            all.iter().filter(move |one| one.is_for(event, is_written))
        });
        let mut other = None;
        for reaction in reactions {
            let now = other.as_ref().or_else(|| is.map(Seen::record));
            match self.reacted(sight, reaction, (was.map(Seen::record), now))? {
                Fate::Left => return Ok(Fate::Left),
                Fate::Same => {}
                Fate::Other(made) => other = Some(made),
            }
        }
        Ok(Fate::of(other))
    }

    /// What `reaction` makes of a row that has the record `was` and is to have `now`.
    fn reacted(
        &self,
        sight: &Sight<'_>,
        reaction: &Reaction,
        (was, now): (Option<&Record>, Option<&Record>),
    ) -> Result<Fate, Fault> {
        let does = reaction.does().map_err(Fault::Misfired)?;
        let lowered = self.reacting(&does, sight.facts())?;
        let (value, reads) = &*lowered;
        let values = reads.iter().map(|(version, property, slot)| {
            let record = match version {
                Version::Old => was,
                Version::New => now,
            };
            Ok::<_, Fault>((*slot, value_of(record, *property)?))
        });
        let row = Row::of(values.collect::<Result<Vec<_>, _>>()?);
        let Value::Record(says) = sight.eval(value, &row)? else {
            return Ok(Fate::Left);
        };
        Ok(match now.filter(|_| !says.is_empty()) {
            Some(now) => Fate::Other(having(now, &does, &says)?),
            None => Fate::Same,
        })
    }

    /// What is added where `seen` is asked for, once its tables and their triggers had their
    /// say; `None` when a trigger leaves it out.
    pub(super) fn added(&self, sight: &Sight<'_>, seen: Seen<'_>) -> Result<Option<Added>, Fault> {
        let facts = sight.facts();
        let fitting = facts.typed(None, seen)?;
        let asked = fitting.unwrap_or_else(|| seen.record().clone());
        let fate = self.fate(sight, (None, Some(seen.keeping(&asked))), &BTreeSet::new())?;
        let other = match fate {
            Fate::Left => return Ok(None),
            Fate::Same => None,
            Fate::Other(record) => {
                let typed = facts.typed(None, seen.keeping(&record))?;
                Some(typed.unwrap_or(record))
            }
        };
        let now = other.as_ref().unwrap_or(&asked);
        let computed = facts.computed(seen.keeping(now), self)?;
        let kept = computed.or(other);
        Ok(Some(Added { asked, kept }))
    }

    /// What the triggers make of what `was` and `is` to be, of which `written` are written.
    pub(super) fn changed(
        &self,
        sight: &Sight<'_>,
        (was, is): (Seen<'_>, Seen<'_>),
        written: &BTreeSet<PropertyId>,
    ) -> Result<Fate, Fault> {
        let fate = self.fate(sight, (Some(was), Some(is)), written)?;
        if let Fate::Other(record) = fate {
            let typed = sight.facts().typed(Some(was), is.keeping(&record))?;
            return Ok(Fate::Other(typed.unwrap_or(record)));
        }
        Ok(fate)
    }

    /// Whether a trigger has `owner` stay that is to go.
    pub(super) fn stays(&self, sight: &Sight<'_>, owner: Owner) -> Result<bool, Fault> {
        sight.keep(owner)?;
        // What is not known yet is asked for, and this is done again.
        let Some((_, now)) = sight.facts().shift(owner) else {
            return Ok(false);
        };
        let fate = self.fate(sight, (Some(now), None), &BTreeSet::new())?;
        Ok(matches!(fate, Fate::Left))
    }
}

/// What is done to the table of `rows` where something `was` there and `is` to be, of which
/// `written` are written, if that is anything.
fn event(
    rows: Rows,
    (was, is): Versions<'_>,
    written: &BTreeSet<PropertyId>,
) -> Option<TriggerEvent> {
    let is_one = |one: Option<Seen<'_>>| {
        one.is_some_and(|one| match (rows, one) {
            (Rows::Nodes(label), Seen::Node(labels, _)) => labels.contains(&label),
            (Rows::Edges(label), Seen::Edge(of, _)) => label == of,
            (Rows::Nodes(_), Seen::Edge(..)) | (Rows::Edges(_), Seen::Node(..)) => false,
        })
    };
    match (is_one(was), is_one(is)) {
        (false, true) => Some(TriggerEvent::Insert),
        (true, true) if !written.is_empty() => Some(TriggerEvent::Update),
        (true, false) => Some(TriggerEvent::Delete),
        (true, true) | (false, false) => None,
    }
}

/// What is known by these names.
pub(crate) type Fields = BTreeMap<String, Value>;

/// What `says`, which is one expression of the fields that it `reads`, comes to for each of
/// `records`, by what the query that `facts` are for was given. A field that one lacks is NULL.
pub(crate) fn reckoned<'r>(
    facts: &Facts,
    (says, reads): (&ast::Expr, &BTreeSet<String>),
    records: impl Iterator<Item = &'r Fields>,
) -> Result<Vec<Value>, Fault> {
    let names = reads.iter().map(String::as_str);
    let (says, slots) =
        lower::reaction(says, names, facts.all_given()).map_err(|_| Fault::NotKept)?;
    let sight = Sight::new(facts);
    let values = records.map(|record| {
        let fields = reads.iter().zip(&slots);
        let fields = fields.map(|(name, slot)| {
            let field = record.get(name).cloned();
            (*slot, field.unwrap_or(Value::Null))
        });
        sight.eval(&says, &Row::of(fields.collect::<Vec<_>>()))
    });
    values.collect()
}

/// What `record` has under `property`; NULL where there is none of that.
pub(crate) fn value_of(record: Option<&Record>, property: PropertyId) -> Result<Value, Fault> {
    let value = record.and_then(|record| record.get(property));
    Ok(value.map_or(Ok(Value::Null), Value::from_binary_bytes)?)
}

/// `record`, which has what `says` of the columns that `does` knows.
fn having(record: &Record, does: &Does, says: &[(String, Value)]) -> Result<Record, Fault> {
    let held = record.iter();
    let held = held.map(|(property, value)| (property, Some(value.to_vec())));
    let mut all: Assigned = held.collect();
    for (name, value) in says {
        if let Some(column) = does.column(name) {
            let _before = all.insert(column, kept(value)?);
        }
    }
    recorded(all)
}

impl Reckons for Reckoner {
    type Error = Fault;

    fn value(&self, clause: &Clause, record: &Record) -> Result<Value, Fault> {
        let lowered = self.lowered(clause)?;
        let (says, reads) = &*lowered;
        let values = reads.iter().map(|(property, slot)| {
            let value = record.get(*property);
            let value = value.map_or(Ok(Value::Null), Value::from_binary_bytes);
            Ok::<_, Fault>((*slot, value?))
        });
        let row = Row::of(values.collect::<Result<Vec<_>, _>>()?);
        Sight::new(&self.facts).eval(says, &row)
    }
}
