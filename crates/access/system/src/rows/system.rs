//! What `pg_catalog` keeps of what is declared.

use oleaph_gql::{Sheet, Value};

use super::fixed::{
    ARRAY_INPUT, DOMAIN_INPUT, LABEL_INPUT, ROW_INPUT, function, functions, public,
};
use crate::cell::Cell as _;
use crate::home::Home;
use crate::kind::Kind;
use crate::object::Oid;
use crate::schema::comment::{Comment, Shelf};
use crate::schema::constraint::Constraint;
use crate::schema::domain::{Domain, Ruled};
use crate::schema::enumerated::{Enumerated, Labels};
use crate::schema::relation::{Company, Relation, Shape};
use crate::schema::roles::{KEEPER, OWNER, Roles};
use crate::schema::view::View;
use crate::schema::{Schema, Trigger};

/// The rows of `table`, if it is of what is declared.
pub(super) fn rows(table: &str, schema: &Schema, roles: &Roles) -> Option<Sheet> {
    let relations = schema.relations();
    let privileges = schema.privileges();
    Some(match table {
        "pg_class" => relations
            .map(|relation| {
                let (indexes, among) = company(relation, schema);
                let listed = privileges.listed(relation.id(), roles.owner());
                let row = relation.row(OWNER, indexes, among).into_iter();
                row.chain([
                    (
                        "relrowsecurity",
                        privileges.is_secured(relation.id()).cell(),
                    ),
                    ("relacl", listed.cell()),
                ])
            })
            .collect(),
        "pg_attribute" => relations
            .flat_map(|relation| {
                let columns = relation.columns().iter();
                columns.map(|column| {
                    let row = column.attribute(relation.id()).into_iter();
                    let listed = privileges.listed_for(relation.id(), column, roles.owner());
                    row.chain([column.collation(), ("attacl", listed.cell())])
                })
            })
            .collect(),
        "pg_attrdef" => relations
            .flat_map(|relation| {
                let columns = relation.columns().iter();
                columns.filter_map(|column| column.filling(relation.id()))
            })
            .collect(),
        "pg_index" => relations
            .filter_map(|relation| match relation.shape() {
                Shape::Index(index) => Some(index.row(relation.id())),
                Shape::Table(..) | Shape::View(_) | Shape::Kept(..) | Shape::Sequence(_) => None,
            })
            .collect(),
        "pg_sequence" => sequences(schema, |id, sequence| Some(sequence.row(id))),
        "pg_namespace" => namespaces(schema.homes()),
        "pg_depend" => depend(schema),
        "pg_rewrite" => {
            let shown = relations.filter_map(|relation| Some((relation, relation.view()?)));
            shown
                .map(|(relation, view)| view.rule(relation.id()))
                .collect()
        }
        "pg_constraint" => schema.constraints().iter().map(Constraint::row).collect(),
        "pg_description" => schema.comments().iter().map(Comment::row).collect(),
        "pg_type" => types(schema),
        "pg_enum" => {
            let mut ids = Oid::labels();
            let types = schema.enumerated().iter();
            types.flat_map(|one| one.rows(&mut ids)).collect()
        }
        "pg_proc" => {
            let declared = schema.routines().iter().map(|one| one.row(OWNER));
            let own = functions().map(|(name, id)| function(name, id).into());
            own.chain(declared).collect()
        }
        "pg_trigger" => schema.triggers().iter().map(Trigger::row).collect(),
        "pg_policy" => {
            let policies = privileges.policies().enumerate();
            let rows = policies.map(|(nth, (of, policy))| policy.row((nth, of), roles));
            rows.collect()
        }
        _ => return None,
    })
}

/// The rows of `pg_namespace` for `homes`.
fn namespaces(homes: &[Home]) -> Sheet {
    let homes = homes.iter().map(|home| {
        let (owner, granted) = match home {
            Home::Public => (KEEPER, public()),
            Home::System | Home::Information | Home::Toast | Home::Made(..) => (OWNER, Value::Null),
        };
        [
            ("oid", home.oid().cell()),
            ("nspname", home.name().cell()),
            ("nspowner", owner.cell()),
            ("nspacl", granted),
        ]
    });
    homes.collect()
}

/// Whether `relation` has indexes, and triggers or ties to other tables, and how many
/// conditions its rows meet.
pub(super) fn company(relation: &Relation, schema: &Schema) -> (Company, (Company, i16)) {
    let indexes = schema.declared().iter().filter(|other| {
        let is_of =
            |shape: &Shape| matches!(shape, Shape::Index(index) if index.table() == relation.id());
        is_of(other.shape())
    });
    let ties = schema.constraints().iter();
    let ties = ties.filter(|constraint| constraint.ties(relation.id()));
    let triggers = schema.triggers().iter();
    let triggers = triggers.filter(|trigger| trigger.table() == relation.id());
    let seen = ties.map(|_| ()).chain(triggers.map(|_| ()));
    let checks = schema.constraints().iter();
    let checks = checks.filter(|constraint| constraint.checks(relation.id()));
    let checks = i16::try_from(checks.count()).unwrap_or(i16::MAX);
    (Company::of(indexes), (Company::of(seen), checks))
}

