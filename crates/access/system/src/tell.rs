//! The functions that look something up in what there is.

mod named;

use std::collections::BTreeMap;

use leaph_gql::postgres::CatalogFunction;
use leaph_gql_eval::scalar::ExprEvaluationError;
use leaph_sql::catalog::SystemTable;
use oleaph_gql::{Catalog, Lore, Missed, Sheet, Untold, Value};

use self::named::{Asked, typed};
use crate::cell::Cell as _;
use crate::object::Oid;
use crate::rows::{self, OWNER, UTF8};
use crate::said::quoted;
use crate::schema::constraint::Constraint;
use crate::schema::index::Naming;
use crate::schema::relation::{Relation, Shape};
use crate::schema::sequence::Sequence;
use crate::schema::{Home, Schema};
use crate::session::Session;

/// What the tables of the system tell to one who asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Told {
    schema: Schema,
    session: Session,
}

/// An argument of a kind that a function does not take.
const INVALID: Untold = Untold::Value(ExprEvaluationError::InvalidValue);

/// `value` as a whole number.
fn integer(value: &Value) -> Result<i64, Untold> {
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "nothing else is the number of an object"
    )]
    match *value {
        Value::Int8(number) => Ok(number.into()),
        Value::Int16(number) => Ok(number.into()),
        Value::Int32(number) => Ok(number.into()),
        Value::Int64(number) => Ok(number),
        Value::Uint32(number) => Ok(number.into()),
        _ => Err(INVALID),
    }
}

/// `value` as what an object is known by.
fn object(value: &Value) -> Result<Oid, Untold> {
    let number = u32::try_from(integer(value)?).map_err(|_| INVALID)?;
    Ok(Oid::new(number))
}

/// `relation` as a statement needs it, with its schema where names are not
/// looked for.
fn spoken(relation: &Relation) -> String {
    let name = quoted(relation.name());
    match relation.home() {
        Home::Public | Home::System => name,
        home @ (Home::Information | Home::Toast) => format!("{}.{name}", home.name()),
    }
}

/// `bytes` in the largest unit that leaves some of it, as `PostgreSQL` says
/// it.
fn size(bytes: i64) -> String {
    const UNITS: [&str; 6] = ["bytes", "kB", "MB", "GB", "TB", "PB"];
    /// From where on the next unit is taken.
    const MOST: u64 = 10 * 1024;
    let sign = if bytes < 0 { "-" } else { "" };
    let mut units = UNITS.into_iter();
    let mut unit = units.next().unwrap_or_default();
    let mut left = bytes.unsigned_abs();
    // Twice the size, to round it by, once it is no longer in bytes.
    let mut most = MOST;
    let mut doubled = 0;
    for next in units {
        if left < most {
            break;
        }
        left = if doubled == 0 { left >> 9 } else { left >> 10 };
        most = MOST * 2 - 1;
        doubled = 1;
        unit = next;
    }
    let whole = left.saturating_add(doubled) >> doubled;
    format!("{sign}{whole} {unit}")
}

impl Told {
    /// What `catalog` has to tell, to one of whom `parameters` tell: whoever
    /// is [`USER`](oleaph_gql::USER), what `leaph_sql::Setting` names, and
    /// [`SETTINGS`](crate::SETTINGS).
    #[must_use]
    pub fn new(catalog: &Catalog, parameters: &BTreeMap<String, Value>) -> Self {
        Self {
            schema: Schema::of(catalog),
            session: Session::of(parameters),
        }
    }

    /// What is asked for that `value` names; `None` when there is none.
    fn find(&self, asked: Asked, value: &Value) -> Result<Option<Oid>, Untold> {
        if let Value::Text(text) = value {
            Ok(asked.named(text, &self.schema, self.session.database()))
        } else {
            object(value).map(Some)
        }
    }

    /// The same, where there has to be one.
    fn named(&self, asked: Asked, value: &Value) -> Result<Value, Untold> {
        let found = self.find(asked, value)?;
        let found = found.ok_or_else(|| Untold::Missing(asked.missed(), value.to_string()));
        found.map(Oid::cell)
    }

    /// The name of what is asked for that `value` is the number of.
    fn name(&self, asked: Asked, value: &Value) -> Result<Value, Untold> {
        Ok(asked.name(object(value)?, &self.schema).cell())
    }

    /// The index known by `id` as a statement makes it, or the `nth` column
    /// of it alone.
    fn index(&self, id: Oid, nth: i64, naming: Naming) -> Option<String> {
        let relation = self.schema.relation(id)?;
        let Shape::Index(index) = relation.shape() else {
            return None;
        };
        if nth == 0 {
            return Some(index.definition(relation.name(), naming));
        }
        let nth = usize::try_from(nth).ok()?.checked_sub(1)?;
        // PostgreSQL has no column be one of no name.
        Some(index.column(nth).unwrap_or_default())
    }

    /// The sequence that numbers `column` of the table that is `of`.
    fn sequence(&self, of: &Value, column: &str) -> Result<Option<String>, Untold> {
        let missed = || Untold::Missing(Missed::Relation, of.to_string());
        let id = self.find(Asked::Relation, of)?.ok_or_else(missed)?;
        let table = self.schema.relation(id).ok_or_else(missed)?;
        let mut columns = table.columns().iter();
        let Some(column) = columns.find(|known| known.name() == column) else {
            return Ok(None);
        };
        let numbered = (id, column.number());
        let is_of = |shape: &Shape| matches!(shape, Shape::Sequence(sequence) if Sequence::of(sequence) == numbered);
        let mut relations = self.schema.declared().iter();
        let found = relations.find(|relation| is_of(relation.shape()));
        Ok(found.map(|found| format!("{}.{}", found.home().name(), quoted(found.name()))))
    }

