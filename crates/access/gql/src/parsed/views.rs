//! What a statement in SQL means where some of the names in it are of views.

use std::collections::BTreeSet;
use std::{io, iter};

use leaph_gql::ast::{Enumeration, ValueType};
use leaph_sql::catalog::{Namespace, tables};
use leaph_sql::schema::Nullability;
use leaph_sql::{Domain, Knowledge, Naming, Parsed, Place, Placed, Routine, SqlError, View, Views};

use super::said;
use super::shape::Asks;
use super::text::{Language, Text};
use crate::catalog::Catalog;
use crate::catalog::name::{Name, PUBLIC, Path, TEMPORARY};
use crate::catalog::table::Need;
use crate::catalog::table::view::Virtuals;
use crate::catalog::table::view::lent::Lent;

/// The views and the enumerated types of a catalog, for a statement that looks for
/// names in the schemas of a path.
struct Named<'a> {
    catalog: &'a Catalog,
    text: &'a Text,
}

impl Named<'_> {
    /// Where something is that is called `own` in `schema`, by its whole name, unless
    /// there is no such schema.
    fn within(&self, schema: &Name, own: &str) -> Option<Placed> {
        if schema.as_str() == PUBLIC {
            return Some(Placed::own(own));
        }
        let lent = || self.text.views().lent()?.schema(schema);
        let schema = self.catalog.schema(schema).or_else(lent)?;
        Some(Placed::within(schema.as_str(), own))
    }

    /// Where what is called `name` is looked for that does not say its schema, unless
    /// there is none to look in.
    fn found(&self, name: &str, naming: Naming) -> Option<Placed> {
        if naming == Naming::Temporary {
            return self.within(&Name::new(TEMPORARY).ok()?, name);
        }
        let path = self.text.path();
        if naming == Naming::Called {
            let there = path.names().find_map(|schema| {
                let whole = schema.over(name).ok()?;
                let lent = self.text.views().lent();
                let mut all = lent.into_iter().chain([self.catalog]);
                let is_there = all.any(|catalog| catalog.has_functions(&whole));
                is_there.then(|| self.within(schema, name))?
            });
            if let Some(there) = there {
                return Some(there);
            }
        }
        if naming == Naming::There {
            let temporary = Name::new(TEMPORARY).ok();
            if let Some(there) = temporary.and_then(|schema| self.beside(&schema, name)) {
                return Some(there);
            }
            let there = |schema| {
                let there = self.within(schema, name);
                let there = there.filter(|_| self.has(schema, name));
                self.beside(schema, name).or(there)
            };
            if let Some(there) = path.names().find_map(there) {
                return Some(there);
            }
            // The system's own say no schema.
            if is_of_the_system(name) {
                return Some(Placed::own(name));
            }
        }
        // What nothing is called yet is said to be of the first.
        path.names().find_map(|schema| self.within(schema, name))
    }

    /// Where what only the text knows of is that is called `own` in `schema`, if there is
    /// anything.
    fn beside(&self, schema: &Name, own: &str) -> Option<Placed> {
        let name = schema.over(own).ok()?;
        if !self.text.views().has(&name) {
            return None;
        }
        Some(match schema.as_str() {
            PUBLIC => Placed::own(own),
            schema => Placed::within(schema, own),
        })
    }

    /// Whether anything is called `own` in `schema`.
    fn has(&self, schema: &Name, own: &str) -> bool {
        schema
            .over(own)
            .is_ok_and(|name| self.catalog.has_any(&name))
    }
}

/// Whether a table is called `name` that `pg_catalog` has.
fn is_of_the_system(name: &str) -> bool {
    let mut tables = tables().iter();
    tables.any(|table| table.namespace() == Namespace::System && table.name() == name)
}

