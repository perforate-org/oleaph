//! What the expressions of a plan are in words, as `PostgreSQL` writes its own.

use std::collections::BTreeMap;

use leaph_gql::Value;
use leaph_gql::ast::{
    AggregateFunc, ListQuantifier, StringPredicateKind, TruthValue, ValueType, WindowFunction,
};
use leaph_gql::json::JsonFunction;
use leaph_gql::postgres::PostgresFunction;
use leaph_sql::type_name;

use crate::catalog::Catalog;
use crate::catalog::name::Name;
use crate::plan::expr::{Expr, Fold, Function, Labels, Order, Turns};
use crate::plan::given::{NOW, USER};
use crate::plan::looking::Alike;
use crate::plan::window::Made;
use crate::plan::{Repeats, Slot};

/// The most letters that are told of what a place holds.
const MOST: usize = 160;

/// The most entries of a list that are told.
const MOST_OF_LIST: usize = 10;

/// What the places of the rows hold, in words, by the names of a catalog.
#[derive(Debug)]
pub(super) struct Wording<'c> {
    catalog: &'c Catalog,
    held: BTreeMap<Slot, String>,
}

impl<'c> Wording<'c> {
    /// That of rows that hold nothing.
    pub(super) const fn new(catalog: &'c Catalog) -> Self {
        Self {
            catalog,
            held: BTreeMap::new(),
        }
    }

