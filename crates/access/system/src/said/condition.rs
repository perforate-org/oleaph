//! What a permit asks of a row, in the words of `PostgreSQL`, and in those of
//! GQL where other rows have a say.

use std::fmt::Write as _;

use leaph_gql::ast::{Expr, ExprKind};
use oleaph_gql::{Heading, Proviso, Test, Tip, Trail, Value};

use super::{ENDS, expression, quoted};

/// What `proviso` asks of a row of the table called `table`.
pub(crate) fn condition(proviso: &Proviso, table: &str) -> String {
    let own = proviso.own().iter().map(|test| compared(test, None));
    let ends = ENDS.into_iter().zip(proviso.ends());
    let ends = ends.filter_map(|(end, tip)| tip.as_ref().map(|tip| ending(end, tip)));
    let trail = proviso.trail().map(|trail| led(trail, table));
    let all: Vec<_> = own.chain(ends.flatten()).chain(trail).collect();
    match all.as_slice() {
        [one] => one.clone(),
        all => format!("({})", all.join(" AND ")),
    }
}

/// What `test` says of a column, one of `row` if that is not the one asked
/// of.
pub(super) fn compared(test: &Test, row: Option<&str>) -> String {
    let column = quoted(test.property().as_str());
    let column = row.map_or_else(|| column.clone(), |row| format!("{row}.{column}"));
    let sign = test.comparison().sign();
    let Some(values) = test.values() else {
        return format!("({column} {sign} CURRENT_USER)");
    };
    let values: Vec<_> = values.into_iter().map(constant).collect();
    match values.as_slice() {
        [value] => format!("({column} {sign} {value})"),
        values => format!("({column} {sign} ANY (ARRAY[{}]))", values.join(", ")),
    }
}

/// `value`, whose type nobody says.
pub(super) fn constant(value: Value) -> String {
    if let Value::Bytes(bytes) = &value {
        let digits = bytes.iter().fold(String::new(), |mut digits, byte| {
            let _ok = write!(digits, "{byte:02x}");
            digits
        });
        return format!("'\\x{digits}'::bytea");
    }
    expression(&Expr::new(ExprKind::Literal(value)), None)
}

/// What `tip` says of the vertex at the `end` of an edge.
fn ending(end: &str, tip: &Tip) -> impl Iterator<Item = String> {
    let label = format!("({end} IS LABELED {})", quoted(tip.label.as_str()));
    let tests = tip.tests.iter().map(|test| compared(test, Some(end)));
    std::iter::once(label).chain(tests)
}

/// Where `trail` has a row of `table` lead.
fn led(trail: &Trail, table: &str) -> String {
    let last = quoted(&format!("{table}_1"));
    let legs = trail.legs();
    let legs = legs.iter().enumerate().map(|(nth, leg)| {
        let [edge, to] = [&leg.edge, &leg.to].map(|name| quoted(name.as_str()));
        let edge = match leg.heading {
            Heading::Onward => format!("-[:{edge}]->"),
            Heading::Backward => format!("<-[:{edge}]-"),
            Heading::Either => format!("-[:{edge}]-"),
        };
        let is_last = nth.saturating_add(1) == trail.legs().len();
        format!("{edge}({}:{to})", if is_last { &last } else { "" })
    });
    let legs: String = legs.collect();
    let tests = trail.last().iter().map(|test| compared(test, Some(&last)));
    let tests: Vec<_> = tests.collect();
    let (row, tests) = (quoted(table), tests.join(" AND "));
    format!("EXISTS {{ ({row}){legs} WHERE {tests} }}")
}
