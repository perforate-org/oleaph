//! What the clauses of a catalog come to for a row.

use std::cell::RefCell;
use std::rc::Rc;

use leaph_gql::Value;
use oleaph_data::{PropertyId, Record};

use crate::catalog::index::part::Reckons;
use crate::catalog::source::Clause;
use crate::plan::Slot;
use crate::plan::expr::Expr;
use crate::plan::lower;
use crate::row::Row;
use crate::run::eval::Sight;
use crate::run::facts::Facts;
use crate::run::fault::Fault;

/// A clause as rows are held against it: each column is in the place beside its
/// property.
type Lowered = Rc<(Expr, Vec<(PropertyId, Slot)>)>;

/// Whoever works out what clauses come to, each of which is made out once.
#[derive(Debug, Default)]
pub(crate) struct Reckoner {
    /// Nothing: a clause says all there is to know of but the row.
    facts: Facts,
    lowered: RefCell<Vec<(Clause, Lowered)>>,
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
