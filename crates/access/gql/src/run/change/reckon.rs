//! What the clauses of a catalog come to for a row.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::Arc;

use leaph_gql::Value;
use leaph_sql::schema::{TriggerEvent, Version};
use oleaph_data::{PropertyId, Record};

use super::{Assigned, kept, recorded};
use crate::catalog::index::entry::Seen;
use crate::catalog::index::part::Reckons;
use crate::catalog::source::Clause;
use crate::catalog::table::Rows;
use crate::catalog::table::constraint::trigger::reactions::Does;
use crate::plan::Slot;
use crate::plan::expr::Expr;
use crate::plan::lower;
use crate::row::Row;
use crate::row::element::Owner;
use crate::run::eval::Sight;
use crate::run::facts::Facts;
use crate::run::fault::Fault;

/// A clause as rows are held against it: each column is in the place beside its
/// property.
type Lowered = Rc<(Expr, Vec<(PropertyId, Slot)>)>;

/// What a trigger does, with the place of each column that it reads, and of which
/// version of the row that is.
type Reacting = Rc<(Expr, Vec<(Version, PropertyId, Slot)>)>;

/// What the triggers of its tables make of a row that something is to be done to.
enum Fate {
    /// It is as it was to be.
    Same,
    /// It is this.
    Other(Record),
    /// Nothing is done to it.
    Left,
}

/// Something new, as its tables have it.
pub(super) struct Added {
    /// What it was to keep before the triggers saw it.
    pub asked: Record,
    /// What it keeps, where that is something else.
    pub kept: Option<Record>,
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
        (was, is): (Option<Seen<'_>>, Option<Seen<'_>>),
        written: &BTreeSet<PropertyId>,
    ) -> Result<Fate, Fault> {
        let facts = sight.facts();
        let mut other = None;
        for (rows, all) in facts.reactions().iter() {
            let Some(event) = event(rows, (was, is), written) else {
                continue;
            };
            for reaction in all {
                if !reaction.is_for(event, |column| written.contains(&column)) {
                    continue;
                }
                let does = reaction.does();
                let does = does.map_err(|why| Fault::Misfired(why.clone()))?;
                let lowered = self.reacting(does, facts)?;
                let (says, reads) = &*lowered;
                let now = other.as_ref().or_else(|| is.map(Seen::record));
                let values = reads.iter().map(|(version, property, slot)| {
                    let record = match version {
                        Version::Old => was.map(Seen::record),
                        Version::New => now,
                    };
                    let value = record.and_then(|record| record.get(*property));
                    let value = value.map_or(Ok(Value::Null), Value::from_binary_bytes);
                    Ok::<_, Fault>((*slot, value?))
                });
                let row = Row::of(values.collect::<Result<Vec<_>, _>>()?);
                let Value::Record(says) = sight.eval(says, &row)? else {
                    return Ok(Fate::Left);
                };
                if let Some(now) = now.filter(|_| !says.is_empty()) {
                    other = Some(having(now, does, &says)?);
                }
            }
        }
        Ok(other.map_or(Fate::Same, Fate::Other))
    }

    /// What is added where `seen` is asked for, once its tables and their triggers had their
    /// say; `None` when a trigger leaves it out.
    pub(super) fn added(&self, sight: &Sight<'_>, seen: Seen<'_>) -> Result<Option<Added>, Fault> {
        let facts = sight.facts();
        let typed = facts.typed(None, seen)?;
        let asked = typed.unwrap_or_else(|| seen.record().clone());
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

    /// What the triggers make of what `was` and `is` to be, of which `written` are written:
    /// what it keeps then, if that is something else, or `None` when it is left as it was.
    pub(super) fn changed(
        &self,
        sight: &Sight<'_>,
        (was, is): (Seen<'_>, Seen<'_>),
        written: &BTreeSet<PropertyId>,
    ) -> Result<Option<Option<Record>>, Fault> {
        Ok(match self.fate(sight, (Some(was), Some(is)), written)? {
            Fate::Left => None,
            Fate::Same => Some(None),
            Fate::Other(record) => {
                let typed = sight.facts().typed(Some(was), is.keeping(&record))?;
                Some(Some(typed.unwrap_or(record)))
            }
        })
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
    (was, is): (Option<Seen<'_>>, Option<Seen<'_>>),
    written: &BTreeSet<PropertyId>,
) -> Option<TriggerEvent> {
    let [was, is] = [was, is].map(|one| {
        one.is_some_and(|one| match (rows, one) {
            (Rows::Nodes(label), Seen::Node(labels, _)) => labels.contains(&label),
            (Rows::Edges(label), Seen::Edge(of, _)) => label == of,
            (Rows::Nodes(_), Seen::Edge(..)) | (Rows::Edges(_), Seen::Node(..)) => false,
        })
    });
    match (was, is) {
        (false, true) => Some(TriggerEvent::Insert),
        (true, true) if !written.is_empty() => Some(TriggerEvent::Update),
        (true, false) => Some(TriggerEvent::Delete),
        (true, true) | (false, false) => None,
    }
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
