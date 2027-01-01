//! The functions that look something up in what there is.

mod may;
mod named;

use std::collections::BTreeMap;

use leaph_gql::postgres::CatalogFunction;
use leaph_gql_eval::scalar::ExprEvaluationError;
use leaph_sql::catalog::SystemTable;
use oleaph_gql::{Catalog, Lore, Missed, Sheet, Untold, Value};

use self::may::may;
use self::named::{Asked, typed};
use crate::cell::Cell as _;
use crate::object::Oid;
use crate::rows::{self, UTF8};
use crate::said::{Naming, quoted};
use crate::schema::relation::{Relation, Shape};
use crate::schema::roles::{Roles, Standing};
use crate::schema::sequence::Sequence;
use crate::schema::{Routine, Schema};
use crate::session::Session;

/// What the tables of the system tell to one who asks.
#[derive(Debug, Clone, PartialEq)]
pub struct Told {
    schema: Schema,
    roles: Roles,
    session: Session,
}

/// An argument of a kind that a function does not take.
const INVALID: Untold = Untold::Value(ExprEvaluationError::InvalidValue);

/// `value` as a whole number.
fn integer(value: &Value) -> Result<i64, Untold> {
    if let Value::Uint32(number) = *value {
        return Ok(number.into());
    }
    let number = value.as_i128().ok_or(INVALID)?;
    i64::try_from(number).map_err(|_| INVALID)
}

/// `value` as what an object is known by, which clients also write as a text.
fn object(value: &Value) -> Result<Oid, Untold> {
    if let Value::Text(text) = value {
        return text.trim().parse().map(Oid::new).map_err(|_| INVALID);
    }
    let number = u32::try_from(integer(value)?).map_err(|_| INVALID)?;
    Ok(Oid::new(number))
}

