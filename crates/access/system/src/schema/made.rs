//! How what a catalog declares becomes what `PostgreSQL` would keep.

use lara_graph::NodeLabel;
use oleaph_gql::{
    Carriers, Catalog, Column as Declared, End, Filling as Given, Giving, Index as Indexed,
    IndexId, Need, Phase, Rows, Sharing, Table, Uuids,
};

use super::Home;
use super::column::{Column, Filling, Identity};
use super::constraint::{Constraint, Rule};
use super::index::{Index, Role};
use super::relation::{Relation, Shape};
use super::sequence::{Sequence, Tie};
use crate::kind::Kind;
use crate::object::{Oid, Sort};
use crate::said::{self, literal, quoted};
use crate::scalar::Scalar;

/// The columns of an edge that say its ends.
const ENDS: [&str; 2] = ["src", "dst"];

/// A table that is declared.
#[derive(Debug, Clone, Copy)]
struct Source<'c> {
    catalog: &'c Catalog,
    rows: Rows,
    table: &'c Table,
}

/// The relations that `catalog` declares, and what their rows keep to.
pub(super) fn made(catalog: &Catalog) -> (Vec<Relation>, Vec<Constraint>) {
    let tables = catalog.standing().map(|(rows, table)| Source {
        catalog,
        rows,
        table,
    });
    let mut relations = Vec::new();
    let mut constraints = Vec::new();
    for table in tables {
        // There are too few to be left out.
        let Some(made) = table.relations() else {
            continue;
        };
        constraints.extend(table.constraints());
        relations.extend(made);
    }
    (relations, constraints)
}

impl<'c> Source<'c> {
    /// The table of the vertices that carry `label`.
    fn of(catalog: &'c Catalog, label: NodeLabel) -> Option<Self> {
        let rows = Rows::Nodes(label);
        let mut standing = catalog.standing();
        let (_, table) = standing.find(|(other, _)| *other == rows)?;
        Some(Self {
            catalog,
            rows,
            table,
        })
    }

    fn id(&self) -> Option<Oid> {
        Oid::of(Sort::Table, self.rows, 0)
    }

    fn name(&self) -> String {
        self.catalog.called(self.rows).as_str().to_owned()
    }

    /// What it is known by, and its name.
    fn known(&self) -> Option<(Oid, String)> {
        Some((self.id()?, self.name()))
    }

    /// What `declared` is called.
    fn property(&self, declared: &Declared) -> String {
        let name = self.catalog.property_called(declared.property());
        name.as_str().to_owned()
    }

    /// How many columns come before those that are declared.
    const fn before(&self) -> usize {
        match self.rows {
            Rows::Nodes(_) => 0,
            Rows::Edges(_) => ENDS.len(),
        }
    }

    /// The tables that the edges go from and to, where that is one each.
    fn ends(&self) -> Option<[Self; 2]> {
        let [(from, to)] = self.table.ends() else {
            return None;
        };
        Some([Self::of(self.catalog, *from)?, Self::of(self.catalog, *to)?])
    }

    /// The column that tells its rows apart.
    fn key(&self) -> Option<Column> {
        let key = self.table.key()?;
        let mut columns = self.declared();
        columns.find_map(|(column, declared)| (declared.property() == key).then_some(column))
    }