    /// What names it goes by.
    pub(super) const fn catalog(&self) -> &'c Catalog {
        self.catalog
    }

    /// What each place holds now.
    pub(super) fn held(&self) -> BTreeMap<Slot, String> {
        self.held.clone()
    }

    /// The places hold again what they were `held` to.
    pub(super) fn hold_again(&mut self, held: BTreeMap<Slot, String>) {
        self.held = held;
    }

    /// `slot` holds what `words` tell from now on.
    pub(super) fn hold(&mut self, slot: Slot, words: String) {
        let _before = self.held.insert(slot, shortened(words));
    }

    /// What something is called in its schema that goes by `name` as a whole.
    pub(super) fn own(&self, name: &Name) -> String {
        self.catalog.parts(name).1.to_string()
    }

    /// A name that no place has yet: `wanted`, or that with a number.
    pub(super) fn apart(&self, wanted: &str) -> String {
        let is_free = |name: &String| self.held.values().all(|held| held != name);
        let numbered = (1..=self.held.len()).map(|number| format!("{wanted}_{number}"));
        let mut names = std::iter::once(wanted.to_owned()).chain(numbered);
        names.find(is_free).unwrap_or_else(|| wanted.to_owned())
    }

    /// What `slot` holds.
    pub(super) fn slot(&self, slot: Slot) -> String {
        let held = self.held.get(&slot);
        held.map_or_else(|| "?".to_owned(), Clone::clone)
    }

    /// All of `exprs`, one after another.
    fn list<'e>(&self, exprs: impl IntoIterator<Item = &'e Expr>) -> String {
        listed(exprs.into_iter().map(|expr| self.expr(expr)))
    }

    /// `expr`, which is within parentheses where it is of more than one word.
    pub(super) fn expr(&self, expr: &Expr) -> String {
        match expr {
            Expr::Constant(value) => constant(value),
            Expr::Given(name) => match &**name {
                USER => "SESSION_USER".to_owned(),
                NOW => "CURRENT_TIMESTAMP".to_owned(),
                name => format!("${name}"),
            },
            Expr::Bound(slot) => self.slot(*slot),
            Expr::Property(of, property) => {
                let name = if property.name.starts_with("__") {
                    "?column?"
                } else {
                    &property.name
                };
                format!("{}.{name}", self.expr(of))
            }
            Expr::Labeled(of, labels) => {
                format!("({} IS LABELED {})", self.expr(of), self.labels(labels))
            }
            Expr::Told(what, _, of) => {
                format!("{}({})", called(what), self.expr(of))
            }
            Expr::And(both) => self.between(&**both, "AND"),
            Expr::Or(either) => self.between(&**either, "OR"),
            Expr::Apply(function, args) => self.applied(*function, args),
            Expr::Cast(of, to) if is_checked(of, to) => self.expr(of),
            Expr::Cast(of, to) => {
                let to = type_name(to).unwrap_or_else(|| "?".to_owned());
                format!("({})::{to}", self.expr(of))
            }
            Expr::Local(_, of) => self.expr(of),
            Expr::Case(cases, last) => {
                let cases = cases.iter().map(|(when, then)| {
                    format!("WHEN {} THEN {}", self.expr(when), self.expr(then))
                });
                let cases: Vec<_> = cases.collect();
                format!("CASE {} ELSE {} END", cases.join(" "), self.expr(last))
            }
            Expr::Coalesce(all) => format!("COALESCE({})", self.list(all)),
            Expr::Record(fields) => {
                format!("ROW({})", self.list(fields.iter().map(|(_, value)| value)))
            }
            Expr::Let(slot, both) => {
                let [value, of] = &**both;
                self.with(*slot, self.expr(value)).expr(of)
            }
            Expr::Each(quantifier, slot, both) => {
                let [list, is_so] = &**both;
                if let Some(told) = self.compared((*quantifier, *slot), list, is_so) {
                    return told;
                }
                let is_so = self.with(*slot, "entry".to_owned()).expr(is_so);
                let (name, list) = (quantifier.name(), self.expr(list));
                format!("{name}(entry IN {list} WHERE {is_so})")
            }
            Expr::Every(slot, parts) => {
                let [list, is_so, made] = &**parts;
                let within = self.with(*slot, "entry".to_owned());
                let (is_so, made) = (within.expr(is_so), within.expr(made));
                format!("[entry IN {} WHERE {is_so} | {made}]", self.expr(list))
            }
            Expr::Reduced([before, slot], parts) => {
                let [first, list, next] = &**parts;
                let within = self.with(*before, "before".to_owned());
                let next = within.with(*slot, "entry".to_owned()).expr(next);
                let (first, list) = (self.expr(first), self.expr(list));
                format!("reduce(before = {first}, entry IN {list} | {next})")
            }
            Expr::Iterated(turns) => self.iterated(turns),
        }
    }

    /// What `turns` come to.
    fn iterated(&self, turns: &Turns) -> String {
        let mut within = Self {
            catalog: self.catalog,
            held: self.held.clone(),
        };
        for (slot, number) in turns.slots.iter().zip(1_usize..) {
            within.hold(*slot, format!("v{number}"));
        }
        let list = |exprs: &mut dyn Iterator<Item = &Expr>, by: &Self| {
            let told = exprs.map(|expr| by.expr(expr));
            told.collect::<Vec<_>>().join(", ")
        };
        let (first, goes_on) = (
            list(&mut turns.first.iter(), self),
            within.expr(&turns.goes_on),
        );
        let steps = [
            list(&mut turns.steps.iter().map(|step| &step.value), &within),
            list(&mut turns.next.iter(), &within),
        ];
        let steps: Vec<_> = steps.into_iter().filter(|told| !told.is_empty()).collect();
        let (steps, made) = (steps.join("; "), within.expr(&turns.made));
        format!("iterate({first} WHILE {goes_on} | {steps} | {made})")
    }

    /// The same, where `slot` holds what `words` tell.
    fn with(&self, slot: Slot, words: String) -> Self {
        let mut with = Self {
            catalog: self.catalog,
            held: self.held.clone(),
        };
        with.hold(slot, words);
        with
    }

    /// That something compares with `quantifier` of the entries of `list`, if `is_so`
    /// says that of the one in `slot`.
    fn compared(
        &self,
        (quantifier, slot): (ListQuantifier, Slot),
        list: &Expr,
        is_so: &Expr,
    ) -> Option<String> {
        let word = match quantifier {
            ListQuantifier::Any => "ANY",
            ListQuantifier::All => "ALL",
            ListQuantifier::None | ListQuantifier::Single => return None,
        };
        let Expr::Apply(function, sides) = is_so else {
            return None;
        };
        let Function::Compare(op) = function.in_gql() else {
            return None;
        };
        let [of, entry] = sides.as_slice() else {
            return None;
        };
        let told = || format!("({} {op} {word} ({}))", self.expr(of), self.expr(list));
        (*entry == Expr::Bound(slot)).then(told)
    }

    /// That `what` is one of `alike`.
    pub(super) fn alike(&self, what: &str, alike: &Alike) -> String {
        match alike {
            Alike::This(one) => format!("({what} = {})", self.expr(one)),
            Alike::Any(all) => format!("({what} IN ({}))", self.list(all)),
            Alike::In(list) => format!("({what} = ANY ({}))", self.expr(list)),
        }
    }

    /// Each of `exprs` with `word` between.
    fn between(&self, exprs: &[Expr], word: impl std::fmt::Display) -> String {
        let words: Vec<_> = exprs.iter().map(|expr| self.expr(expr)).collect();
        format!("({})", words.join(&format!(" {word} ")))
    }

    /// `function` of `args`.
    fn applied(&self, function: Function, args: &[Expr]) -> String {
        match (function.in_gql(), args) {
            (Function::Binary(op), args) => self.between(args, op),
            (Function::Compare(op) | Function::Meets(op), args) => self.between(args, op),
            (Function::Concat, args) => self.between(args, "||"),
            (Function::Xor, args) => self.between(args, "XOR"),
            (Function::Matches, args) => self.between(args, "="),
            (Function::Postgres(PostgresFunction::Distinct), args) => {
                self.between(args, "IS DISTINCT FROM")
            }
            (Function::IsLike(how), [of, like @ ..]) => {
                let like: Vec<_> = like.iter().map(|expr| self.expr(expr)).collect();
                let (of, like) = (self.expr(of), like.join(" ESCAPE "));
                format!("({of} {} {like})", likeness(how))
            }
            (Function::Postgres(PostgresFunction::Series), args) => {
                format!("generate_series({})", self.list(args))
            }
            // Entries are put into lists of one, so that NULL is kept.
            (Function::Postgres(PostgresFunction::Gathered), args) => self.list(args),
            (Function::Unary(op), [of]) => format!("({op} {})", self.expr(of)),
            (Function::Not, [Expr::Apply(Function::IsNull, of)]) => {
                format!("({} IS NOT NULL)", self.list(of))
            }
            (Function::Not, [of]) => format!("(NOT {})", self.expr(of)),
            (Function::IsNull, [of]) => format!("({} IS NULL)", self.expr(of)),
            (Function::IsTruth(truth), [of]) => {
                let truth = match truth {
                    TruthValue::True => "TRUE",
                    TruthValue::False => "FALSE",
                    TruthValue::Unknown => "UNKNOWN",
                };
                format!("({} IS {truth})", self.expr(of))
            }
            (Function::In, [of, list @ ..]) => {
                format!("({} IN ({}))", self.expr(of), self.list(list))
            }
            (Function::Shown(shown), all) => format!("{}({})", shown.name(), self.list(all)),
            (Function::Made(made), all) => format!("{}({})", made.name(), self.list(all)),
            (Function::Between(_), all) => format!("DURATION_BETWEEN({})", self.list(all)),
            (Function::Cypher(function), all) => {
                format!("{}({})", function.name(), self.list(all))
            }
            (Function::List, all) => format!("ARRAY[{}]", self.list(all)),
            (function, args) => {
                let call = || format!("{}({})", called(&function), self.list(args));
                operator(function).map_or_else(call, |operator| self.between(args, operator))
            }
        }
    }

    /// `labels` as they are wanted.
    fn labels(&self, labels: &Labels) -> String {
        let between = |both: &[Labels; 2], sign: &str| {
            let [left, right] = both.each_ref().map(|one| self.labels(one));
            format!("({left}{sign}{right})")
        };
        match labels {
            Labels::Is(node, edge) => {
                let node = node.and_then(|label| self.catalog.node_label_name(label));
                let edge = || edge.and_then(|label| self.catalog.edge_label_name(label));
                let name = node.or_else(edge);
                name.map_or_else(|| "?".to_owned(), |name| self.own(name))
            }
            Labels::Any => "%".to_owned(),
            Labels::Both(both) => between(both, "&"),
            Labels::One(either) => between(either, "|"),
            Labels::Not(not) => format!("!{}", self.labels(not)),
        }
    }

    /// `key`, which rows go by in `order`.
    pub(super) fn key(&self, (key, order): &(Expr, Order)) -> String {
        let direction = if order.is_descending() { " DESC" } else { "" };
        let nulls = match (order.is_descending(), order.has_nulls_first()) {
            (false, true) => " NULLS FIRST",
            (true, false) => " NULLS LAST",
            (false, false) | (true, true) => "",
        };
        format!("{}{direction}{nulls}", self.expr(key))
    }

    /// What `fold` makes of a group.
    pub(super) fn fold(&self, fold: &Fold) -> String {
        let own = [
            (AggregateFunc::CountStar, "count"),
            (AggregateFunc::Collect, "array_agg"),
            (AggregateFunc::StddevSamp, "stddev"),
            (AggregateFunc::VarSamp, "variance"),
        ];
        let own = own.iter().find(|(function, _)| *function == fold.function);
        let name = own.map_or_else(|| called(&fold.function), |(_, name)| (*name).to_owned());
        let distinct = match fold.repeats {
            Repeats::Kept => "",
            Repeats::Dropped => "DISTINCT ",
        };
        let of = fold.value.iter().chain(&fold.fraction);
        let of: Vec<_> = of.map(|expr| self.expr(expr)).collect();
        let of = if of.is_empty() {
            "*".to_owned()
        } else {
            of.join(", ")
        };
        let order: Vec<_> = fold.order.iter().map(|key| self.key(key)).collect();
        let order = if order.is_empty() {
            String::new()
        } else {
            format!(" ORDER BY {}", order.join(", "))
        };
        let filter = fold.filter.as_ref();
        let filter = filter.map(|filter| format!(" FILTER (WHERE {})", self.expr(filter)));
        format!(
            "{name}({distinct}{of}{order}){}",
            filter.unwrap_or_default()
        )
    }

    /// What `made` is of a row and those around it.
    pub(super) fn made(&self, made: &Made) -> String {
        if let WindowFunction::Aggregate(fold) = &made.function {
            return format!("{} OVER (…)", self.fold(fold));
        }
        let mut of = made.function.clone();
        let of = of.exprs_mut();
        let of = self.list(of.into_iter().map(|expr| &*expr));
        format!("{}({of}) OVER (…)", called(&made.function))
    }
}

