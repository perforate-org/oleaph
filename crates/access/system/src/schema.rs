//! What a catalog declares, as `PostgreSQL` would keep it.

pub(crate) mod class;
pub(crate) mod column;
pub(crate) mod comment;
pub(crate) mod constraint;
pub(crate) mod enumerated;
pub(crate) mod index;
pub(crate) mod made;
pub(crate) mod privilege;
pub(crate) mod relation;
pub(crate) mod sequence;
pub(crate) mod view;

use std::sync::LazyLock;

use leaph_sql::catalog::{Namespace, SystemTable, tables};
use oleaph_gql::{Catalog, Rows, Subject};

use self::column::Column;
use self::comment::{Comment, Shelf};
use self::constraint::Constraint;
use self::enumerated::Enumerated;
use self::privilege::Privileges;
use self::relation::{Relation, Shape};
use self::view::View;
use crate::kind::Kind;
use crate::object::{Oid, Sort};
use crate::roles::{Roles, Standing};

/// The schema that something is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Home {
    /// `public`, where all that is declared is.
    Public,
    /// `pg_catalog`
    System,
    /// `information_schema`
    Information,
    /// `pg_toast`, where nothing is: `PostgreSQL` always has it.
    Toast,
}

impl Home {
    /// All there are.
    pub(crate) const ALL: [Self; 4] = [Self::Public, Self::System, Self::Information, Self::Toast];

    /// Its name.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::System => Namespace::System.name(),
            Self::Information => Namespace::Information.name(),
            Self::Toast => "pg_toast",
        }
    }

    /// What it is known by.
    pub(crate) const fn oid(self) -> Oid {
        Oid::new(match self {
            Self::Public => 2200,
            Self::System => 11,
            Self::Information => 13256,
            Self::Toast => 99,
        })
    }
}

/// How rows are kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Method {
    /// Those of a table.
    Heap,
    /// The entries of an index, in their order.
    Btree,
    /// The words of texts.
    Words,
}

impl Method {
    /// What it is known by.
    pub(crate) const fn oid(self) -> Oid {
        Oid::new(match self {
            Self::Heap => 2,
            Self::Btree => 403,
            // PostgreSQL has none: the last number that it keeps for itself.
            Self::Words => 16_383,
        })
    }

    /// Its name.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Heap => "heap",
            Self::Btree => "btree",
            Self::Words => "bm25",
        }
    }
}

/// The tables of the system that `PostgreSQL` keeps, with what it knows them
/// by. The other ones are views.
const KEPT: [(&str, u32); 64] = [
    ("pg_default_acl", 826),
    ("pg_tablespace", 1213),
    ("pg_shdepend", 1214),
    ("pg_type", 1247),
    ("pg_attribute", 1249),
    ("pg_proc", 1255),
    ("pg_class", 1259),
    ("pg_authid", 1260),
    ("pg_auth_members", 1261),
    ("pg_database", 1262),
    ("pg_foreign_server", 1417),
    ("pg_user_mapping", 1418),
    ("pg_sequence", 2224),
    ("pg_foreign_data_wrapper", 2328),
    ("pg_shdescription", 2396),
    ("pg_aggregate", 2600),
    ("pg_am", 2601),
    ("pg_amop", 2602),
    ("pg_amproc", 2603),
    ("pg_attrdef", 2604),
    ("pg_cast", 2605),
    ("pg_constraint", 2606),
    ("pg_conversion", 2607),
    ("pg_depend", 2608),
    ("pg_description", 2609),
    ("pg_index", 2610),
    ("pg_inherits", 2611),
    ("pg_language", 2612),
    ("pg_largeobject", 2613),
    ("pg_namespace", 2615),
    ("pg_opclass", 2616),
    ("pg_operator", 2617),
    ("pg_rewrite", 2618),
    ("pg_statistic", 2619),
    ("pg_trigger", 2620),
    ("pg_opfamily", 2753),
    ("pg_db_role_setting", 2964),
    ("pg_largeobject_metadata", 2995),
    ("pg_extension", 3079),
    ("pg_foreign_table", 3118),
    ("pg_policy", 3256),
    ("pg_partitioned_table", 3350),
    ("pg_statistic_ext", 3381),
    ("pg_init_privs", 3394),
    ("pg_statistic_ext_data", 3429),
    ("pg_collation", 3456),
    ("pg_event_trigger", 3466),
    ("pg_enum", 3501),
    ("pg_range", 3541),
    ("pg_transform", 3576),
    ("pg_shseclabel", 3592),
    ("pg_seclabel", 3596),
    ("pg_ts_dict", 3600),
    ("pg_ts_parser", 3601),
    ("pg_ts_config", 3602),
    ("pg_ts_config_map", 3603),
    ("pg_ts_template", 3764),
    ("pg_replication_origin", 6000),
    ("pg_subscription", 6100),
    ("pg_subscription_rel", 6102),
    ("pg_publication", 6104),
    ("pg_publication_rel", 6106),
    ("pg_publication_namespace", 6237),
    ("pg_parameter_acl", 6243),
];

/// What the numbers of the views of the system begin at.
const VIEWS: u32 = 12_000;

