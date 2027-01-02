//! What there is to say of what a statement declares or takes away, in the words of
//! `PostgreSQL`: some programs go by them.

use oleaph_gql::{Fallout, Name, Remark, Sort, Taken, Target, Thing, Undeclared};
use oleaph_query::Unchanged;

use super::Refusal;

/// The letter of the field that says more.
const DETAIL: u8 = b'D';
/// The letter of the field that says what to do about it.
const HINT: u8 = b'H';

/// Something in words, with what else there is to say of it, each by the letter of its
/// field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Told {
    pub said: String,
    pub fields: Vec<(u8, String)>,
}

impl Told {
    const fn new(said: String) -> Self {
        Self {
            said,
            fields: Vec::new(),
        }
    }

    fn with(mut self, letter: u8, said: impl Into<String>) -> Self {
        self.fields.push((letter, said.into()));
        self
    }

    /// Why something stays as it is; `None` where `PostgreSQL` has no words of its own for
    /// that.
    pub(super) fn unchanged(unchanged: &Unchanged) -> Option<Self> {
        let (why, fallout) = (unchanged.why(), unchanged.fallout());
        if let (Undeclared::Kept(table), Taken::One(index)) = (why, fallout.of()) {
            return Some(kept(index, table));
        }
        if !is_needed(why) {
            return found(why, unchanged.target());
        }
        if let (Undeclared::Numbering(_), Taken::One(sequence), [need]) =
            (why, fallout.of(), fallout.needs())
            && let Thing::Column(..) = need.what()
        {
            return Some(required(sequence, need.what()));
        }
        let first = fallout.needs().first()?;
        let of = match fallout.of() {
            Taken::Rows => {
                let (what, on) = (first.what().own(), first.on().own());
                let hint = format!(
                    "Truncate table \"{what}\" at the same time, or use TRUNCATE ... CASCADE."
                );
                let said = "cannot truncate a table referenced in a foreign key constraint";
                let told = Self::new(said.to_owned());
                let told = told.with(DETAIL, format!("Table \"{what}\" references \"{on}\"."));
                return Some(told.with(HINT, hint));
            }
            Taken::One(thing) => {
                format!("cannot drop {thing} because other objects depend on it")
            }
            Taken::Several => {
                "cannot drop desired object(s) because other objects depend on them".to_owned()
            }
        };
        let needs = fallout.needs().iter();
        let needs = needs.map(|need| format!("{} depends on {}", need.what(), need.on()));
        let hint = "Use DROP ... CASCADE to drop the dependent objects too.";
        let told = Self::new(of).with(DETAIL, lines(needs));
        Some(told.with(HINT, hint))
    }
}

/// What there is to say of what a statement did, by `remark`.
pub(super) fn remarked(remark: &Remark) -> Vec<Refusal> {
    match remark {
        Remark::Skipped(Undeclared::Uncallable(name), _) => {
            let own = name.halves().1;
            let said = format!("function {own}() {MISSING}, skipping");
            vec![Refusal::notice(said)]
        }
        Remark::Skipped(why, target) => {
            let told = found(why, target).map_or_else(|| why.to_string(), |told| told.said);
            let told = if matches!(why, Undeclared::NoTrigger(..)) {
                // What is refused says it of a table.
                told.replace(" for table ", " for relation ")
            } else {
                told
            };
            vec![Refusal::notice(format!("{told}, skipping"))]
        }
        Remark::Fell(fallout) => fell(fallout),
        _ => Vec::new(),
    }
}

/// What there is to say of what fell with what a statement took away.
fn fell(fallout: &Fallout) -> Vec<Refusal> {
    let needs = fallout.needs();
    if *fallout.of() == Taken::Rows {
        let emptied = needs.iter().map(|need| need.what().own());
        let emptied = emptied.map(|own| format!("truncate cascades to table \"{own}\""));
        return emptied.map(Refusal::notice).collect();
    }
    let each = needs.iter();
    let mut each = each.map(|need| format!("drop cascades to {}", need.what()));
    let said = if needs.len() == 1 {
        each.next().map(Told::new)
    } else {
        let said = format!("drop cascades to {} other objects", needs.len());
        Some(Told::new(said).with(DETAIL, lines(each)))
    };
    let told = said.map(|told| Refusal::notice(told.said).with(told.fields));
    told.into_iter().collect()
}

/// `each` in a line of its own.
fn lines(each: impl Iterator<Item = String>) -> String {
    each.collect::<Vec<_>>().join("\n")
}

