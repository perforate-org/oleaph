//! What `PostgreSQL` does with changes.

use std::collections::BTreeSet;

use super::people;
use crate::graph::asked::{Asked, listed};

mod asides;
mod merged;
mod parts;
mod returned;
mod sides;

/// All rows of the tables, each after the name of its own.
fn kept(asked: &Asked) -> BTreeSet<String> {
    let tables = [
        ("person", "id, name, age, city"),
        ("city", "id, name, size"),
        ("lives", "src, dst, since"),
    ];
    let rows = tables.iter().flat_map(|(table, columns)| {
        let rows = listed(&asked.sql(&format!("SELECT {columns} FROM {table} ORDER BY {columns}")));
        rows.into_iter().map(move |row| format!("{table} {row}"))
    });
    rows.collect()
}

/// Each of `answers` is a statement, the rows that it returns, and those that go and come with it.
fn done_as_said(answers: &[(&str, &str, &str)]) {
    for (text, returned, changed) in answers {
        let mut asked = people();
        let before = kept(&asked);
        let mut rows = listed(&asked.returned(text));
        rows.sort();
        assert_eq!(rows.join(" ; "), *returned, "{text}");
        let after = kept(&asked);
        let gone = before.difference(&after).map(|row| format!("- {row}"));
        let new = after.difference(&before).map(|row| format!("+ {row}"));
        let shift: BTreeSet<_> = gone.chain(new).collect();
        let shift: Vec<_> = shift.into_iter().collect();
        assert_eq!(shift.join(" ; "), *changed, "{text}");
    }
}