/// The tables of the system themselves, which it tells of as well.
static SYSTEM: LazyLock<Vec<Relation>> = LazyLock::new(|| {
    let numbered = (VIEWS..).zip(tables());
    numbered.map(|(number, table)| own(number, table)).collect()
});

/// `table` of the system, which is known by `number` if it is a view.
fn own(number: u32, table: &SystemTable) -> Relation {
    let home = match table.namespace() {
        Namespace::System => Home::System,
        Namespace::Information => Home::Information,
    };
    let columns = (1..).zip(table.columns());
    let columns =
        columns.map(|(nth, (name, kind))| Column::new(nth, (*name).to_owned(), Kind::from(*kind)));
    let mut kept = KEPT.iter();
    let kept = kept.find(|(name, _)| home == Home::System && *name == table.name());
    let (id, shape) = kept.map_or_else(
        || (number, Shape::View(View::default())),
        |(_, id)| (*id, Shape::Table(Oid::NONE, Oid::NONE)),
    );
    let known = (Oid::new(id), table.name().to_owned());
    Relation::new(known, home, columns.collect(), shape)
}

/// What there is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Schema {
    enumerated: Vec<Enumerated>,
    declared: Vec<Relation>,
    constraints: Vec<Constraint>,
    comments: Vec<Comment>,
    privileges: Privileges,
}

impl Schema {
    /// What `catalog` declares, and who of `roles` may do what with it by
    /// `standing`.
    pub(crate) fn of(catalog: &Catalog, standing: &Standing, roles: &Roles) -> Self {
        let enumerated: Vec<_> = catalog.types().filter_map(Enumerated::new).collect();
        let (declared, constraints) = made::made(catalog, &enumerated);
        let mut made = Self {
            enumerated,
            declared,
            constraints,
            comments: Vec::new(),
            privileges: Privileges::of(catalog, standing, roles),
        };
        let comments = catalog.comments();
        let comments = comments.filter_map(|(subject, text)| {
            let (shelf, on) = made.place(subject, catalog)?;
            Some(Comment::new(shelf, on, text))
        });
        made.comments = comments.collect();
        made
    }

    /// Where the system tells of `subject`, which `catalog` declares, and which
    /// column it is, or 0; `None` when it does not.
    fn place(&self, subject: &Subject, catalog: &Catalog) -> Option<(Shelf, (Oid, i16))> {
        let table = |rows: Rows| Oid::of(Sort::Table, rows, 0);
        let relation = |id: Option<Oid>| Some((Shelf::Relations, (self.relation(id?)?.id(), 0)));
        match subject {
            Subject::Table(rows) => relation(table(*rows)),
            Subject::Column(rows, property) => {
                let table = self.relation(table(*rows)?)?;
                let name = catalog.property_called(*property);
                let mut columns = table.columns().iter();
                let column = columns.find(|column| column.name() == name.as_str())?;
                Some((Shelf::Relations, (table.id(), column.number())))
            }
            Subject::Rule(rows, name) => {
                let table = table(*rows)?;
                let mut constraints = self.constraints.iter();
                let id = constraints.find_map(|one| one.found(table, name.as_str()))?;
                Some((Shelf::Constraints, (id, 0)))
            }
            Subject::Index(id) => relation(Oid::of_index(*id)),
            Subject::Sequence(name) | Subject::View(name) => {
                let found = self.named(Some(Home::Public), name.as_str());
                relation(found.map(Relation::id))
            }
            Subject::Type(name) => {
                let mut types = self.enumerated.iter();
                let found = types.find(|one| one.name() == name.as_str())?;
                Some((Shelf::Types, (found.ids().0, 0)))
            }
        }
    }

    /// What is said of what is declared.
    pub(crate) fn comments(&self) -> &[Comment] {
        &self.comments
    }

    /// The enumerated types that are declared.
    pub(crate) fn enumerated(&self) -> &[Enumerated] {
        &self.enumerated
    }

    /// Who may do what with the tables who does not own them.
    pub(crate) const fn privileges(&self) -> &Privileges {
        &self.privileges
    }

    /// What is declared.
    pub(crate) fn declared(&self) -> &[Relation] {
        &self.declared
    }

    /// That, and the tables of the system.
    pub(crate) fn relations(&self) -> impl Iterator<Item = &Relation> {
        self.declared.iter().chain(&*SYSTEM)
    }

    /// The one known by `id`.
    pub(crate) fn relation(&self, id: Oid) -> Option<&Relation> {
        self.relations().find(|relation| relation.id() == id)
    }

    /// The one called `name`, in `place` or, without that, where names are
    /// looked for that do not say.
    pub(crate) fn named(&self, place: Option<Home>, name: &str) -> Option<&Relation> {
        let homes = place.map_or_else(|| vec![Home::System, Home::Public], |home| vec![home]);
        homes.into_iter().find_map(|home| {
            let mut relations = self.relations();
            relations.find(|relation| relation.home() == home && relation.name() == name)
        })
    }

    /// What the rows of its tables keep to.
    pub(crate) fn constraints(&self) -> &[Constraint] {
        &self.constraints
    }
}
