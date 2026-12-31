//! What the rows of a table keep to.

use oleaph_gql::{Action, Actions, Binds, Checked, Sharing, Value};

use super::column::Column;
use crate::cell::{Cell as _, NO, YES};
use crate::home::{Placed, Searched};
use crate::object::Oid;
use crate::said::{Naming, quoted};

/// A constraint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Constraint {
    id: Oid,
    name: String,
    /// The table or the domain, by its name too.
    of: (Oid, Placed),
    columns: Vec<Column>,
    /// The index that sees to it, of the other table where it refers to one, if
    /// one does.
    index: Oid,
    rule: Rule,
    binds: Binds,
}

/// What a constraint says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Rule {
    /// The columns tell rows apart.
    Primary,
    /// No two rows have the same in the columns, as an index sees to it that lets so
    /// many have it.
    Unique(Sharing),
    /// The columns have the key of a row of another table.
    Refers {
        /// That table, by its name too.
        to: (Oid, Placed),
        /// The columns there, one for each of the own.
        key: Vec<Column>,
        /// The constraint that has them be a key.
        by: Named,
        actions: Actions,
        checked: Checked,
    },
    /// A condition of the columns, as it was written, is false of no row.
    Checks(String),
    /// The same of every value of a domain.
    Confines(String),
}

/// The constraint of a table that another table refers to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Named {
    /// What it is called.
    name: String,
    /// The place, from one, that it has each of the columns referred to in.
    places: Vec<i32>,
}

impl Named {
    /// The one called `name` that has the columns referred to in `places`.
    pub(crate) const fn new(name: String, places: Vec<i32>) -> Self {
        Self { name, places }
    }
}

/// How `pg_constraint` and a statement call `action`.
const fn done(action: Action) -> (char, &'static str) {
    match action {
        Action::Refuse => ('a', "NO ACTION"),
        Action::Restrict => ('r', "RESTRICT"),
        Action::Cascade => ('c', "CASCADE"),
        Action::Null => ('n', "SET NULL"),
        Action::Default => ('d', "SET DEFAULT"),
    }
}

impl Rule {
    /// How `pg_constraint` and `information_schema` call one like it.
    const fn called(&self) -> (char, &'static str) {
        match self {
            Self::Primary => ('p', "PRIMARY KEY"),
            Self::Unique(_) => ('u', "UNIQUE"),
            Self::Refers { .. } => ('f', "FOREIGN KEY"),
            Self::Checks(_) | Self::Confines(_) => ('c', "CHECK"),
        }
    }
}

impl Constraint {
    /// The one known by `id` and called `name`, that says `rule` of `columns`
    /// of the table that is `of`.
    pub(crate) fn new(
        (id, name): (Oid, String),
        of: (Oid, Placed),
        columns: Vec<Column>,
        (index, rule): (Oid, Rule),
    ) -> Self {
        Self {
            id,
            name,
            of,
            columns,
            index,
            rule,
            binds: Binds::All,
        }
    }

    /// It, which `binds` those rows.
    pub(crate) fn binding(self, binds: Binds) -> Self {
        Self { binds, ..self }
    }

    /// What it is known by.
    pub(crate) const fn id(&self) -> Oid {
        self.id
    }

    /// What it is known by, if the table that is `of` has it and calls it
    /// `name`.
    pub(crate) fn found(&self, of: Oid, name: &str) -> Option<Oid> {
        (self.of.0 == of && self.name == name).then_some(self.id)
    }

    /// Whether it has rows of `table` be referred to, or refer to others.
    pub(crate) fn ties(&self, table: Oid) -> bool {
        match &self.rule {
            Rule::Refers { to, .. } => to.0 == table || self.of.0 == table,
            Rule::Primary | Rule::Unique(_) | Rule::Checks(_) | Rule::Confines(_) => false,
        }
    }

    /// What a domain keeps to by the rule called `name`, `written` so, which is known by
    /// `id`.
    pub(crate) fn confining(known: (Oid, String), of: (Oid, Placed), written: String) -> Self {
        let rule = Rule::Confines(written);
        Self::new(known, of, Vec::new(), (Oid::NONE, rule))
    }