/// Whether `to` is but what an integer, which `of` makes of others, has to have
/// room in: SQL says it nowhere.
const fn is_checked(of: &Expr, to: &ValueType) -> bool {
    let is_integer = matches!(
        to,
        ValueType::Int16 { .. } | ValueType::Int32 { .. } | ValueType::Int64 { .. }
    );
    let Expr::Apply(function, _) = of else {
        return false;
    };
    let makes = matches!(
        function,
        Function::Binary(_)
            | Function::Unary(_)
            | Function::Abs
            | Function::Postgres(
                PostgresFunction::Quotient
                    | PostgresFunction::CommonDivisor
                    | PostgresFunction::CommonMultiple
            )
    );
    is_integer && makes
}

/// How SQL writes a `function` of what is in documents and arrays, between these.
fn operator(function: Function) -> Option<&'static str> {
    let all = [
        (Function::Postgres(PostgresFunction::Quotient), "/"),
        (Function::Json(JsonFunction::Get), "->"),
        (Function::Json(JsonFunction::GetText), "->>"),
        (Function::Json(JsonFunction::Extract), "#>"),
        (Function::Json(JsonFunction::ExtractText), "#>>"),
        (Function::Json(JsonFunction::Contains), "@>"),
        (Function::Json(JsonFunction::Contained), "<@"),
        (Function::Json(JsonFunction::Exists), "?"),
        (Function::Json(JsonFunction::ExistsAny), "?|"),
        (Function::Json(JsonFunction::ExistsAll), "?&"),
        (Function::Postgres(PostgresFunction::Contains), "@>"),
        (Function::Postgres(PostgresFunction::Contained), "<@"),
        (Function::Postgres(PostgresFunction::Overlap), "&&"),
        (Function::Postgres(PostgresFunction::Euclidean), "<->"),
        (Function::Postgres(PostgresFunction::CosineDistance), "<=>"),
        (Function::Postgres(PostgresFunction::NegativeInner), "<#>"),
        (Function::Postgres(PostgresFunction::Taxicab), "<+>"),
    ];
    let found = all.into_iter().find(|(one, _)| *one == function);
    found.map(|(_, operator)| operator)
}