/// Whether `why` is that something needs what is to go.
const fn is_needed(why: &Undeclared) -> bool {
    matches!(
        why,
        Undeclared::Referred(..)
            | Undeclared::Computing(_)
            | Undeclared::Numbering(_)
            | Undeclared::Viewed(_)
            | Undeclared::Needed(_)
            | Undeclared::Typed(..)
            | Undeclared::Confined(_)
            | Undeclared::Housing(..)
            | Undeclared::Speaking(_)
            | Undeclared::Calling(_)
            | Undeclared::Firing(..)
    )
}

/// That `index` stays, which sees to a key of `table`.
fn kept(index: &Thing, table: &Name) -> Told {
    let key = Thing::Constraint(index.name().clone(), table.clone());
    required(index, &key)
}

/// That `thing` stays, which is there for `whole` alone.
fn required(thing: &Thing, whole: &Thing) -> Told {
    let said = format!("cannot drop {thing} because {whole} requires it");
    Told::new(said).with(HINT, format!("You can drop {whole} instead."))
}

/// That something is there, or is not, where the names in the statement are of
/// `target`; `None` when `why` is something else.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "what the names are of matters to few, and most reasons have words of their own"
)]
fn found(why: &Undeclared, target: &Target) -> Option<Told> {
    let whole = |sort: &str, name: &Name, is: &str| {
        let name = if sort == "relation" && is != EXISTS {
            name.as_str()
        } else {
            name.halves().1
        };
        format!("{sort} \"{name}\" {is}")
    };
    let gone = |name| match target {
        Target::Gone(sort) => whole(&sort.to_string(), name, MISSING),
        _ => whole("relation", name, MISSING),
    };
    let part = |sort: &str, name: &Name, is: &str| match target {
        Target::Part(table) => {
            let table = table.halves().1;
            format!("{sort} \"{name}\" of relation \"{table}\" {is}")
        }
        _ => format!("{sort} \"{name}\" {is}"),
    };
    let said = match why {
        Undeclared::Exists(name)
        | Undeclared::SequenceExists(name)
        | Undeclared::ViewExists(name)
        | Undeclared::IndexExists(name) => whole("relation", name, EXISTS),
        Undeclared::Missing(name)
        | Undeclared::NoSequence(name)
        | Undeclared::NoView(name)
        | Undeclared::NoIndex(name) => gone(name),
        Undeclared::ColumnExists(name) => part("column", name, EXISTS),
        Undeclared::NoColumn(name) => part("column", name, MISSING),
        Undeclared::KeyExists(name) => {
            part("constraint", name, EXISTS).replace(" of relation ", " for relation ")
        }
        Undeclared::NoKey(name) => part("constraint", name, MISSING),
        Undeclared::TypeExists(name) => whole("type", name, EXISTS),
        Undeclared::NoType(name) => whole("type", name, MISSING),
        Undeclared::LabelExists(label) => format!("enum label \"{label}\" {EXISTS}"),
        Undeclared::NoLabel(label) => format!("\"{label}\" is not an existing enum label"),
        Undeclared::SchemaExists(name) => whole("schema", name, EXISTS),
        Undeclared::NoSchema(name) => whole("schema", name, MISSING),
        Undeclared::Unlike(name, wanted, sort) => {
            let own = name.halves().1;
            let told = Told::new(format!("\"{own}\" is not {}", wanted.one()));
            if *wanted == Sort::Domain || !matches!(target, Target::Gone(_)) {
                return Some(told);
            }
            let verb = sort.to_string().to_uppercase();
            let hint = format!("Use DROP {verb} to remove {}.", sort.one());
            return Some(told.with(HINT, hint));
        }
        Undeclared::FunctionExists(_)
        | Undeclared::NoFunction(_)
        | Undeclared::Uncallable(_)
        | Undeclared::TriggerExists(..)
        | Undeclared::NoTrigger(..) => why.to_string(),
        Undeclared::Several(_) => {
            let hint = "Specify the argument list to select the function unambiguously.";
            return Some(Told::new(why.to_string()).with(HINT, hint));
        }
        Undeclared::Returning(callee)
        | Undeclared::Taking(_, callee)
        | Undeclared::Omitting(callee) => {
            let hint = format!("Use DROP FUNCTION {callee} first.");
            return Some(Told::new(why.to_string()).with(HINT, hint));
        }
        Undeclared::Reforming(callee) => {
            let detail = "Row type defined by OUT parameters is different.";
            let hint = format!("Use DROP FUNCTION {callee} first.");
            let told = Told::new(why.to_string()).with(DETAIL, detail);
            return Some(told.with(HINT, hint));
        }
        _ => return None,
    };
    Some(Told::new(said))
}

const EXISTS: &str = "already exists";
const MISSING: &str = "does not exist";