    /// Whether what is known by `id` needs no schema with its name.
    fn is_visible(&self, id: Oid) -> bool {
        let relation = self.schema.relation(id);
        // What else there is, is all in `pg_catalog`.
        relation.is_none_or(|relation| matches!(relation.home(), Home::Public | Home::System))
    }

    /// What `name` is set to.
    fn setting(&self, name: &str, others: &[Value]) -> Result<Value, Untold> {
        match self.session.setting(name) {
            Some(value) => Ok(value.cell()),
            None if others == [Value::Bool(true)] => Ok(Value::Null),
            None => Err(Untold::Missing(Missed::Setting, name.to_owned())),
        }
    }

    /// What `function` says of the definition of something.
    fn defined(&self, function: CatalogFunction, arguments: &[Value]) -> Result<Value, Untold> {
        match (function, arguments) {
            // It is kept as it is shown.
            (CatalogFunction::Expression, [expression, ..]) => Ok(expression.clone()),
            (CatalogFunction::ConstraintDefinition, [id, ..]) => {
                let id = object(id)?;
                let mut constraints = self.schema.constraints().iter();
                let found = constraints.find(|constraint| constraint.id() == id);
                Ok(found.map(Constraint::definition).cell())
            }
            (CatalogFunction::IndexDefinition, [id]) => {
                Ok(self.index(object(id)?, 0, Naming::Whole).cell())
            }
            (CatalogFunction::IndexDefinition, [id, nth, others @ ..]) => {
                let naming = match others {
                    [Value::Bool(true)] => Naming::Short,
                    _ => Naming::Whole,
                };
                Ok(self.index(object(id)?, integer(nth)?, naming).cell())
            }
            (CatalogFunction::SerialSequence, [table, Value::Text(column)]) => {
                Ok(self.sequence(table, column)?.cell())
            }
            _ => Ok(Value::Null),
        }
    }

    /// What `function` says of anything else.
    fn other(&self, function: CatalogFunction, arguments: &[Value]) -> Result<Value, Untold> {
        match (function, arguments) {
            (CatalogFunction::RoleName, [id]) => Ok(if object(id)? == OWNER {
                self.session.user().cell()
            } else {
                format!("unknown (OID={})", object(id)?.get()).cell()
            }),
            (CatalogFunction::IsVisible, [id]) => Ok(self.is_visible(object(id)?).cell()),
            // All that there is belongs to whoever asks.
            (CatalogFunction::HasPrivilege, _) => Ok(true.cell()),
            (CatalogFunction::EncodingName, [encoding]) => {
                let is_utf8 = integer(encoding)? == i64::from(UTF8);
                Ok(if is_utf8 { "UTF8" } else { "" }.cell())
            }
            (CatalogFunction::PrettySize, [bytes]) => Ok(size(integer(bytes)?).cell()),
            (CatalogFunction::IsPublishable, [id]) => {
                let relation = self.schema.relation(object(id)?);
                let is_table = relation.is_some_and(|relation| {
                    relation.home() == Home::Public && matches!(relation.shape(), Shape::Table(..))
                });
                Ok(is_table.cell())
            }
            (CatalogFunction::PartitionAncestors, _) => Ok(Value::List(Vec::new())),
            (CatalogFunction::Setting, [Value::Text(name), others @ ..]) => {
                self.setting(name, others)
            }
            (CatalogFunction::SetSetting, [_, value, ..]) => Ok(value.clone()),
            _ => self.defined(function, arguments),
        }
    }
}

impl Lore for Told {
    fn rows(&self, table: &SystemTable) -> Sheet {
        rows::rows(table, &self.schema, &self.session)
    }

    fn tell(&self, function: CatalogFunction, arguments: &[Value]) -> Result<Value, Untold> {
        let first = arguments.first().ok_or(INVALID)?;
        if *first == Value::Null {
            return Ok(Value::Null);
        }
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "the others neither look for a name nor for what has one"
        )]
        match function {
            CatalogFunction::ClassNamed => self.named(Asked::Relation, first),
            CatalogFunction::TypeNamed => self.named(Asked::Type, first),
            CatalogFunction::NamespaceNamed => self.named(Asked::Schema, first),
            CatalogFunction::FunctionNamed => self.named(Asked::Function, first),
            CatalogFunction::FindClass => Ok(self.find(Asked::Relation, first)?.cell()),
            CatalogFunction::FindType => Ok(self.find(Asked::Type, first)?.cell()),
            CatalogFunction::ClassName => self.name(Asked::Relation, first),
            CatalogFunction::TypeName => self.name(Asked::Type, first),
            CatalogFunction::NamespaceName => self.name(Asked::Schema, first),
            CatalogFunction::FunctionName => self.name(Asked::Function, first),
            CatalogFunction::FormatType => {
                let modifier = arguments.get(1).filter(|value| **value != Value::Null);
                let modifier = modifier.map(integer).transpose()?;
                let modifier = modifier.and_then(|modifier| i32::try_from(modifier).ok());
                let name = typed(object(first)?, modifier, &self.schema);
                Ok(name.unwrap_or_else(|| "???".to_owned()).cell())
            }
            _ => self.other(function, arguments),
        }
    }
}
