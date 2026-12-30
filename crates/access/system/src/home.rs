//! The schemas that there are, and in which of them names are looked for that
//! do not say theirs.

use std::sync::Arc;

use leaph_sql::catalog::Namespace;
use oleaph_gql::{Catalog, Name, PUBLIC, Path, qualified};

use crate::object::Oid;
use crate::said::{Naming, quoted};

/// What makes an expression after it a query.
const ASKING: &str = "SELECT ";

/// The schema that something is in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Home {
    /// `public`, where all is that is declared and does not say another.
    Public,
    /// `pg_catalog`
    System,
    /// `information_schema`
    Information,
    /// `pg_toast`, where nothing is: `PostgreSQL` always has it.
    Toast,
    /// One that is declared, by what it is known by and its name.
    Made(Oid, Arc<str>),
}

impl Home {
    /// All there are in `catalog`.
    pub(crate) fn all(catalog: &Catalog) -> Vec<Self> {
        let made = catalog.schemas();
        let made = made.filter_map(|(name, since)| {
            // There are too few changes to leave one out.
            Some(Self::Made(Oid::since(since)?, name.as_str().into()))
        });
        let own = [Self::Public, Self::System, Self::Information, Self::Toast];
        own.into_iter().chain(made).collect()
    }

    /// Its name.
    pub(crate) fn name(&self) -> &str {
        match self {
            Self::Public => PUBLIC,
            Self::System => Namespace::System.name(),
            Self::Information => Namespace::Information.name(),
            Self::Toast => "pg_toast",
            Self::Made(_, name) => name,
        }
    }

    /// What it is known by.
    pub(crate) const fn oid(&self) -> Oid {
        match self {
            Self::Public => Oid::new(2200),
            Self::System => Oid::new(11),
            Self::Information => Oid::new(13256),
            Self::Toast => Oid::new(99),
            Self::Made(id, _) => *id,
        }
    }

    /// Whether what is in it is declared.
    pub(crate) const fn is_open(&self) -> bool {
        matches!(self, Self::Public | Self::Made(..))
    }
}

/// What something is called, and in which schema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Placed {
    home: Home,
    name: String,
}

impl Placed {
    /// `name` in `home`.
    pub(crate) const fn new(home: Home, name: String) -> Self {
        Self { home, name }
    }

    /// Where what is called `name` in `catalog` is.
    pub(crate) fn of(name: &Name, catalog: &Catalog) -> Self {
        let (schema, own) = catalog.parts(name);
        let home = schema.and_then(|schema| {
            let mut homes = Home::all(catalog).into_iter();
            homes.find(|home| home.is_open() && home.name() == schema.as_str())
        });
        home.map_or_else(
            || Self::new(Home::Public, name.as_str().to_owned()),
            |home| Self::new(home, own.to_string()),
        )
    }

    /// The schema that it is in.
    pub(crate) const fn home(&self) -> &Home {
        &self.home
    }

    /// What it is called there.
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// How a statement says it wherever names are looked for.
    pub(crate) fn whole(&self) -> String {
        format!("{}.{}", quoted(self.home.name()), quoted(&self.name))
    }
}

/// The schemas that a connection finds names in without their schema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Searched(Vec<Home>);

impl Searched {
    /// Those of `homes` that `path` names, in its order.
    pub(crate) fn of(path: &Path, homes: &[Home]) -> Self {
        let found = path.names().filter_map(|name| {
            let mut homes = homes.iter();
            homes.find(|home| home.name() == name.as_str()).cloned()
        });
        Self(found.collect())
    }

    /// Where a name is looked for, one after another: in `pg_catalog` first, unless
    /// that is said to be elsewhere among them.
    pub(crate) fn homes(&self) -> impl Iterator<Item = &Home> {
        let first = (!self.0.contains(&Home::System)).then_some(&Home::System);
        first.into_iter().chain(&self.0)
    }