    /// Its columns that are declared.
    fn declared(&self) -> impl Iterator<Item = (Column, &'c Declared)> + use<'c> {
        let source = *self;
        let columns = self.table.columns().iter().enumerate();
        columns.filter_map(move |(nth, declared)| {
            let kind = Kind::of(declared.kind());
            let number = nth.checked_add(source.before())?.checked_add(1)?;
            let number = i16::try_from(number).ok()?;
            let column = Column::new(number, source.property(declared), kind);
            let column = column.needed(match declared.need() {
                Need::Optional if source.table.key() == Some(declared.property()) => Need::Required,
                need @ (Need::Optional | Need::Required) => need,
            });
            let filling = declared.filling();
            let filling = filling.and_then(|given| source.filling((nth, declared), given, kind));
            Some((column.filled(filling), declared))
        })
    }

    /// What a row has in `declared`, the `nth` column, that says nothing.
    fn filling(
        &self,
        (nth, declared): (usize, &Declared),
        given: Given<'_>,
        kind: Kind,
    ) -> Option<Filling> {
        let says = match given {
            Given::Written(expression) => said::default(expression, kind),
            Given::Number(Giving::Refused) => return Some(Filling::Identity(Identity::Always)),
            Given::Number(Giving::Identity) => return Some(Filling::Identity(Identity::Default)),
            Given::Number(Giving::Free) => {
                let sequence = quoted(&self.sequence(declared));
                format!("nextval({}::regclass)", literal(&sequence))
            }
            Given::Uuid(Uuids::Random) => "gen_random_uuid()".to_owned(),
            Given::Uuid(Uuids::Timely) => "uuidv7()".to_owned(),
        };
        let id = Oid::of(Sort::Filling, self.rows, nth)?;
        Some(Filling::Default(id, says))
    }

    /// What the sequence is called that numbers `declared`.
    fn sequence(&self, declared: &Declared) -> String {
        format!("{}_{}_seq", self.name(), self.property(declared))
    }

    /// The columns that say the ends of an edge: each has the key of a row of
    /// the table that is there.
    fn linking(&self) -> Vec<Column> {
        if self.before() == 0 {
            return Vec::new();
        }
        let ends = self.ends();
        let columns = (1..).zip(ENDS).enumerate();
        let columns = columns.map(|(nth, (number, name))| {
            let end = ends.as_ref().and_then(|ends| ends.get(nth));
            let key = end.and_then(Self::key);
            let kind = key.map_or(Kind::one(Scalar::Int8), |key| key.kind());
            Column::new(number, name.to_owned(), kind).needed(Need::Required)
        });
        columns.collect()
    }

    /// It, with its indexes and sequences.
    fn relations(&self) -> Option<Vec<Relation>> {
        let row = Oid::of(Sort::Row, self.rows, 0)?;
        let rows = Oid::of(Sort::Row, self.rows, 1)?;
        let own = self.declared().map(|(column, _)| column);
        let columns = self.linking().into_iter().chain(own).collect();
        let table = Relation::new(
            self.known()?,
            Home::Public,
            columns,
            Shape::Table(row, rows),
        );
        let indexes = self.catalog.each_index();
        let indexes = indexes.filter_map(|(id, index)| self.index(id, index));
        let relations = std::iter::once(table).chain(indexes);
        Some(relations.chain(self.sequences()).collect())
    }

    /// `index`, which has the number `id`, if it is of this and in use.
    fn index(&self, id: IndexId, index: &Indexed) -> Option<Relation> {
        if !matches!(index.phase(), Phase::Building | Phase::Ready) {
            return None;
        }
        let end = match (index.carriers(), self.rows) {
            (Carriers::Nodes(label), Rows::Nodes(own)) if label == own => None,
            (Carriers::Edges(label), Rows::Edges(own)) if label == own => None,
            (Carriers::EdgesAt(End::From, label), Rows::Edges(own)) if label == own => Some(0),
            (Carriers::EdgesAt(End::To, label), Rows::Edges(own)) if label == own => Some(1),
            _ => return None,
        };
        let mut declared = self.declared();
        let (column, of) = declared.find(|(_, of)| of.property() == index.property())?;
        let name = index.name().as_str().to_owned();
        let end = end.and_then(|end| self.linking().into_iter().nth(end));
        let columns: Vec<_> = end.into_iter().chain([column]).collect();
        let role = if !self.is_kept(index, of) {
            Role::Finds
        } else if self.table.key() == Some(index.property()) {
            Role::Primary
        } else {
            Role::Unique
        };
        let own = (1..).zip(&columns);
        let own = own.map(|(nth, one)| Column::new(nth, one.name().to_owned(), one.kind()));
        let own = own.collect();
        let index = Index::new(self.known()?, columns, role, index.clone());
        let known = (Oid::of_index(id)?, name);
        Some(Relation::new(known, Home::Public, own, Shape::Index(index)))
    }

    /// Whether `index` is there because `declared` says that no two rows have
    /// the same.
    fn is_kept(&self, index: &Indexed, declared: &Declared) -> bool {
        let name = self.catalog.constraint(self.rows, declared.property());
        declared.sharing() == Sharing::One && name.is_ok_and(|name| name == *index.name())
    }

    /// What numbers its rows.
    fn sequences(&self) -> impl Iterator<Item = Relation> {
        let columns = self.declared().enumerate();
        columns.filter_map(|(nth, (column, declared))| {
            let tie = match declared.filling()? {
                Given::Number(Giving::Free) => Tie::Loose,
                Given::Number(Giving::Refused | Giving::Identity) => Tie::Fast,
                Given::Written(_) | Given::Uuid(_) => return None,
            };
            let of = (self.id()?, column.number());
            let sequence = Sequence::new(of, column.kind(), tie);
            let known = (
                Oid::of(Sort::Sequence, self.rows, nth)?,
                self.sequence(declared),
            );
            let shape = Shape::Sequence(sequence);
            Some(Relation::new(known, Home::Public, Vec::new(), shape))
        })
    }

    /// The constraint that has the column known by `property` tell rows apart
    /// or be of one row alone, and the index that sees to it.
    fn unique(&self, nth: usize, declared: &Declared) -> Option<((Oid, String), Oid)> {
        let name = self.catalog.constraint(self.rows, declared.property());
        let name = name.ok()?;
        let (index, _) = self.catalog.index_named(&name)?;
        let id = Oid::of(Sort::Constraint, self.rows, nth)?;
        Some(((id, name.as_str().to_owned()), Oid::of_index(index)?))
    }

    /// What its rows keep to.
    fn constraints(&self) -> Vec<Constraint> {
        let own = self.declared().enumerate();
        let own = own.filter_map(|(nth, (column, declared))| {
            let rule = match declared.sharing() {
                Sharing::Many => return None,
                Sharing::One if self.table.key() == Some(declared.property()) => Rule::Primary,
                Sharing::One => Rule::Unique,
            };
            let (known, index) = self.unique(nth, declared)?;
            Some(Constraint::new(known, self.known()?, column, (index, rule)))
        });
        own.chain(self.references()).collect()
    }

    /// What has the ends of its edges be rows of other tables.
    fn references(&self) -> impl Iterator<Item = Constraint> {
        let ends = self.ends().into_iter().flatten().enumerate();
        let columns = self.linking().into_iter();
        ends.zip(columns).filter_map(|((nth, end), column)| {
            let key = end.key()?;
            let mut declared = end.declared().enumerate();
            let (at, (_, of)) = declared.find(|(_, (other, _))| *other == key)?;
            let ((_, by), index) = end.unique(at, of)?;
            let known = (
                Oid::of(Sort::Reference, self.rows, nth)?,
                format!("{}_{}_fkey", self.name(), column.name()),
            );
            let rule = Rule::Refers {
                to: end.known()?,
                key,
                by,
                orphan: self.table.orphan(),
            };
            Some(Constraint::new(known, self.known()?, column, (index, rule)))
        })
    }
}
