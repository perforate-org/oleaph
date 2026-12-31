//! Tables as they are, with no row.
//!
//! What rows have is not looked at, however many there are: a table is to be of
//! another label, which nothing has yet, and the one that it was of is
//! [discarded](Catalog::discarded) with all that has it. So are its indexes, in the
//! place of which there are others that have no entry. Whoever makes that has
//! everyone hear of it at the same moment, for a row that gets the old label later
//! would be there for nobody.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use lara_graph::NodeLabel;

use crate::catalog::Catalog;
use crate::catalog::index::{Carriers, Unindexed};
use crate::catalog::numbers::Unnamed;
use crate::catalog::table::comment::Subject;
use crate::catalog::table::sequence::Sequence;
use crate::catalog::table::{Rows, Table, Tables, Undeclared};

/// What the rows of tables are from now on, by what they were.
struct Anew(BTreeMap<Rows, Rows>);

impl Anew {
    /// What `rows` are now.
    fn of(&self, rows: Rows) -> Rows {
        self.0.get(&rows).copied().unwrap_or(rows)
    }

    /// The label of vertices that is in the place of `label`.
    fn node(&self, label: NodeLabel) -> NodeLabel {
        match self.of(Rows::Nodes(label)) {
            Rows::Nodes(label) => label,
            Rows::Edges(_) => label,
        }
    }

    /// What is as `carriers` are now, if that is something else.
    fn carriers(&self, carriers: Carriers) -> Option<Carriers> {
        let now = self.0.get(&Rows::under(carriers))?;
        Some(match (carriers, *now) {
            (Carriers::EdgesAt(end, _), Rows::Edges(label)) => Carriers::EdgesAt(end, label),
            (_, now) => now.carriers(),
        })
    }

    /// `table`, by the rows that others are now.
    fn table(&self, mut table: Table) -> Table {
        for (from, to) in &mut table.ends {
            (*from, *to) = (self.node(*from), self.node(*to));
        }
        for reference in &mut table.references {
            *reference = reference.naming(self.node(reference.to()));
        }
        table
    }

    /// `tables`, whose rows are what they are now, and the sequences of their columns
    /// that are others for that, each with the one in its place.
    fn tables(&self, tables: &Tables) -> (Tables, Vec<[Sequence; 2]>) {
        let mut next = tables.clone();
        next.held = tables
            .iter()
            .map(|(rows, table)| (self.of(rows), self.table(table.clone())))
            .collect();
        let mut numbered = Vec::new();
        for (before, now) in &self.0 {
            for column in tables.get(*before).map_or(&[][..], Table::columns) {
                let owners = [*before, *now].map(|rows| (rows, column.property()));
                next.sequences = next.sequences.handed(owners);
                numbered.extend(
                    column
                        .sequence(*before)
                        .zip(column.sequence(*now))
                        .map(<[_; 2]>::from),
                );
            }
        }
        for [before, now] in &numbered {
            next.recount(*before, Some(*now));
        }
        (next, numbered)
    }

    /// What is said of `subject`, if that is another now.
    fn subject(&self, subject: &Subject) -> Option<Subject> {
        let now = |rows: &Rows| self.0.get(rows).copied();
        match subject {
            Subject::Table(rows) => now(rows).map(Subject::Table),
            Subject::Column(rows, property) => {
                now(rows).map(|rows| Subject::Column(rows, *property))
            }
            Subject::Rule(rows, name) => now(rows).map(|rows| Subject::Rule(rows, name.clone())),
            Subject::Index(_)
            | Subject::Sequence(_)
            | Subject::View(_)
            | Subject::Type(_)
            | Subject::Schema(_) => None,
        }
    }
}