    /// Whether it is of a table.
    pub(crate) const fn is_of_table(&self) -> bool {
        !matches!(self.rule, Rule::Confines(_))
    }

    /// Whether it is a condition of the rows of `table`.
    pub(crate) fn checks(&self, table: Oid) -> bool {
        self.of.0 == table && matches!(self.rule, Rule::Checks(_))
    }

    /// What a statement says that declares it, with no more brackets than it
    /// needs where `naming` is short, and names are looked for where `searched`
    /// says.
    pub(crate) fn definition(&self, naming: Naming, searched: &Searched) -> String {
        let mut said = self.declared(naming, searched);
        said.push_str(match self.binds {
            Binds::All => "",
            Binds::Written => " NOT VALID",
        });
        said
    }

    /// As [`Self::definition`], whichever rows it binds.
    fn declared(&self, naming: Naming, searched: &Searched) -> String {
        let columns = listed(&self.columns);
        match &self.rule {
            Rule::Primary => format!("PRIMARY KEY ({columns})"),
            Rule::Unique(Sharing::One | Sharing::Many) => format!("UNIQUE ({columns})"),
            Rule::Unique(Sharing::Alone) => format!("UNIQUE NULLS NOT DISTINCT ({columns})"),
            Rule::Checks(condition) | Rule::Confines(condition) => match naming {
                Naming::Whole => format!("CHECK ({})", within(condition)),
                Naming::Short => format!("CHECK {}", within(condition)),
            },
            Rule::Refers {
                to,
                key,
                actions,
                checked,
                ..
            } => {
                let table = searched.spoken(&to.1);
                let key = listed(key);
                let mut said = format!("FOREIGN KEY ({columns}) REFERENCES {table}({key})");
                let does = [("UPDATE", actions.on_update), ("DELETE", actions.on_delete)];
                let does = does
                    .into_iter()
                    .filter(|(_, action)| *action != Action::Refuse);
                said.extend(does.flat_map(|(when, action)| [" ON ", when, " ", done(action).1]));
                said.push_str(match checked {
                    Checked::Each => "",
                    Checked::EachUnlessDeferred => " DEFERRABLE",
                    Checked::Commit => " DEFERRABLE INITIALLY DEFERRED",
                });
                said
            }
        }
    }

    /// Whether it may wait until a transaction is over, and whether it does
    /// when nobody says.
    fn waits(&self) -> [bool; 2] {
        match self.rule {
            Rule::Refers { checked, .. } => [checked != Checked::Each, checked == Checked::Commit],
            Rule::Primary | Rule::Unique(_) | Rule::Checks(_) | Rule::Confines(_) => [false; 2],
        }
    }

