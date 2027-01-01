//! What tables say of a graph that a query need not look at then.
//!
//! An edge of a table goes between vertices of the labels that it says, and no
//! two vertices of a table have the same under its keys. So a plan leaves out
//! to look at the labels of what a hop comes to, or counts vertices where it is
//! asked for their keys.

use std::collections::BTreeSet;

use lara_graph::{EdgeLabel, NodeLabel};
use leaph_gql::ast::ValueType;
use oleaph_data::PropertyId;

use crate::catalog::Catalog;
use crate::catalog::index::{Carriers, End, Index, Phase, Sharing};
use crate::catalog::mark::Mark;
use crate::catalog::table::{Rows, Table};

/// What a plan goes by that the tables of a [`Catalog`] say.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Told {
    /// Each edge of the label has a vertex that carries this one at this end.
    Carried(EdgeLabel, End, NodeLabel),
    /// Each vertex that carries the label has something under the property that
    /// no other of them has.
    Apart(NodeLabel, PropertyId),
}

impl Told {
    /// The mark from which on a graph is as `catalog` says, if it does say so.
    pub(crate) fn since(self, catalog: &Catalog) -> Option<Mark> {
        let said = Said(catalog);
        let (rows, is_said, unique) = match self {
            Self::Carried(edges, end, label) => {
                let is_said = said.label_at(edges, end) == Some(label);
                (Rows::Edges(edges), is_said, None)
            }
            Self::Apart(label, property) => {
                let unique = said.one_by(label, property);
                let is_said = said.tells_apart(label, property);
                (Rows::Nodes(label), is_said, unique)
            }
        };
        let table = said.standing_table(rows).filter(|_| is_said)?;
        Some(unique.map_or_else(|| table.sure(), |index| index.since().max(table.sure())))
    }

    /// The mark from which on a graph is as `catalog` says, if it says all of
    /// `told`.
    pub(crate) fn all_since(told: &BTreeSet<Self>, catalog: &Catalog) -> Option<Mark> {
        let mut told = told.iter();
        told.try_fold(Mark::NONE, |since, one| {
            Some(since.max(one.since(catalog)?))
        })
    }
}

/// What the tables of a catalog that hold say.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Said<'c>(pub &'c Catalog);

impl<'c> Said<'c> {
    /// The label that the vertex at `end` of each edge of `label` carries, if a
    /// table says so.
    pub(crate) fn label_at(self, label: EdgeLabel, end: End) -> Option<NodeLabel> {
        self.standing_table(Rows::Edges(label))?.label_at(end)
    }

    /// Whether each vertex that carries `label` has something under `property`
    /// that no other of them has, two of which differ wherever a query tells
    /// values apart.
    pub(crate) fn tells_apart(self, label: NodeLabel, property: PropertyId) -> bool {
        let table = self.standing_table(Rows::Nodes(label));
        let is_key = table.is_some_and(|table| {
            let key = table.primary().and_then(|key| key.by().alone());
            // A primary key is declared with its table, so no row lacks it.
            let mut columns = table.column(property).into_iter();
            table.tells_all()
                && key == Some(property)
                && columns.any(|column| is_exact(column.kind()))
        });
        is_key && self.one_by(label, property).is_some()
    }

    /// The index that no two vertices with `label` have the same in by
    /// `property`, once it knows them all.
    fn one_by(self, label: NodeLabel, property: PropertyId) -> Option<&'c Index> {
        let every = self.0.every_index().map(|(_, index)| index);
        let mut unique = every.filter(|index| {
            index.sharing() == Sharing::One
                && index.phase() == Phase::Ready
                && index.carriers() == Carriers::Nodes(label)
        });
        unique.find(|index| index.plain().and_then(|by| by.alone()) == Some(property))
    }

    fn standing_table(self, rows: Rows) -> Option<&'c Table> {
        let mut standing = self.0.standing();
        standing.find_map(|(of, table)| (of == rows).then_some(table))
    }
}