/// The views among `relations`.
pub(super) fn views<'s>(
    relations: impl Iterator<Item = &'s Relation>,
) -> impl Iterator<Item = (&'s Relation, &'s View)> {
    relations.filter_map(|relation| match relation.shape() {
        Shape::View(view) => Some((relation, view)),
        Shape::Table(..) | Shape::Kept(..) | Shape::Index(_) | Shape::Sequence(_) => None,
    })
}

/// The rows of `pg_depend`.
fn depend(schema: &Schema) -> Sheet {
    let classes = Shelf::Relations.oid();
    let relations = schema.declared().iter();
    let types = Shelf::Types.oid();
    let domains = schema.domains().iter();
    let domains = domains.filter_map(|domain| domain.dependency(types));
    let rows = relations.flat_map(|relation| match relation.shape() {
        Shape::Sequence(sequence) => {
            let row = sequence.dependency(relation.id(), classes);
            row.into_iter().collect()
        }
        Shape::View(view) | Shape::Kept(_, _, view, _) => view.needs(relation.id()),
        Shape::Table(..) => fillings(relation, schema),
        Shape::Index(_) => Vec::new(),
    });
    let routines = schema.routines().iter();
    let routines = routines.flat_map(|one| one.needs((Shelf::Routines.oid(), types)));
    rows.chain(domains).chain(routines).collect()
}