impl Views for Named<'_> {
    fn view(&self, name: &str) -> Option<View> {
        let name = Name::new(name).ok()?;
        if let Some(view) = self.text.views().view(&name) {
            return Some(view);
        }
        let view = self.catalog.view(&name).map(|(_, view)| view.told());
        view.or_else(|| counted(&name, self.catalog))
    }

    fn enumeration(&self, name: &str) -> Option<Enumeration> {
        let name = Name::new(name).ok()?;
        if let Some(of) = self.text.views().enumeration(&name) {
            return Some(of);
        }
        let lent = || self.text.views().lent()?.enumerated(&name);
        let found = self.catalog.enumerated(&name).or_else(lent);
        found.map(|(_, of)| of.says().clone())
    }

    fn domain(&self, name: &str) -> Option<Domain> {
        let name = Name::new(name).ok()?;
        let lent = self.text.views().lent();
        let mut all = lent.into_iter().chain([self.catalog]);
        all.find_map(|catalog| domain(&name, catalog))
    }

    fn routines(&self, name: &str) -> Vec<Routine> {
        let Ok(name) = Name::new(name) else {
            return Vec::new();
        };
        let lent = self.text.views().lent();
        let lent = lent.filter(|lent| lent.has_functions(&name));
        let routines = lent.unwrap_or(self.catalog).routines(&name);
        routines.map(|(_, routine)| routine).collect()
    }

    fn columns(&self, table: &str) -> Option<Vec<(String, ValueType)>> {
        let rows = self.catalog.rows_called(&Name::new(table).ok()?)?;
        let columns = self.catalog.table(rows)?.columns().iter();
        let columns = columns.map(|column| {
            let name = self.catalog.property_called(column.property());
            (name.to_string(), column.kind().clone())
        });
        Some(columns.collect())
    }

    fn placed(&self, schema: Option<&str>, name: &str, naming: Naming) -> Place {
        let Some(schema) = schema else {
            let found = self.found(name, naming);
            return found.map_or(Place::Nowhere, Place::Host);
        };
        if naming == Naming::Temporary && schema != TEMPORARY {
            return Place::Nowhere;
        }
        let schema = Name::new(schema).ok();
        let found = schema.and_then(|schema| {
            let beside = self.beside(&schema, name);
            let beside = beside.filter(|_| naming == Naming::There);
            beside.or_else(|| self.within(&schema, name))
        });
        found.map_or(Place::Nowhere, Place::Host)
    }

    fn parameter(&self, name: &str) -> Option<ValueType> {
        self.text.type_of(name)
    }
}

/// Any enumerated type and any domain, and nothing of it, for a statement.
struct Unknown<'a> {
    text: &'a Text,
    /// The one function that it knows of, if it does of any.
    known: Option<&'a Routine>,
}

impl Views for Unknown<'_> {
    fn view(&self, _: &str) -> Option<View> {
        None
    }

    fn enumeration(&self, name: &str) -> Option<Enumeration> {
        Some(Enumeration::new(name.to_owned(), Vec::new()))
    }

    fn domain(&self, name: &str) -> Option<Domain> {
        let kind = ValueType::String {
            min_length: None,
            max_length: None,
        };
        let name = name.to_owned();
        Some(Domain::new(name, kind, Nullability::Nullable))
    }

    fn routines(&self, name: &str) -> Vec<Routine> {
        let known = self.known.filter(|known| known.name() == name);
        known.cloned().into_iter().collect()
    }

    fn knowledge(&self) -> Knowledge {
        Knowledge::Nothing
    }

    fn placed(&self, schema: Option<&str>, name: &str, naming: Naming) -> Place {
        Place::Host(match schema {
            _ if naming == Naming::Temporary => Placed::within(TEMPORARY, name),
            Some(schema) if schema != PUBLIC => Placed::within(schema, name),
            Some(_) | None => Placed::own(name),
        })
    }

    fn parameter(&self, name: &str) -> Option<ValueType> {
        self.text.type_of(name)
    }
}

/// What `text` says where nothing is known of the views, the enumerated types and
/// the schemas that it names: what it means by them is for [`by`] to say.
pub(crate) fn read(text: &Text) -> Result<Parsed, SqlError> {
    reading(text, None)
}

/// The same of `text` and of what the function `known` says, which it calls.
pub(crate) fn reading(text: &Text, known: Option<&Routine>) -> Result<Parsed, SqlError> {
    Parsed::with_views(text.as_str(), &Unknown { text, known })
}

/// `query`, which is SQL, where each table, view and enumerated type that it names
/// is said to be of the schema `public`.
#[must_use]
pub fn qualified(query: &str) -> String {
    let read = read(&Text::sql(query));
    read.map_or_else(
        |_| query.to_owned(),
        |parsed| parsed.mentions().qualified(query),
    )
}