/// `relation` of `schema` as a statement needs it, with its schema where names
/// are not looked for.
fn spoken(relation: &Relation, schema: &Schema) -> String {
    let is_found = |found: &Relation| found.id() == relation.id();
    if schema.named(None, relation.name()).is_some_and(is_found) {
        quoted(relation.name())
    } else {
        relation.placed().whole()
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
    /// What `catalog` has to tell, to one of `standing` of whom `parameters`
    /// tell: whoever is [`USER`](oleaph_gql::USER), what `leaph_sql::Setting` names,
    /// [`SETTINGS`](crate::SETTINGS) and [`ACTIVITY`](crate::ACTIVITY).
    #[must_use]
    pub fn new(
        catalog: &Catalog,
        parameters: &BTreeMap<String, Value>,
        standing: &Standing,
    ) -> Self {
        let roles = Roles::of(standing, parameters);
        let session = Session::of(parameters);
        Self {
            schema: Schema::of(catalog, &session.path(), (standing, &roles)),
            roles,
            session,
        }
    }

    /// What is asked for that `value` names; `None` when there is none.
    fn find(&self, asked: Asked, value: &Value) -> Result<Option<Oid>, Untold> {
        asked.find(value, &self.schema, self.session.database())
    }

    /// The same, where there has to be one.
    fn named(&self, asked: Asked, value: &Value) -> Result<Oid, Untold> {
        let found = self.find(asked, value)?;
        found.ok_or_else(|| Untold::Missing(asked.missed(), named::bare(value)))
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
            return Some(index.definition(relation.name(), naming, self.schema.searched()));
        }
        let nth = usize::try_from(nth).ok()?.checked_sub(1)?;
        // PostgreSQL has no column be one of no name.
        Some(index.column(nth).unwrap_or_default())
    }

    /// The query of the view that `of` names, or is the number of.
    fn view(&self, of: &Value) -> Result<Option<String>, Untold> {
        let id = self.find(Asked::Relation, of)?;
        let relation = id.and_then(|id| self.schema.relation(id));
        Ok(relation.and_then(|relation| relation.view()?.definition()))
    }

    /// The rule known by `id` as a statement makes it: a view has the only one.
    fn rule(&self, id: Oid, naming: Naming) -> Option<String> {
        let relation = self.schema.relation(id)?;
        let view = relation.view()?;
        let name = self.schema.searched().worded(relation.placed(), naming);
        let query = view.definition()?;
        Some(format!(
            "CREATE RULE \"_RETURN\" AS\n    ON SELECT TO {name} DO INSTEAD {query}"
        ))
    }

    /// The sequence that numbers `column` of the table that is `of`.
    fn sequence(&self, of: &Value, column: &str) -> Result<Option<String>, Untold> {
        let id = self.named(Asked::Relation, of)?;
        let missed = || Untold::Missing(Missed::Relation, of.to_string());
        let table = self.schema.relation(id).ok_or_else(missed)?;
        let mut columns = table.columns().iter();
        let Some(column) = columns.find(|known| known.name() == column) else {
            return Ok(None);
        };
        let numbered = (id, column.number());
        let is_of = |shape: &Shape| matches!(shape, Shape::Sequence(sequence) if Sequence::of(sequence) == Some(numbered));
        let mut relations = self.schema.declared().iter();
        let found = relations.find(|relation| is_of(relation.shape()));
        Ok(found.map(|found| found.placed().whole()))
    }

    /// Whether what is known by `id` needs no schema with its name.
    fn is_visible(&self, id: Oid) -> bool {
        let searched = self.schema.searched();
        let types = self.schema.types();
        let mut types = types.flat_map(|(one, many)| std::iter::once(one).chain(many));
        if let Some(typed) = types.find(|typed| typed.oid() == id) {
            return searched.homes().any(|home| home == typed.home());
        }
        let mut routines = self.schema.routines().iter();
        if let Some(routine) = routines.find(|one| one.id() == id) {
            return self.is_found(routine);
        }
        let relation = self.schema.relation(id);
        // What else there is, is all in `pg_catalog`.
        relation.is_none_or(|relation| {
            let found = self.schema.named(None, relation.name());
            found.is_some_and(|found| found.id() == id)
        })
    }

    /// Whether `routine` is the first of those that are called so and take the same.
    fn is_found(&self, routine: &Routine) -> bool {
        let routines = self.schema.routines();
        let first = self.schema.searched().homes().find(|home| {
            let mut all = routines.iter();
            all.any(|one| one.is_called_as(routine, home))
        });
        first.is_some_and(|home| routine.is_called_as(routine, home))
    }

    /// The function known by `id`.
    fn routine(&self, id: &Value) -> Result<Option<&Routine>, Untold> {
        let id = object(id)?;
        let mut routines = self.schema.routines().iter();
        Ok(routines.find(|one| one.id() == id))
    }

    /// The name of the role that `id` is of.
    fn role(&self, id: &Value) -> Result<String, Untold> {
        let id = object(id)?;
        let name = self.roles.known(id);
        Ok(name.map_or_else(|| format!("unknown (OID={})", id.get()), str::to_owned))
    }

    /// What `name` is set to.
    fn setting(&self, name: &str, others: &[Value]) -> Result<Value, Untold> {
        match self.session.setting(name) {
            Some(value) => Ok(value.cell()),
            None if others == [Value::Bool(true)] => Ok(Value::Null),
            None => Err(Untold::Missing(Missed::Setting, name.to_owned())),
        }
    }

    /// What is said of the column of this number, or 0, of what `of` is known
    /// by, in the table of the system called `among` if there is one.
    fn comment(&self, of: &Value, column: i64, among: Option<&str>) -> Result<Value, Untold> {
        let on = (object(of)?, column);
        let mut comments = self.schema.comments().iter();
        Ok(comments.find_map(|comment| comment.says(on, among)).cell())
    }

    /// What `function` says of the definition of something.
    fn defined(&self, function: CatalogFunction, arguments: &[Value]) -> Result<Value, Untold> {
        match (function, arguments) {
            // It is kept as it is shown.
            (CatalogFunction::Expression, [expression, ..]) => Ok(expression.clone()),
            (CatalogFunction::ConstraintDefinition, [id, others @ ..]) => {
                let id = object(id)?;
                let mut constraints = self.schema.constraints().iter();
                let found = constraints.find(|constraint| constraint.id() == id);
                let (naming, searched) = (naming(others), self.schema.searched());
                let said = found.map(|constraint| constraint.definition(naming, searched));
                Ok(said.cell())
            }
            (CatalogFunction::IndexDefinition, [id]) => {
                Ok(self.index(object(id)?, 0, Naming::Whole).cell())
            }
            (CatalogFunction::IndexDefinition, [id, nth, others @ ..]) => Ok(self
                .index(object(id)?, integer(nth)?, naming(others))
                .cell()),
            (CatalogFunction::ViewDefinition, [view, ..]) => Ok(self.view(view)?.cell()),
            (CatalogFunction::RuleDefinition, [rule, others @ ..]) => {
                Ok(self.rule(object(rule)?, naming(others)).cell())
            }
            (CatalogFunction::TriggerDefinition, [id, others @ ..]) => {
                let id = object(id)?;
                let mut triggers = self.schema.triggers().iter();
                let found = triggers.find(|trigger| trigger.id() == id);
                let (naming, searched) = (naming(others), self.schema.searched());
                let said = found.map(|trigger| trigger.definition(naming, searched));
                Ok(said.cell())
            }
            (CatalogFunction::SerialSequence, [table, Value::Text(column)]) => {
                Ok(self.sequence(table, column)?.cell())
            }
            (CatalogFunction::FunctionDefinition, [id]) => {
                Ok(self.routine(id)?.map(Routine::definition).cell())
            }
            (CatalogFunction::FunctionResult, [id]) => {
                Ok(self.routine(id)?.map(Routine::result).cell())
            }
            (CatalogFunction::FunctionArguments, [id]) => {
                let routine = self.routine(id)?;
                Ok(routine.map(Routine::arguments).cell())
            }
            (CatalogFunction::FunctionIdentity, [id]) => {
                Ok(self.routine(id)?.map(Routine::identity).cell())
            }
            (CatalogFunction::ObjectDescription, [id]) => self.comment(id, 0, None),
            (CatalogFunction::ObjectDescription, [id, Value::Text(among)]) => {
                self.comment(id, 0, Some(among))
            }
            (CatalogFunction::ColumnDescription, [table, column]) if *column != Value::Null => {
                self.comment(table, integer(column)?, Some("pg_class"))
            }
            // Also of what a table is a part of: there is no such, and a list
            // that is NULL has no rows.
            _ => Ok(Value::Null),
        }
    }

    /// What `function` says of anything else.
    fn other(&self, function: CatalogFunction, arguments: &[Value]) -> Result<Value, Untold> {
        match (function, arguments) {
            (CatalogFunction::RoleName, [id]) => Ok(self.role(id)?.cell()),
            (CatalogFunction::DefaultPrivileges, [Value::Text(kind), owner]) => {
                if *owner == Value::Null {
                    return Ok(Value::Null);
                }
                first_privileges(kind, &self.role(owner)?).ok_or(INVALID)
            }
            (CatalogFunction::IsVisible, [id]) => Ok(self.is_visible(object(id)?).cell()),
            (CatalogFunction::HasPrivilege, _) => {
                let place = (&self.schema, self.session.database());
                Ok(may(&self.roles, place, arguments)?.cell())
            }
            (CatalogFunction::EncodingName, [encoding]) => {
                let is_utf8 = integer(encoding)? == i64::from(UTF8);
                Ok(if is_utf8 { "UTF8" } else { "" }.cell())
            }
            (CatalogFunction::EncodingNumber, [Value::Text(name)]) => {
                let is_utf8 = ["utf8", "utf-8", "unicode"].contains(&&*name.to_lowercase());
                Ok(if is_utf8 { UTF8 } else { -1 }.cell())
            }
            // None has a directory of its own.
            (CatalogFunction::TablespaceLocation, [_]) => Ok("".cell()),
            (CatalogFunction::PrettySize, [bytes]) => Ok(size(integer(bytes)?).cell()),
            (CatalogFunction::IsPublishable, [id]) => {
                let relation = self.schema.relation(self.named(Asked::Relation, id)?);
                let is_table = relation.is_some_and(|relation| {
                    relation.home().is_open() && matches!(relation.shape(), Shape::Table(..))
                });
                Ok(is_table.cell())
            }
            (CatalogFunction::Setting, [Value::Text(name), others @ ..]) => {
                self.setting(name, others)
            }
            (CatalogFunction::SetSetting, [_, value, ..]) => Ok(value.clone()),
            _ => self.defined(function, arguments),
        }
    }
}

