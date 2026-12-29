//! The schemas that there are, and in which of them names are looked for that
//! do not say theirs.

use leaph_sql::catalog::Namespace;
use oleaph_gql::qualified;

use crate::object::Oid;

/// What makes an expression after it a query.
const ASKING: &str = "SELECT ";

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

    /// The one called `name`.
    pub(crate) fn called(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|home| home.name() == name)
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

/// The schemas that a connection finds names in without their schema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Searched(Vec<Home>);

impl Default for Searched {
    fn default() -> Self {
        Self(vec![Home::Public])
    }
}

impl Searched {
    /// Those that `path`, the setting `search_path`, names, in its order: what
    /// there is none of is passed over.
    #[must_use]
    pub fn of(path: &str) -> Self {
        let names = path.split(',').map(|name| {
            let name = name.trim();
            let bare = name
                .strip_prefix('"')
                .and_then(|name| name.strip_suffix('"'));
            bare.map_or_else(|| name.to_ascii_lowercase(), str::to_owned)
        });
        let homes = names.filter_map(|name| Home::called(&name));
        Self(homes.collect())
    }

    /// The first of them, which is what `current_schema` tells.
    #[must_use]
    pub fn current(&self) -> Option<&'static str> {
        self.0.first().map(|home| home.name())
    }

    /// Whether what is in `home` is found without that being said.
    pub(crate) fn has(&self, home: Home) -> bool {
        home == Home::System || self.0.contains(&home)
    }

    /// `query` as a statement needs it, where nothing says which schema the
    /// names in it are of.
    pub(crate) fn asked(&self, query: String) -> String {
        if self.has(Home::Public) {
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

    /// `name`, which is in `home`, as a statement needs it.
    pub(crate) fn spoken(&self, home: Home, name: &str) -> String {
        if self.has(home) {
            name.to_owned()
        } else {
            format!("{}.{name}", home.name())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Home, Searched};

    #[test]
    fn what_was_written_says_its_schemas_where_none_is_looked_in() {
        let (all, none) = (Searched::default(), Searched::of(""));
        for (written, whole) in [
            ("m = 'ok'::mood", "m = 'ok'::public.mood"),
            ("a > 1", "a > 1"),
            ("no expression", "no expression"),
        ] {
            assert_eq!(none.expressed(written), whole);
            assert_eq!(all.expressed(written), written);
        }
        let query = "SELECT * FROM t".to_owned();
        assert_eq!(all.asked(query.clone()), query);
        assert_eq!(none.asked(query), "SELECT * FROM public.t");
    }

    #[test]
    fn a_path_says_where_names_are_looked_for() {
        for (path, current, spoken) in [
            ("\"$user\", public", Some("public"), "t"),
            ("PUBLIC", Some("public"), "t"),
            ("pg_catalog, \"public\"", Some("pg_catalog"), "t"),
            ("", None, "public.t"),
            ("\"Public\", other", None, "public.t"),
            ("information_schema", Some("information_schema"), "public.t"),
        ] {
            let searched = Searched::of(path);
            assert_eq!(searched.current(), current, "{path}");
            assert_eq!(searched.spoken(Home::Public, "t"), spoken, "{path}");
            assert_eq!(searched.spoken(Home::System, "t"), "t", "{path}");
        }
        assert_eq!(Searched::default(), Searched::of("public"));
    }
}