/// Those of what the rows of `table` have where they say nothing: it goes with
/// its column, and needs the sequence that it asks.
fn fillings(table: &Relation, schema: &Schema) -> Vec<[(&'static str, Value); 7]> {
    let relations = Shelf::Relations.oid();
    let row = |id: Oid, (on, column): (Oid, i16), how: char| {
        [
            ("classid", Shelf::Fillings.oid().cell()),
            ("objid", id.cell()),
            ("objsubid", 0_i32.cell()),
            ("refclassid", relations.cell()),
            ("refobjid", on.cell()),
            ("refobjsubid", i32::from(column).cell()),
            ("deptype", how.cell()),
        ]
    };
    let drawing = table.columns().iter();
    let drawing = drawing.filter_map(|column| Some((column.number(), column.drawing()?)));
    let rows = drawing.flat_map(|(column, (id, sequence))| {
        let sequence = sequence.and_then(|placed| schema.placed(placed));
        let needs = sequence.map(|sequence| row(id, (sequence.id(), 0), 'n'));
        std::iter::once(row(id, (table.id(), column), 'a')).chain(needs)
    });
    rows.collect()
}

/// What `row` makes of each sequence, by what it is known by.
fn sequences<const COLUMNS: usize>(
    schema: &Schema,
    row: impl Fn(Oid, &crate::schema::sequence::Sequence) -> Option<[(&'static str, Value); COLUMNS]>,
) -> Sheet {
    let relations = schema.declared().iter();
    let rows = relations.filter_map(|relation| match relation.shape() {
        Shape::Sequence(sequence) => row(relation.id(), sequence),
        Shape::Table(..) | Shape::View(_) | Shape::Kept(..) | Shape::Index(_) => None,
    });
    rows.collect()
}

/// Which of the types of its category one is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rank {
    /// The one that others are best made.
    First,
    Other,
}

/// What sets one type apart from the others.
#[derive(Debug)]
struct Told {
    id: Oid,
    name: String,
    home: Home,
    /// How it is made: `b` of itself, `c` of columns, `d` of rules, `e` of labels.
    made: char,
    size: i16,
    letters: [char; 3],
    rank: Rank,
    /// The table whose rows are of it.
    relation: Oid,
    /// What its arrays have, and the type of its arrays.
    others: (Oid, Oid),
    input: Oid,
    collation: Oid,
    ruled: Ruled,
}

impl Told {
    /// `kind`, which `PostgreSQL` has of itself.
    fn own(kind: Kind) -> Self {
        let scalar = kind.scalar();
        let of = |other: Option<Kind>| other.map_or(Oid::NONE, Kind::oid);
        let (_, input) = kind
            .element()
            .map_or_else(|| scalar.input(), |_| ARRAY_INPUT);
        Self {
            id: kind.oid(),
            name: kind.name(),
            home: Home::System,
            made: 'b',
            size: kind.size(),
            letters: kind.letters(),
            rank: if kind.element().is_none() && scalar.is_preferred() {
                Rank::First
            } else {
                Rank::Other
            },
            relation: Oid::NONE,
            others: (of(kind.entry()), of(kind.array())),
            input,
            collation: scalar.collation(),
            ruled: Ruled::NONE,
        }
    }

    /// The type of rows that are of no table, which no column can be of.
    fn record() -> Self {
        Self {
            id: Oid::RECORD,
            name: "record".to_owned(),
            home: Home::System,
            made: 'p',
            size: -1,
            letters: ['d', 'x', 'P'],
            rank: Rank::Other,
            relation: Oid::NONE,
            others: (Oid::NONE, Oid::NONE),
            input: ROW_INPUT.1,
            collation: Oid::NONE,
            ruled: Ruled::NONE,
        }
    }

    /// The type of the rows of a table, and that of arrays of them.
    fn of_rows(relation: &Relation) -> Option<[Self; 2]> {
        let (row, rows) = relation.types()?;
        if row == Oid::NONE {
            return None;
        }
        let one = Self {
            id: row,
            name: relation.name().to_owned(),
            home: relation.home().clone(),
            made: 'c',
            size: -1,
            letters: ['d', 'x', 'C'],
            rank: Rank::Other,
            relation: relation.id(),
            others: (Oid::NONE, rows),
            input: ROW_INPUT.1,
            collation: Oid::NONE,
            ruled: Ruled::NONE,
        };
        let many = Self {
            id: rows,
            name: format!("_{}", relation.name()),
            home: one.home.clone(),
            ruled: Ruled::NONE,
            made: 'b',
            letters: ['d', 'x', 'A'],
            relation: Oid::NONE,
            others: (row, Oid::NONE),
            input: ARRAY_INPUT.1,
            ..one
        };
        Some([one, many])
    }

    /// `declared`, and the type of arrays of it.
    fn of_labels(declared: &Enumerated) -> [Self; 2] {
        let (id, arrays) = declared.ids();
        let [one, many] = declared.each();
        let told = |of: &Labels, made, others, input| Self {
            id: of.typed().oid(),
            name: of.typed().name().to_owned(),
            home: of.typed().home().clone(),
            made,
            size: of.size(),
            letters: of.letters(),
            rank: Rank::Other,
            relation: Oid::NONE,
            others,
            input,
            collation: Oid::NONE,
            ruled: Ruled::NONE,
        };
        [
            told(&one, 'e', (Oid::NONE, arrays), LABEL_INPUT.1),
            told(&many, 'b', (id, Oid::NONE), ARRAY_INPUT.1),
        ]
    }

    /// `declared`, of which there are no arrays.
    fn of_domain(declared: &Domain) -> Self {
        let (name, home) = declared.placed();
        let (size, letters) = declared.lies();
        Self {
            id: declared.oid(),
            name: name.to_owned(),
            home: home.clone(),
            made: 'd',
            size,
            letters,
            rank: Rank::Other,
            relation: Oid::NONE,
            others: (Oid::NONE, Oid::NONE),
            input: DOMAIN_INPUT.1,
            collation: declared.compared(),
            ruled: declared.ruled(),
        }
    }

    /// The row of `pg_type`.
    fn row(self) -> Vec<(&'static str, Value)> {
        let [align, storage, category] = self.letters;
        let own = [
            ("oid", self.id.cell()),
            ("typname", self.name.cell()),
            ("typnamespace", self.home.oid().cell()),
            ("typowner", OWNER.cell()),
            ("typlen", self.size.cell()),
            ("typbyval", matches!(self.size, 1 | 2 | 4 | 8).cell()),
            ("typtype", self.made.cell()),
            ("typcategory", category.cell()),
            ("typispreferred", (self.rank == Rank::First).cell()),
            ("typisdefined", true.cell()),
            ("typdelim", ','.cell()),
            ("typrelid", self.relation.cell()),
            ("typelem", self.others.0.cell()),
            ("typarray", self.others.1.cell()),
            ("typinput", self.input.cell()),
            ("typalign", align.cell()),
            ("typstorage", storage.cell()),
            ("typndims", 0_i32.cell()),
            ("typcollation", self.collation.cell()),
        ];
        own.into_iter().chain(self.ruled.row()).collect()
    }
}

/// The rows of `pg_type`.
fn types(schema: &Schema) -> Sheet {
    let declared = schema.declared().iter();
    let declared = declared.filter_map(Told::of_rows).flatten();
    let labelled = schema.enumerated().iter().flat_map(Told::of_labels);
    let domains = schema.domains().iter().map(Told::of_domain);
    let own = Kind::all().map(Told::own).chain([Told::record()]);
    let own = own.chain(labelled).chain(domains);
    own.chain(declared).map(Told::row).collect()
}