/// What `text` means by the views, the enumerated types and the schemas of
/// `catalog`.
pub(super) fn by(text: &Text, catalog: &Catalog) -> Result<Parsed, SqlError> {
    let views = Named { catalog, text };
    let parsed = Parsed::with_views(text.as_str(), &views)?;
    Ok(match text.language() {
        Language::Counted => parsed.by_row(),
        Language::Gql | Language::Sql => parsed,
    })
}

/// The domain of `catalog` that is called `name`, for whoever reads a statement.
fn domain(name: &Name, catalog: &Catalog) -> Option<Domain> {
    let domains = catalog.domains();
    let (called, there) = domains.get(name)?;
    let chain = domains.chain(called);
    let is_needed = chain.iter().any(|one| one.need() == Need::Required);
    let nullability = if is_needed {
        Nullability::NotNull
    } else {
        Nullability::Nullable
    };
    let domain = Domain::new(called.to_string(), there.kind().clone(), nullability);
    let checks = chain.iter().flat_map(|one| one.checks());
    Some(checks.fold(domain, |domain, check| {
        domain.checking(check.name().to_string(), check.written().to_owned())
    }))
}

/// The one row that the sequence called `name` is to whoever reads it as a
/// table: its last number, and whether that was given or is the next one.
fn counted(name: &Name, catalog: &Catalog) -> Option<View> {
    if catalog.rows_called(name).is_some() {
        return None;
    }
    let steps = catalog.sequence(name.as_str())?.steps();
    let quoted = spelt(name, catalog).replace('\'', "''");
    let (start, by) = (steps.start(), steps.by());
    // One that was set to begin with an end of its own has the one before as its
    // last, which it never gives.
    let is_given = format!("n BETWEEN {} AND {}", steps.least(), steps.most());
    let query = format!(
        "SELECT CASE WHEN n IS NULL THEN {start} WHEN {is_given} THEN n ELSE n + {by} END \
         AS last_value, 0::bigint AS log_cnt, coalesce({is_given}, false) AS is_called \
         FROM (SELECT pg_sequence_last_value('{quoted}') AS n) AS counted"
    );
    let columns = ["last_value", "log_cnt", "is_called"].map(str::to_owned);
    Some(View::new(query, columns.into()))
}

/// How SQL writes that something of `catalog` is called `name`, whatever that is and
/// wherever names are looked for.
pub(super) fn spelt(name: &Name, catalog: &Catalog) -> String {
    let (schema, own) = catalog.parts(name);
    let schema = schema.as_ref().map_or(PUBLIC, Name::as_str);
    let [schema, own] = [schema, own.as_str()].map(|part| part.replace('"', "\"\""));
    format!("\"{schema}\".\"{own}\"")
}

/// Whether `text`, which is SQL, has `label` in quotes.
pub(super) fn quotes(text: &str, label: &str) -> bool {
    let quoted = format!("'{}'", label.replace('\'', "''"));
    text.contains(&quoted)
}

/// What `parsed` names that may be a table or a view, wherever in `path` that is.
pub(crate) fn sources(parsed: &Parsed, path: &Path) -> BTreeSet<Name> {
    placed(parsed.mentions().tables(), path)
}

/// Whether `text`, which reads as `parsed`, may name a view of `catalog`, or a function.
pub(super) fn has_views(text: &Text, parsed: &Parsed, catalog: &Catalog) -> bool {
    let sources = sources(parsed, text.path());
    sources.iter().any(|name| catalog.view(name).is_some())
        || !calls(parsed, text.path(), catalog).is_empty()
}

/// Whether a view that `text`, which reads as `parsed`, reads may ask what time it is, or
/// a function that it calls:
/// one of `catalog`, or one that the text alone knows of.
pub(super) fn ask_the_time(text: &Text, parsed: &Parsed, catalog: &Catalog) -> bool {
    let views = told_of(text, parsed, catalog);
    let mut texts = views.texts();
    !text.views().is_empty() || texts.any(said::asks_the_time)
}

/// What `parsed` names that is to be an enumerated type, wherever in `path` that is.
pub(crate) fn types(parsed: &Parsed, path: &Path) -> BTreeSet<Name> {
    placed(parsed.mentions().types(), path)
}

/// What `parsed` calls functions of `catalog` by, wherever in `path` they are.
pub(crate) fn calls(parsed: &Parsed, path: &Path, catalog: &Catalog) -> BTreeSet<Name> {
    let mut calls = called(parsed, path);
    calls.retain(|name| catalog.has_functions(name));
    calls
}