    /// Its row of `pg_constraint`.
    pub(crate) fn row(&self) -> [(&'static str, Value); 20] {
        let (refers, key, on) = match &self.rule {
            Rule::Refers {
                to, key, actions, ..
            } => {
                let [updated, deleted] = [actions.on_update, actions.on_delete].map(done);
                let on = (updated.0, deleted.0, 's');
                (to.0, Some(numbers(key)), on)
            }
            Rule::Primary | Rule::Unique(_) | Rule::Checks(_) | Rule::Confines(_) => {
                (Oid::NONE, None, (' ', ' ', ' '))
            }
        };
        let [deferrable, deferred] = self.waits();
        let (table, domain) = if self.is_of_table() {
            (self.of.0, Oid::NONE)
        } else {
            (Oid::NONE, self.of.0)
        };
        let own = self.is_of_table().then(|| numbers(&self.columns));
        [
            ("oid", self.id.cell()),
            ("conname", self.name.as_str().cell()),
            ("connamespace", self.of.1.home().oid().cell()),
            ("contype", self.rule.called().0.cell()),
            ("condeferrable", deferrable.cell()),
            ("condeferred", deferred.cell()),
            ("convalidated", (self.binds == Binds::All).cell()),
            ("conrelid", table.cell()),
            ("contypid", domain.cell()),
            ("conindid", self.index.cell()),
            ("conparentid", Oid::NONE.cell()),
            ("confrelid", refers.cell()),
            ("confupdtype", on.0.cell()),
            ("confdeltype", on.1.cell()),
            ("confmatchtype", on.2.cell()),
            ("conislocal", true.cell()),
            ("coninhcount", 0_i16.cell()),
            // What is inherited, though nothing inherits, is a condition.
            (
                "connoinherit",
                (!matches!(self.rule, Rule::Checks(_) | Rule::Confines(_))).cell(),
            ),
            ("conkey", own.cell()),
            ("confkey", key.cell()),
        ]
    }

    /// Its name, as `information_schema` says it.
    fn called(&self, database: &str) -> [(&'static str, Value); 3] {
        [
            ("constraint_catalog", database.cell()),
            ("constraint_schema", self.of.1.home().name().cell()),
            ("constraint_name", self.name.as_str().cell()),
        ]
    }

    /// The same, with that of its table.
    fn place(&self, database: &str) -> impl Iterator<Item = (&'static str, Value)> + use<> {
        self.called(database).into_iter().chain([
            ("table_catalog", database.cell()),
            ("table_schema", self.of.1.home().name().cell()),
            ("table_name", self.of.1.name().cell()),
        ])
    }

    /// Its row of `information_schema.table_constraints`.
    pub(crate) fn information(
        &self,
        database: &str,
    ) -> impl Iterator<Item = (&'static str, Value)> + use<> {
        let distinct = match self.rule {
            Rule::Unique(Sharing::One | Sharing::Many) => Some(YES),
            Rule::Unique(Sharing::Alone) => Some(NO),
            Rule::Primary | Rule::Refers { .. } | Rule::Checks(_) | Rule::Confines(_) => None,
        };
        let place = self.place(database);
        let [deferrable, deferred] = self.waits().map(|waits| if waits { YES } else { NO });
        place.chain([
            ("constraint_type", self.rule.called().1.cell()),
            ("is_deferrable", deferrable.cell()),
            ("initially_deferred", deferred.cell()),
            ("enforced", YES.cell()),
            ("nulls_distinct", distinct.cell()),
        ])
    }

    /// Its row of `information_schema.check_constraints`, if it is a condition.
    pub(crate) fn check(
        &self,
        database: &str,
    ) -> Option<impl Iterator<Item = (&'static str, Value)> + use<>> {
        let (Rule::Checks(condition) | Rule::Confines(condition)) = &self.rule else {
            return None;
        };
        let clause = [("check_clause", format!("({})", within(condition)).cell())];
        Some(self.called(database).into_iter().chain(clause))
    }

    /// Its rows of `information_schema.key_column_usage`, one for each of its
    /// columns if they are a key or refer to one.
    pub(crate) fn key(
        &self,
        database: &str,
    ) -> impl Iterator<Item = impl Iterator<Item = (&'static str, Value)>> {
        let (places, columns) = match &self.rule {
            Rule::Refers { by, .. } => (by.places.as_slice(), self.columns.as_slice()),
            Rule::Primary | Rule::Unique(_) => (&[][..], self.columns.as_slice()),
            Rule::Checks(_) | Rule::Confines(_) => (&[][..], &[][..]),
        };
        let columns = (1_i32..).zip(columns).enumerate();
        columns.map(move |(at, (nth, column))| {
            self.place(database).chain([
                ("column_name", column.name().cell()),
                ("ordinal_position", nth.cell()),
                (
                    "position_in_unique_constraint",
                    places.get(at).copied().cell(),
                ),
            ])
        })
    }

    /// The table that it is about, as `information_schema.constraint_table_usage`
    /// has it, and the columns there: the key where it refers to one.
    fn about(&self, database: &str) -> ([(&'static str, Value); 6], &[Column]) {
        let (table, columns) = match &self.rule {
            Rule::Refers { to, key, .. } => (&to.1, key),
            Rule::Primary | Rule::Unique(_) | Rule::Checks(_) | Rule::Confines(_) => {
                (&self.of.1, &self.columns)
            }
        };
        let [catalog, schema, name] = self.called(database);
        let table = [
            catalog,
            schema,
            name,
            ("table_catalog", database.cell()),
            ("table_schema", table.home().name().cell()),
            ("table_name", table.name().cell()),
        ];
        (table, columns)
    }

    /// Its row of `information_schema.constraint_table_usage`, which has no
    /// conditions.
    pub(crate) fn uses(&self, database: &str) -> Option<[(&'static str, Value); 6]> {
        let is_there = !matches!(self.rule, Rule::Checks(_) | Rule::Confines(_));
        is_there.then(|| self.about(database).0)
    }

    /// Its rows of `information_schema.constraint_column_usage`, one for each
    /// column that it is about.
    pub(crate) fn usage(
        &self,
        database: &str,
    ) -> impl Iterator<Item = impl Iterator<Item = (&'static str, Value)>> {
        let (table, columns) = self.about(database);
        columns.iter().map(move |column| {
            let column = [("column_name", column.name().cell())];
            table.clone().into_iter().chain(column)
        })
    }

    /// Its row of `information_schema.referential_constraints`, if it refers
    /// to another table.
    pub(crate) fn reference(&self, database: &str) -> Option<[(&'static str, Value); 9]> {
        let Rule::Refers {
            to, by, actions, ..
        } = &self.rule
        else {
            return None;
        };
        let [catalog, schema, name] = self.called(database);
        Some([
            catalog,
            schema,
            name,
            ("unique_constraint_catalog", database.cell()),
            ("unique_constraint_schema", to.1.home().name().cell()),
            ("unique_constraint_name", by.name.as_str().cell()),
            ("match_option", "NONE".cell()),
            ("update_rule", done(actions.on_update).1.cell()),
            ("delete_rule", done(actions.on_delete).1.cell()),
        ])
    }
}

/// `condition` within the brackets that `PostgreSQL` has around one, on a line
/// of its own where it may end in a comment.
pub(super) fn within(condition: &str) -> String {
    let condition = bare(condition.trim());
    let end = if condition.contains("--") { "\n" } else { "" };
    format!("({condition}{end})")
}

/// `condition` without the brackets that are around all of it, unless there is
/// something in it that brackets are hard to tell in.
pub(super) fn bare(condition: &str) -> &str {
    let inner = condition.strip_prefix('(');
    let Some(inner) = inner.and_then(|inner| inner.strip_suffix(')')) else {
        return condition;
    };
    if ["--", "/*", "\\", "$"]
        .iter()
        .any(|hard| inner.contains(hard))
    {
        return condition;
    }
    let mut open = 0_usize;
    let mut quote = None;
    for letter in inner.chars() {
        match (quote, letter) {
            (Some(own), _) => quote = (own != letter).then_some(own),
            (None, '\'' | '"') => quote = Some(letter),
            (None, '(') => open = open.saturating_add(1),
            (None, ')') => match open.checked_sub(1) {
                Some(less) => open = less,
                // The first was closed before the last.
                None => return condition,
            },
            (None, _) => {}
        }
    }
    bare(inner.trim())
}

/// The names of `columns`, as a statement lists them.
fn listed(columns: &[Column]) -> String {
    let names: Vec<_> = columns.iter().map(|column| quoted(column.name())).collect();
    names.join(", ")
}

/// The numbers of `columns` in their table.
fn numbers(columns: &[Column]) -> Vec<i16> {
    columns.iter().map(Column::number).collect()
}

#[cfg(test)]
mod tests {
    use super::within;

    #[test]
    fn a_condition_is_in_brackets_once() {
        for (written, shown) in [
            ("a > 0", "(a > 0)"),
            (" ( (a > 0) ) ", "(a > 0)"),
            ("(a > 0) AND (b > 0)", "((a > 0) AND (b > 0))"),
            ("(a <> 'x)')", "(a <> 'x)')"),
            ("(a <> '(' AND \"b)\" > 0)", "(a <> '(' AND \"b)\" > 0)"),
            ("(a <> ')') OR (b <> '(')", "((a <> ')') OR (b <> '('))"),
            ("(a > 0) -- is it?", "((a > 0) -- is it?\n)"),
        ] {
            assert_eq!(within(written), shown, "{written}");
        }
    }
}