/// Whether two values of `kind` are equal only where they are kept as the same.
const fn is_exact(kind: &ValueType) -> bool {
    matches!(
        kind,
        ValueType::Int16 { .. }
            | ValueType::Int32 { .. }
            | ValueType::Int64 { .. }
            | ValueType::String { .. }
            | ValueType::Varchar { .. }
            | ValueType::Uuid
    )
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::{Said, Told};
    use crate::catalog::Catalog;
    use crate::catalog::index::{End, Phase, Sharing};
    use crate::catalog::mark::Mark;
    use crate::catalog::name::Name;
    use crate::catalog::permit::{Permit, Right, Selected};
    use crate::catalog::table::Rows;
    use crate::catalog::table::alteration::tests::{begun, done};

    fn name(text: &str) -> Name {
        Name::new(text).unwrap()
    }

    /// `catalog` once each of its indexes knows all that it is of.
    fn ready(catalog: &Catalog) -> Catalog {
        let ids = catalog.indexes().iter().map(|(id, _)| id);
        ids.fold(catalog.clone(), |held, id| {
            held.advance(id, Phase::Ready).unwrap()
        })
    }

    /// `catalog` with the table that `sql` declares, whose indexes are ready.
    fn made(catalog: &Catalog, sql: &str) -> Catalog {
        let (catalog, _) = done(catalog, sql);
        ready(&catalog)
    }

    /// What `catalog` says tells the vertices of `table` apart under `column`.
    fn apart(catalog: &Catalog, table: &str, column: &str) -> Told {
        let label = catalog.node_label(&name(table)).unwrap();
        Told::Apart(label, catalog.property(&name(column)).unwrap())
    }

    /// `catalog` once each key of the table of `rows` has its index.
    fn keyed(catalog: &Catalog, rows: Rows) -> Catalog {
        let keys = catalog.table(rows).unwrap().keys().to_vec();
        let keyed = keys.iter().fold(catalog.clone(), |held, key| {
            let of = (rows.carriers(), key.by().clone());
            held.index(key.name(), of, Sharing::One).unwrap().0
        });
        ready(&keyed)
    }

    #[test]
    fn only_a_table_that_holds_says_what_its_edges_go_between() {
        let (people, _) = done(
            &Catalog::default(),
            "CREATE TABLE person (id INT PRIMARY KEY)",
        );
        let (city, _) = done(&people, "CREATE TABLE city (id INT PRIMARY KEY)");
        let person = city.node_label(&name("person"));
        let (declared, rows) = begun(&city, "CREATE EDGE TABLE lives (FROM person TO city)");
        let declared = declared.unwrap();
        let Rows::Edges(lives) = rows else {
            panic!("a table of edges");
        };
        assert_eq!(Said(&declared).label_at(lives, End::From), None, "not yet");
        let settled = made(&city, "CREATE EDGE TABLE lives (FROM person TO city)");
        assert_eq!(Said(&settled).label_at(lives, End::From), person);
        assert_eq!(
            Said(&settled).label_at(lives, End::To),
            city.node_label(&name("city"))
        );

        let told = Told::Carried(lives, End::From, person.unwrap());
        // Whoever looked at the graph before it held is not told.
        assert!(told.since(&settled) > Some(declared.mark()));
        assert_eq!(told.since(&settled), Some(settled.mark()));
        assert_eq!(told.since(&city), None);
        let other = Told::Carried(lives, End::To, person.unwrap());
        assert_eq!(other.since(&settled), None);
        assert_eq!(Said(&settled.unheeded()).label_at(lives, End::From), None);
        assert!(settled.encode().is_ok());
        assert!(
            settled.unheeded().encode().is_err(),
            "it is not all there is"
        );

        let all = |some: &[Told]| {
            let some: BTreeSet<_> = some.iter().copied().collect();
            Told::all_since(&some, &settled)
        };
        assert_eq!(all(&[]), Some(Mark::NONE));
        assert_eq!(all(&[told]), Some(settled.mark()));
        assert_eq!(all(&[told, other]), None);
    }

    #[test]
    fn a_table_between_several_tables_says_only_what_is_the_same_of_all() {
        let (catalog, _) = done(&Catalog::default(), "CREATE TABLE person (id INT)");
        let (catalog, _) = done(&catalog, "CREATE TABLE city (id INT)");
        let sql = "CREATE EDGE TABLE near (FROM person TO city, FROM person TO person)";
        let (catalog, rows) = done(&catalog, sql);
        let Rows::Edges(near) = rows else {
            panic!("a table of edges");
        };
        let person = catalog.node_label(&name("person"));
        assert_eq!(Said(&catalog).label_at(near, End::From), person);
        assert_eq!(Said(&catalog).label_at(near, End::To), None);
        // Whoever does not see the cities is not told that there are no others.
        let see = |of| Permit::new(of, Right::See);
        let allowed = [
            Selected::Nodes(name("person")),
            Selected::Edges(name("near")),
        ];
        let allowed = allowed.map(see).into_iter().collect();
        let seen = catalog.seen(&catalog.visible(&allowed), None);
        assert!(seen.table(rows).is_some());
        assert_eq!(Said(&seen).label_at(near, End::To), None);
    }

    #[test]
    fn a_primary_key_that_is_indexed_tells_vertices_apart() {
        let sql = "CREATE TABLE person (id INT PRIMARY KEY, mail TEXT NOT NULL UNIQUE, \
                   price DECIMAL(5, 2), age INT NOT NULL, \
                   boss TEXT REFERENCES person (mail), CHECK (age > 0))";
        let (catalog, rows) = done(&Catalog::default(), sql);
        let id = apart(&catalog, "person", "id");
        assert_eq!(id.since(&catalog), None, "no index is there yet");
        let all = keyed(&catalog, rows);
        let (_, first) = all.indexes().iter().next().unwrap();
        assert_eq!(id.since(&all), Some(first.since()));
        assert!(id.since(&all) > Some(catalog.mark()));
        for column in ["mail", "price", "age"] {
            let told = apart(&all, "person", column);
            assert_eq!(told.since(&all), None, "{column} is no primary key");
        }
        assert_eq!(id.since(&all.unheeded()), None);
        // Whoever only reads is told so as well.
        let known = ["person", "id"].map(name).into_iter().collect();
        let read = all.only_read(&known);
        assert_eq!(id.since(&read), id.since(&all));
        // Only a change goes by what the others may hold.
        let columns = [&all, &read].map(|of| of.table(rows).unwrap().columns().len());
        assert_eq!(columns, [5, 3], "but for those that may be NULL");
        let names = [&all, &read].map(|of| of.table(rows).unwrap().references().len());
        assert_eq!(names, [1, 0]);
        let keys = [&all, &read].map(|of| of.table(rows).unwrap().keys().len());
        assert_eq!(keys, [2, 1], "but for the primary one");
        let checks = [&all, &read].map(|of| of.table(rows).unwrap().conditions().len());
        assert_eq!(checks, [1, 0]);

        // Neither another index of theirs nor one of others tells them apart.
        let (pets, pet) = done(&catalog, "CREATE TABLE pet (id INT PRIMARY KEY)");
        let by_key = |keyed: Rows| {
            let key = pets.table(keyed).unwrap().primary().unwrap();
            (keyed.carriers(), key.by().clone())
        };
        let (many, _) = pets
            .index(&name("many"), by_key(rows), Sharing::Many)
            .unwrap();
        let (theirs, _) = many
            .index(&name("theirs"), by_key(pet), Sharing::One)
            .unwrap();
        assert_eq!(id.since(&ready(&theirs)), None);
        let (one, _) = theirs
            .index(&name("one"), by_key(rows), Sharing::One)
            .unwrap();
        assert_eq!(id.since(&one), None, "it does not know them all yet");
        assert!(id.since(&ready(&one)).is_some());

        for (other, column) in [
            ("CREATE TABLE pairs (a INT, b INT, PRIMARY KEY (a, b))", "a"),
            ("CREATE TABLE sums (no DECIMAL(5, 2) PRIMARY KEY)", "no"),
        ] {
            let (declared, its) = done(&Catalog::default(), other);
            let keyed = keyed(&declared, its);
            let table = other.split(' ').nth(2).unwrap();
            assert_eq!(apart(&keyed, table, column).since(&keyed), None, "{other}");
        }
        // Until each row has it as the new type, it may be there twice.
        let retype = "ALTER TABLE person ALTER COLUMN id TYPE BIGINT";
        let (changing, _) = begun(&all, retype);
        assert_eq!(id.since(&changing.unwrap()), None);
    }
}