/// What `parsed` calls functions by, wherever in `path` they are, if there are any.
pub(super) fn called(parsed: &Parsed, path: &Path) -> BTreeSet<Name> {
    placed(parsed.mentions().routines(), path)
}

/// What a catalog has for a statement that another is asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "there is no third")]
pub enum Lending {
    /// A function of each name that it calls one by, if any.
    Whole(Lent),
    /// Some of them.
    Part(Lent),
}

/// What `catalog` lends to `text`, which is SQL: what that calls, and the types that it
/// names.
///
/// # Errors
///
/// When that is too much for a length to say.
pub fn lending(text: &Text, catalog: &Catalog) -> io::Result<Lending> {
    let Ok(parsed) = read(text) else {
        return Ok(Lending::Whole(Lent::default()));
    };
    let path = text.path();
    let lent = Lent::of(catalog, &types(&parsed, path), called(&parsed, path))?;
    let is_there = |called| {
        let names = placed(iter::once(called), path);
        names.iter().any(|name| catalog.has_functions(name))
    };
    Ok(if parsed.mentions().routines().all(is_there) {
        Lending::Whole(lent)
    } else {
        Lending::Part(lent)
    })
}

/// The views of `catalog` that `text`, which reads as `parsed`, reads, and the functions
/// that it calls.
fn told_of(text: &Text, parsed: &Parsed, catalog: &Catalog) -> Virtuals {
    let path = text.path();
    let (sources, types) = (sources(parsed, path), types(parsed, path));
    catalog.views_read([sources, types, called(parsed, path)])
}

/// All that `names` may be the names of where they are looked for in the schemas of
/// `path`: a name that says its schema may be one of something in another as well.
fn placed<'n>(names: impl Iterator<Item = &'n str>, path: &Path) -> BTreeSet<Name> {
    let names = names.flat_map(|name| {
        let within = path
            .names()
            .filter_map(move |schema| schema.over(name).ok());
        Name::new(name).into_iter().chain(within)
    });
    names.collect()
}

/// What `text`, which [reads](read) as `parsed`, means by the views, the enumerated
/// types and the schemas of `catalog`; `None` when it names none of them.
pub(super) fn opened(
    text: &Text,
    parsed: &Parsed,
    catalog: &Catalog,
) -> Result<Option<Parsed>, SqlError> {
    let sources = sources(parsed, text.path());
    let is_opened = |name: &Name| catalog.view(name).is_some() || counted(name, catalog).is_some();
    let mentions = parsed.mentions();
    let is_typed = mentions.types().next().is_some();
    let mentioned = mentions.tables().chain(mentions.types());
    let mut mentioned = mentioned.chain(mentions.routines());
    let is_usual = *text.path() == Path::default() && !mentioned.any(|name| name.contains('.'));
    let is_told = sources.iter().any(is_opened) || !calls(parsed, text.path(), catalog).is_empty();
    if is_usual && !is_typed && text.views().is_empty() && !is_told {
        return Ok(None);
    }
    by(text, catalog).map(Some)
}