/// The catalog after `held`, in which `tables` have no row and are else as they
/// were, and the sequences of their columns, each with the one in its place: that
/// goes on from where the other came to.
///
/// # Errors
///
/// [`Undeclared::Busy`] when someone changes one of them, or [`Undeclared::Missing`],
/// and when no number is left for a label or an index.
pub fn remade<E>(
    held: &Catalog,
    tables: &BTreeSet<Rows>,
) -> Result<(Catalog, Vec<[Sequence; 2]>), E>
where
    E: From<Undeclared> + From<Unnamed> + From<Unindexed>,
{
    let mut next = held.clone();
    let at = held.version.saturating_add(1);
    let mut anew = Anew(BTreeMap::new());
    for rows in tables {
        let name = held.called(*rows);
        let _settled = held.tables.settled_one(*rows, &name)?;
        let labels = next.labels_of(*rows);
        labels.discard(rows.number(), at);
        let _new = labels.learn(&name)?;
        let now = match rows {
            Rows::Nodes(_) => next.node_label(&name).map(Rows::Nodes),
            Rows::Edges(_) => next.edge_label(&name).map(Rows::Edges),
        };
        let now = now.ok_or(Undeclared::Missing(name))?;
        let _none = anew.0.insert(*rows, now);
        if let (Rows::Edges(before), Rows::Edges(now)) = (*rows, now) {
            Arc::make_mut(&mut next.layouts).follow([before, now]);
        }
    }
    let busy = |carriers| Undeclared::Busy(held.called(Rows::under(carriers)));
    let indexes = held.indexes.remade(|carriers| anew.carriers(carriers));
    let indexes = indexes?.map_err(busy)?;
    let (made, numbered) = anew.tables(&held.tables);
    let subjects = held.comments.iter();
    let subjects =
        subjects.filter_map(|(subject, _)| Some([subject.clone(), anew.subject(subject)?]));
    for [before, now] in subjects {
        next = next.retold([&before, &now]);
    }
    Ok((next.tabled(made, &indexes), numbered))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::remade;
    use crate::catalog::index::{Phase, Sharing};
    use crate::catalog::table::alteration::tests::{begun, counting, done};
    use crate::catalog::table::comment::Subject;
    use crate::catalog::table::preset::Filling;
    use crate::catalog::table::rows::Discarded;
    use crate::catalog::table::{Rows, Undeclared};
    use crate::catalog::{Catalog, Name};

    /// Why tables were not made anew.
    #[derive(Debug, PartialEq, Eq)]
    struct Why(String);

    impl<E: std::error::Error> From<E> for Why {
        fn from(error: E) -> Self {
            Self(error.to_string())
        }
    }

    fn name(text: &str) -> Name {
        Name::new(text).unwrap()
    }

    /// `catalog` with an index called `named` of what `rows` have under `property`.
    fn indexed(catalog: &Catalog, rows: Rows, (named, property): (&str, &str)) -> Catalog {
        let by = catalog.property(&name(property)).unwrap();
        let of = (rows.carriers(), by);
        let (building, id) = catalog.index(&name(named), of, Sharing::Many).unwrap();
        building.advance(id, Phase::Ready).unwrap()
    }

    #[test]
    fn a_table_that_is_made_anew_is_the_same_by_other_numbers() {
        let mut held = Catalog::default();
        let mut tables = Vec::new();
        for sql in [
            "CREATE TABLE home (id SERIAL PRIMARY KEY, name TEXT)",
            "CREATE TABLE pet (at INT CONSTRAINT lives REFERENCES home)",
            "CREATE EDGE TABLE near (FROM home TO home, far INT STORAGE INLINE)",
            "CREATE TABLE apart (id INT DEFAULT nextval('home_id_seq'))",
        ] {
            let (next, rows) = done(&held, sql);
            held = next;
            tables.push(rows);
        }
        held = counting(&held, "CREATE SEQUENCE of_pets OWNED BY pet.at");
        let [home, pet, near, apart] = tables[..] else {
            panic!("four are made");
        };
        held = indexed(&held, home, ("by_name", "name"));
        held = indexed(&held, near, ("by_far", "far"));
        held = indexed(&held, apart, ("by_id", "id"));
        let far = held.property(&name("far")).unwrap();
        for (subject, said) in [
            (Subject::Table(home), "a table"),
            (Subject::Column(near, far), "a column"),
            (Subject::Rule(pet, name("lives")), "a rule"),
            (Subject::Table(apart), "another"),
        ] {
            held = held.remark(&subject, Some(said)).unwrap();
        }

        let going = BTreeSet::from([home, pet, near]);
        let (next, numbered) = remade::<Why>(&held, &going).unwrap();
        assert_eq!(Catalog::decode(&next.encode().unwrap()).unwrap(), next);
        assert_eq!(next.version(), held.version() + 1);
        assert!(next.mark() > held.mark() && next.concerns(&held));
        let gone: BTreeSet<_> = next.discarded().map(Discarded::rows).collect();
        assert_eq!(gone, going);

        let now = |called: &str| next.rows_called(&name(called)).unwrap();
        for (before, called) in [(home, "home"), (pet, "pet"), (near, "near")] {
            assert_ne!(now(called), before);
            assert_eq!(next.table(before), None);
        }
        assert_eq!(now("apart"), apart);
        let (Rows::Nodes(at), Rows::Edges(edges)) = (now("home"), now("near")) else {
            panic!("they are what they were");
        };
        let lives = next.table(now("pet")).unwrap().references();
        assert_eq!(lives.first().unwrap().to(), at);
        assert_eq!(next.table(now("near")).unwrap().ends(), [(at, at)]);
        let Rows::Edges(edges_before) = near else {
            panic!("edges are");
        };
        let layouts = [&next.layouts, &held.layouts];
        assert!(layouts[0].get(edges).is_some());
        assert_eq!(layouts[0].get(edges), layouts[1].get(edges_before));

        // What counts by a sequence does so on, and it goes with the column.
        let own = next.sequence("home_id_seq").unwrap();
        assert_eq!(numbered, [[held.sequence("home_id_seq").unwrap(), own]]);
        let column = next.table(apart).unwrap().columns().first().unwrap();
        assert_eq!(column.filling(), Some(Filling::Next(own)));
        let (_, of_pets) = next.separate().next().unwrap();
        assert_eq!(of_pets.owner().map(|(rows, _)| rows), Some(now("pet")));

        // Indexes go by the names that they had, those of others as they were.
        for (called, of) in [("by_name", now("home")), ("by_far", now("near"))] {
            let (id, index) = next.indexes().named(&name(called)).unwrap();
            assert_eq!(index.carriers(), of.carriers());
            assert_eq!(index.phase(), Phase::Ready);
            assert_ne!(held.index_called(&name(called), None), Some(id));
        }
        let kept = name("by_id");
        assert_eq!(
            next.index_called(&kept, None),
            held.index_called(&kept, None)
        );
        let ending = next.ending();
        assert_eq!(ending.len(), 2);
        for id in ending {
            assert_eq!(next.indexes().get(id).unwrap().phase(), Phase::Gone);
        }

        let said: Vec<_> = next.comments().collect();
        let wanted = [
            (Subject::Table(now("home")), "a table"),
            (Subject::Table(apart), "another"),
            (Subject::Column(now("near"), far), "a column"),
            (Subject::Rule(now("pet"), name("lives")), "a rule"),
        ];
        assert_eq!(said.len(), wanted.len());
        for (subject, text) in &wanted {
            assert!(said.contains(&(subject, *text)), "{text}");
        }
    }

    #[test]
    fn a_table_that_someone_changes_is_not_made_anew() {
        let (held, home) = done(&Catalog::default(), "CREATE TABLE home (name TEXT)");
        let busy = Err(Why::from(Undeclared::Busy(name("home"))));
        let anew = |catalog: &Catalog| remade::<Why>(catalog, &[home].into()).map(|_| ());
        assert_eq!(anew(&held), Ok(()));
        let (leaving, _) = begun(&held, "DROP TABLE home");
        assert_eq!(anew(&leaving.unwrap()), busy);
        let by = (home.carriers(), held.property(&name("name")).unwrap());
        let (building, id) = held.index(&name("i"), by, Sharing::Many).unwrap();
        assert_eq!(anew(&building), busy);
        let going = building.advance(id, Phase::Leaving).unwrap();
        assert_eq!(anew(&going), Ok(()), "what goes does so");
    }
}