/// What asks whether a text is like another in that way.
const fn likeness(how: StringPredicateKind) -> &'static str {
    match how {
        StringPredicateKind::StartsWith => "STARTS WITH",
        StringPredicateKind::EndsWith => "ENDS WITH",
        StringPredicateKind::Contains => "CONTAINS",
        StringPredicateKind::ILike => "ILIKE",
        StringPredicateKind::Like => "LIKE",
    }
}

/// `words`, but for what is too long to tell.
fn shortened(words: String) -> String {
    match words.char_indices().nth(MOST) {
        None => words,
        Some((end, _)) => {
            let (first, _) = words.split_at_checked(end).unwrap_or((&words, ""));
            format!("{first}…")
        }
    }
}

/// The first of `words`, one after another.
fn listed(mut words: impl Iterator<Item = String>) -> String {
    let mut first: Vec<_> = words.by_ref().take(MOST_OF_LIST).collect();
    if words.next().is_some() {
        first.push("…".to_owned());
    }
    first.join(", ")
}

/// `value` as one of a list that is written as a text, if it is of texts.
fn entry(value: &Value) -> Option<String> {
    let Value::Text(text) = value else {
        return (*value == Value::Null).then(|| "NULL".to_owned());
    };
    let is_plain = |each: char| each.is_alphanumeric() || "_-.:".contains(each);
    let is_bare = !text.is_empty() && text.chars().all(is_plain);
    if is_bare && !text.eq_ignore_ascii_case("null") {
        return Some(text.clone());
    }
    let text = text.replace('\\', "\\\\").replace('"', "\\\"");
    Some(format!("\"{}\"", text.replace('\'', "''")))
}