/// What may be done with an object of `kind` that belongs to `owner` before
/// anyone says so, if there are such: by all, and by its owner.
fn first_privileges(kind: &str, owner: &str) -> Option<Value> {
    let (all, own) = match kind {
        "c" => ("", ""),
        "r" => ("", "arwdDxt"),
        "s" => ("", "rwU"),
        "d" => ("Tc", "CTc"),
        "f" => ("X", "X"),
        "l" | "T" => ("U", "U"),
        "L" => ("", "rw"),
        "n" => ("", "UC"),
        "t" => ("", "C"),
        "F" | "S" => ("", "U"),
        "p" => ("", "sA"),
        _ => return None,
    };
    let owner = quoted(owner);
    let granted = [("", all), (&*owner, own)].into_iter();
    let granted = granted.filter(|(_, may)| !may.is_empty());
    let granted = granted.map(|(who, may)| Value::Text(format!("{who}={may}/{owner}")));
    Some(Value::List(granted.collect()))
}

/// How a definition is worded, of which `pretty` says whether it is for people.
fn naming(pretty: &[Value]) -> Naming {
    match pretty {
        [Value::Bool(true)] => Naming::Short,
        _ => Naming::Whole,
    }
}

impl Lore for Told {
    fn rows(&self, table: &SystemTable) -> Sheet {
        rows::rows(table, &self.schema, (&self.roles, &self.session))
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
            CatalogFunction::ClassNamed => self.named(Asked::Relation, first).map(Oid::cell),
            CatalogFunction::TypeNamed => self.named(Asked::Type, first).map(Oid::cell),
            CatalogFunction::NamespaceNamed => self.named(Asked::Schema, first).map(Oid::cell),
            CatalogFunction::FunctionNamed => self.named(Asked::Function, first).map(Oid::cell),
            CatalogFunction::FindClass => Ok(self.find(Asked::Relation, first)?.cell()),
            CatalogFunction::FindType => Ok(self.find(Asked::Type, first)?.cell()),
            CatalogFunction::SignatureNamed => self.named(Asked::Signature, first).map(Oid::cell),
            // Here it is not said that several are called so, nor what is no signature.
            CatalogFunction::FindFunction => {
                Ok(self.find(Asked::Function, first).ok().flatten().cell())
            }
            CatalogFunction::FindSignature => {
                Ok(self.find(Asked::Signature, first).ok().flatten().cell())
            }
            CatalogFunction::SignatureName => self.name(Asked::Signature, first),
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