    /// Whether whatever is in `home` is found without that being said, as nothing
    /// before it can be called the same.
    fn leads_to(&self, home: &Home) -> bool {
        let first = self.0.iter().find(|one| one.is_open());
        *home == Home::System || first == Some(home)
    }

    /// `query` as a statement needs it, which says the schemas of all that is not in
    /// `public`.
    pub(crate) fn asked(&self, query: String) -> String {
        if self.leads_to(&Home::Public) {
            query
        } else {
            qualified(&query)
        }
    }

    /// The same of an expression that is `written` so.
    pub(crate) fn expressed(&self, written: &str) -> String {
        let query = self.asked(format!("{ASKING}{written}"));
        query.strip_prefix(ASKING).unwrap_or(written).to_owned()
    }

    /// `placed` as a statement needs it.
    pub(crate) fn spoken(&self, placed: &Placed) -> String {
        if self.leads_to(placed.home()) {
            quoted(placed.name())
        } else {
            placed.whole()
        }
    }

    /// The same, as `naming` has it.
    pub(crate) fn worded(&self, placed: &Placed, naming: Naming) -> String {
        match naming {
            Naming::Whole => placed.whole(),
            Naming::Short => self.spoken(placed),
        }
    }
}

#[cfg(test)]
mod tests {
    use oleaph_gql::Path;

    use super::{Home, Placed, Searched};
    use crate::object::Oid;

    /// Those that `path` names, where there is a schema `shop` as well.
    fn searched(path: &str) -> Searched {
        let shop = Home::Made(Oid::new(7), "shop".into());
        let homes = [Home::Public, Home::System, Home::Information, shop];
        Searched::of(&Path::of(path), &homes)
    }

    #[test]
    fn what_was_written_says_its_schemas_where_none_is_looked_in() {
        let (all, none) = (searched("public"), searched(""));
        for (written, whole) in [
            ("m = 'ok'::mood", "m = 'ok'::public.mood"),
            ("m = 'ok'::shop.mood", "m = 'ok'::shop.mood"),
            ("a > 1", "a > 1"),
            ("no expression", "no expression"),
        ] {
            assert_eq!(none.expressed(written), whole);
            assert_eq!(all.expressed(written), written);
        }
        let query = "SELECT * FROM t".to_owned();
        assert_eq!(all.asked(query.clone()), query);
        assert_eq!(none.asked(query.clone()), "SELECT * FROM public.t");
        assert_eq!(
            searched("shop, public").asked(query),
            "SELECT * FROM public.t"
        );
    }

    #[test]
    fn a_path_says_where_names_are_looked_for() {
        for (path, homes, called) in [
            ("\"$user\", public", "pg_catalog public", ["t", "shop.t"]),
            ("PUBLIC", "pg_catalog public", ["t", "shop.t"]),
            (
                "pg_catalog, \"public\"",
                "pg_catalog public",
                ["t", "shop.t"],
            ),
            ("", "pg_catalog", ["public.t", "shop.t"]),
            ("\"Public\", other", "pg_catalog", ["public.t", "shop.t"]),
            (
                "shop, public, pg_catalog",
                "shop public pg_catalog",
                ["public.t", "t"],
            ),
            (
                "information_schema",
                "pg_catalog information_schema",
                ["public.t", "shop.t"],
            ),
        ] {
            let searched = searched(path);
            let names: Vec<_> = searched.homes().map(Home::name).collect();
            assert_eq!(names.join(" "), homes, "{path}");
            let shop = Home::Made(Oid::new(7), "shop".into());
            for (home, spoken) in [Home::Public, shop].into_iter().zip(called) {
                let placed = Placed::new(home, "t".to_owned());
                assert_eq!(searched.spoken(&placed), spoken, "{path}");
            }
            let own = Placed::new(Home::System, "t".to_owned());
            assert_eq!(searched.spoken(&own), "t", "{path}");
        }
    }
}