/// `value` as a query has it.
fn constant(value: &Value) -> String {
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "the others stand for themselves"
    )]
    match value {
        Value::Null => "NULL".to_owned(),
        Value::Bool(_)
        | Value::Int16(_)
        | Value::Int32(_)
        | Value::Int64(_)
        | Value::Float32(_)
        | Value::Float64(_)
        | Value::Decimal(_) => value.to_string(),
        Value::Text(text) => format!("'{}'", text.replace('\'', "''")),
        Value::List(all) => {
            let texts = all.iter().map(entry).collect::<Option<Vec<_>>>();
            texts.map_or_else(
                || format!("ARRAY[{}]", listed(all.iter().map(constant))),
                |texts| format!("'{{{}}}'", listed(texts.into_iter())),
            )
        }
        value => {
            let words = value.to_string();
            let words = words.trim_matches('\'').replace('\'', "''");
            format!("'{}'", shortened(words))
        }
    }
}

/// What `function` is called: the last of the names of what it is.
fn called(function: &impl std::fmt::Debug) -> String {
    let spelt = format!("{function:?}");
    let name = |text: &str| {
        let text = text.trim_start();
        let end = text.find(|c: char| !c.is_ascii_alphanumeric());
        end.and_then(|end| text.split_at_checked(end))
            .map_or(text, |(name, _)| name)
            .to_owned()
    };
    let within = ["Postgres(", "Json(", "System(", "OfPairs("];
    let within = within.iter().find_map(|of| spelt.strip_prefix(of));
    let mut words = String::new();
    for (place, letter) in name(within.unwrap_or(&spelt)).char_indices() {
        if letter.is_ascii_uppercase() && place > 0 {
            words.push('_');
        }
        words.push(letter.to_ascii_lowercase());
    }
    words
}