/// What `text`, which reads as `parsed`, may ask, also by the views of `catalog`.
pub(super) fn asks(text: &Text, parsed: &Parsed, catalog: &Catalog) -> Asks {
    let views = told_of(text, parsed, catalog);
    let mut texts = views.texts();
    let is_lent = || {
        let mut functions = text.views().lent().into_iter().flat_map(Catalog::functions);
        functions.any(|(_, one)| said::asks_the_session(one.query().query()))
    };
    if texts.any(said::asks_the_session) || is_lent() {
        Asks::Session
    } else {
        Asks::of(text)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use leaph_gql::ast::{Enumeration, ValueType};
    use leaph_sql::{Naming, Place, Placed, View, Views as _};

    use super::{Named, Unknown, opened, qualified, read};
    use crate::Text;
    use crate::catalog::Catalog;
    use crate::catalog::name::{Name, Path, TEMPORARY};
    use crate::catalog::numbers::Named as Numbered;
    use crate::catalog::table::alteration::tests::{counting, done, indexed};
    use crate::catalog::table::view::{Instead, Virtual};

    #[test]
    fn a_query_says_the_schema_of_what_it_names() {
        let query = "SELECT o.k FROM t AS o WHERE o.m = 'ok'::mood";
        let whole = "SELECT o.k FROM public.t AS o WHERE o.m = 'ok'::public.mood";
        assert_eq!(qualified(query), whole);
        assert_eq!(qualified("SELECT FROM WHERE"), "SELECT FROM WHERE");
    }

    #[test]
    fn a_temporary_table_is_of_the_schema_of_those_before_anything_is_known() {
        let text = Text::sql("SELECT 1");
        let known = None;
        let text = &text;
        let placed = |naming| Unknown { text, known }.placed(None, "t", naming);
        let own = Place::Host(Placed::within(TEMPORARY, "t"));
        assert_eq!(placed(Naming::Temporary), own);
        assert_eq!(placed(Naming::There), Place::Host(Placed::own("t")));
    }

    #[test]
    fn a_sequence_is_opened_as_a_table_of_one_row() {
        let (catalog, _) = done(&Catalog::default(), "CREATE TABLE t (no SERIAL)");
        let is_opened = |table: &str| {
            let text = Text::sql(format!("SELECT * FROM {table}"));
            let parsed = read(&text).unwrap();
            opened(&text, &parsed, &catalog).unwrap().is_some()
        };
        assert!(is_opened("t_no_seq"));
        assert!(!is_opened("t"));
        assert!(!is_opened("other"));
    }

    /// Where `name` is said to be by a statement whose `search_path` is `path`.
    fn place(path: &str, schema: Option<&str>, name: &str, naming: Naming) -> Option<Placed> {
        let shop = Name::new("shop").unwrap();
        let catalog = Catalog::default().house(&shop).unwrap();
        let (catalog, _) = done(&catalog, "CREATE TABLE shop.item (id INT PRIMARY KEY)");
        let (catalog, _) = done(&catalog, "CREATE TABLE item (id INT PRIMARY KEY)");
        let (catalog, _) = done(&catalog, "CREATE TABLE pair (id INT PRIMARY KEY)");
        let text = &Text::sql("").within(Path::of(path));
        let catalog = &catalog;
        let place = Named { catalog, text }.placed(schema, name, naming);
        if let Place::Host(placed) = place {
            Some(placed)
        } else {
            None
        }
    }

    #[test]
    fn a_name_is_looked_for_in_each_schema_of_the_path_in_turn() {
        for (path, schema, name, there, new) in [
            ("public", None, "item", Some("item"), Some("item")),
            (
                "shop, public",
                None,
                "item",
                Some("shop.item"),
                Some("shop.item"),
            ),
            (
                "shop, public",
                None,
                "pair",
                Some("pair"),
                Some("shop.pair"),
            ),
            (
                "none, shop",
                None,
                "other",
                Some("shop.other"),
                Some("shop.other"),
            ),
            (
                "shop",
                None,
                "pg_class",
                Some("pg_class"),
                Some("shop.pg_class"),
            ),
            ("", None, "item", None, None),
            ("", Some("public"), "item", Some("item"), Some("item")),
            (
                "",
                Some("shop"),
                "item",
                Some("shop.item"),
                Some("shop.item"),
            ),
            ("public", Some("none"), "item", None, None),
        ] {
            let found =
                [Naming::There, Naming::New].map(|naming| place(path, schema, name, naming));
            let placed = |whole: &str| {
                let parts = whole.split_once('.');
                parts.map_or_else(
                    || Placed::own(whole),
                    |(home, own)| Placed::within(home, own),
                )
            };
            let expected = [there, new].map(|whole| whole.map(placed));
            assert_eq!(found, expected, "{schema:?} {name} by {path:?}");
        }
    }

    #[test]
    fn what_only_the_text_knows_of_is_found_where_it_says() {
        let name = |name: &str| Name::new(name).unwrap();
        let columns = || vec!["a".to_owned()];
        let labels = || vec!["ok".to_owned()];
        let catalog = &Catalog::default().house(&name("shop")).unwrap();
        let (catalog, _) = &done(catalog, "CREATE TABLE item (id INT)");
        let (catalog, _) = &done(catalog, "CREATE TABLE pair (id INT)");
        let text = &Text::sql("")
            .within(Path::of("shop, public"))
            .beside(name("pg_temp.item"), "SELECT 1", columns())
            .beside(name("pair"), "SELECT 2", columns())
            .beside(name("shop.own"), "SELECT 3", columns())
            .knowing(&Enumeration::new("mood".to_owned(), labels()));
        let named = Named { catalog, text };
        let there = |schema, own| named.placed(schema, own, Naming::There);
        assert_eq!(
            there(None, "item"),
            Place::Host(Placed::within("pg_temp", "item"))
        );
        assert_eq!(
            there(Some("public"), "item"),
            Place::Host(Placed::own("item"))
        );
        assert_eq!(there(None, "pair"), Place::Host(Placed::own("pair")));
        assert_eq!(
            there(None, "own"),
            Place::Host(Placed::within("shop", "own"))
        );
        assert_eq!(there(None, "mood"), Place::Host(Placed::own("mood")));
        assert_eq!(there(Some("pg_temp"), "item"), there(None, "item"));
        let view = View::new("SELECT 2".to_owned(), columns());
        assert_eq!(named.view("pair"), Some(view));
        assert_eq!(named.view("item"), None);
        let mood = named.enumeration("mood").unwrap();
        assert_eq!(mood.labels(), labels());
        let new = |schema| named.placed(schema, "item", Naming::Temporary);
        assert_eq!(new(Some("shop")), Place::Nowhere);
        // Nobody has made that schema.
        assert_eq!(new(None), Place::Nowhere);
    }

    #[test]
    fn whatever_a_statement_may_name_is_found_along_the_path() {
        let shop = Name::new("shop").unwrap();
        let bare = Catalog::default().house(&shop).unwrap();
        let [label, of_edges, mood, view] =
            ["pet", "likes", "mood", "old"].map(|name| Name::new(name).unwrap());
        let (table, rows) = done(&bare, "CREATE TABLE person (id INT PRIMARY KEY, age INT)");
        let one = Virtual::new("SELECT 1 AS one", vec![label.clone()], BTreeMap::new());
        for (catalog, own) in [
            (bare.learn([&Numbered::NodeLabel(label)]).unwrap(), "pet"),
            (
                bare.learn([&Numbered::EdgeLabel(of_edges)]).unwrap(),
                "likes",
            ),
            (bare.enumerate(&mood, &["ok".to_owned()]).unwrap(), "mood"),
            (bare.show(&view, &one, Instead::Stays).unwrap(), "old"),
            (counting(&bare, "CREATE SEQUENCE s"), "s"),
            (indexed(&table, "by_age", rows, "age").0, "by_age"),
        ] {
            let text = &Text::sql("").within(Path::of("shop, public"));
            let views = Named {
                catalog: &catalog,
                text,
            };
            for (name, wanted) in [
                (own.to_owned(), Placed::own(own)),
                (
                    format!("{own}s"),
                    Placed::within("shop", &format!("{own}s")),
                ),
            ] {
                let place = views.placed(None, &name, Naming::There);
                assert_eq!(place, Place::Host(wanted), "{name}");
            }
        }
    }

    #[test]
    fn what_is_said_to_be_public_is_as_what_says_no_schema() {
        let text = Text::sql("");
        let known = None;
        let text = &text;
        let placed = |schema| Unknown { text, known }.placed(Some(schema), "t", Naming::There);
        assert_eq!(placed("public"), Place::Host(Placed::own("t")));
        assert_eq!(placed("shop"), Place::Host(Placed::within("shop", "t")));
    }

    #[test]
    fn a_parameter_is_of_the_type_that_the_client_says() {
        let text = &Text::sql("SELECT $1").typed([Some(ValueType::Date)]);
        let catalog = &Catalog::default();
        let types = [
            Named { catalog, text }.parameter("1"),
            Unknown { text, known: None }.parameter("1"),
        ];
        assert_eq!(types, [Some(ValueType::Date), Some(ValueType::Date)]);
    }

    #[test]
    fn a_query_that_says_a_schema_or_has_a_path_is_opened() {
        let shop = Name::new("shop").unwrap();
        let housed = Catalog::default().house(&shop).unwrap();
        let (catalog, _) = done(&housed, "CREATE TABLE shop.t (id INT)");
        let is_opened = |text: Text| {
            let parsed = read(&text).unwrap();
            opened(&text, &parsed, &catalog).unwrap().is_some()
        };
        assert!(!is_opened(Text::sql("SELECT * FROM t")));
        assert!(is_opened(Text::sql("SELECT * FROM shop.t")));
        assert!(is_opened(
            Text::sql("SELECT * FROM t").within(Path::of("shop"))
        ));
    }
}
