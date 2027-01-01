//! What `pg_catalog` has whatever is declared.

use leaph_sql::Language;
use oleaph_gql::{Sheet, Value};

use super::DATABASE;
use crate::cell::Cell as _;
use crate::home::Home;
use crate::object::Oid;
use crate::scalar::Scalar;
use crate::schema::comment::Shelf;
use crate::schema::roles::{KEEPER, KEEPER_NAME, OWNER, Roles};
use crate::schema::{Method, class, listed_language};
use crate::session::Session;

/// Where tables are that do not say.
const TABLESPACE: Oid = Oid::new(1663);

/// The number of UTF-8 among encodings.
pub(crate) const UTF8: i32 = 6;

/// How texts are compared.
const COMPARED: &str = "C.UTF-8";

/// What reads an array.
pub(super) const ARRAY_INPUT: (&str, Oid) = ("array_in", Oid::new(750));

/// What reads a label.
pub(super) const LABEL_INPUT: (&str, Oid) = ("enum_in", Oid::new(3504));

/// What reads a value of a domain.
pub(super) const DOMAIN_INPUT: (&str, Oid) = ("domain_in", Oid::new(2597));

/// What reads a row of a table.
pub(super) const ROW_INPUT: (&str, Oid) = ("record_in", Oid::new(2290));

/// The functions that a table names, by what they are known by.
pub(crate) fn functions() -> impl Iterator<Item = (&'static str, Oid)> {
    let own = Scalar::all().map(Scalar::input);
    own.chain([ARRAY_INPUT, LABEL_INPUT, ROW_INPUT, DOMAIN_INPUT])
}

/// The rows of `table`, if there are always the same.
pub(super) fn rows(table: &str, roles: &Roles, session: &Session) -> Option<Sheet> {
    Some(match table {
        "pg_am" => methods(),
        "pg_language" => languages(),
        "pg_opclass" => class::rows(OWNER),
        "pg_collation" => collations(),
        "pg_database" => Sheet::from_iter([database(session.database())]),
        "pg_tablespace" => tablespaces(),
        "pg_authid" | "pg_roles" => roles.all().map(role).chain([keeper()]).collect(),
        // It is as it was at first.
        "pg_init_privs" => Sheet::from_iter([[
            ("objoid", Home::Public.oid().cell()),
            ("classoid", Shelf::Homes.oid().cell()),
            ("objsubid", 0_i32.cell()),
            ("privtype", 'i'.cell()),
            ("initprivs", public()),
        ]]),
        "pg_user" => roles.all().map(user).collect(),
        "pg_timezone_names" => Sheet::from_iter([[
            ("name", "UTC".cell()),
            ("abbrev", "UTC".cell()),
            ("utc_offset", Value::Duration(0, 0)),
            ("is_dst", false.cell()),
        ]]),
        _ => return None,
    })
}

/// What may be done in the schema `public`: all may see it.
pub(super) fn public() -> Value {
    let whom = [format!("{KEEPER_NAME}=UC"), "=U".to_owned()];
    let granted = whom.map(|whom| Value::Text(format!("{whom}/{KEEPER_NAME}")));
    Value::List(granted.into())
}

fn methods() -> Sheet {
    let methods = [
        (Method::Heap, 't'),
        (Method::Btree, 'i'),
        (Method::Words, 'i'),
        (Method::Vector, 'i'),
        (Method::Nearest, 'i'),
        (Method::Gin, 'i'),
    ];
    let rows = methods.map(|(method, sort)| {
        [
            ("oid", method.oid().cell()),
            ("amname", method.name().cell()),
            ("amtype", sort.cell()),
        ]
    });
    rows.into_iter().collect()
}

fn languages() -> Sheet {
    let [sql, steps] = [Language::Sql, Language::Plpgsql].map(listed_language);
    let all = [
        ((Oid::new(12), "internal"), [false, false]),
        ((Oid::new(13), "c"), [false, false]),
        (sql, [false, true]),
        (steps, [true, true]),
    ];
    let rows = all.map(|((id, name), [is_of_steps, is_trusted])| {
        [
            ("oid", id.cell()),
            ("lanname", name.cell()),
            ("lanowner", OWNER.cell()),
            ("lanispl", is_of_steps.cell()),
            ("lanpltrusted", is_trusted.cell()),
            ("lanplcallfoid", Oid::NONE.cell()),
            ("laninline", Oid::NONE.cell()),
            ("lanvalidator", Oid::NONE.cell()),
        ]
    });
    rows.into_iter().collect()
}

fn collations() -> Sheet {
    let all = [
        (100, "default", 'd', None),
        (950, "C", 'c', Some("C")),
        (951, "POSIX", 'c', Some("POSIX")),
    ];
    let rows = all.map(|(id, name, provider, locale)| {
        [
            ("oid", Oid::new(id).cell()),
            ("collname", name.cell()),
            ("collnamespace", Home::System.oid().cell()),
            ("collowner", OWNER.cell()),
            ("collprovider", provider.cell()),
            ("collisdeterministic", true.cell()),
            ("collencoding", (-1_i32).cell()),
            ("collcollate", locale.cell()),
            ("collctype", locale.cell()),
        ]
    });
    rows.into_iter().collect()
}

fn tablespaces() -> Sheet {
    let spaces = [(TABLESPACE, "pg_default"), (Oid::new(1664), "pg_global")];
    let rows = spaces.map(|(id, name)| {
        [
            ("oid", id.cell()),
            ("spcname", name.cell()),
            ("spcowner", OWNER.cell()),
        ]
    });
    rows.into_iter().collect()
}

fn database(name: &str) -> [(&'static str, Value); 13] {
    [
        ("oid", DATABASE.cell()),
        ("datname", name.cell()),
        ("datdba", OWNER.cell()),
        ("encoding", UTF8.cell()),
        ("datlocprovider", 'c'.cell()),
        ("datistemplate", false.cell()),
        ("datallowconn", true.cell()),
        ("datconnlimit", (-1_i32).cell()),
        ("datfrozenxid", Oid::NONE.cell()),
        ("datminmxid", Oid::NONE.cell()),
        ("dattablespace", TABLESPACE.cell()),
        ("datcollate", COMPARED.cell()),
        ("datctype", COMPARED.cell()),
    ]
}

/// The function `name`, which reads a value from its text.
pub(super) fn function(name: &str, id: Oid) -> [(&'static str, Value); 12] {
    [
        ("oid", id.cell()),
        ("proname", name.cell()),
        ("pronamespace", Home::System.oid().cell()),
        ("proowner", OWNER.cell()),
        ("prokind", 'f'.cell()),
        ("prosecdef", false.cell()),
        ("proleakproof", false.cell()),
        ("proisstrict", true.cell()),
        ("proretset", false.cell()),
        ("provolatile", 'i'.cell()),
        ("proparallel", 's'.cell()),
        ("prosrc", name.cell()),
    ]
}

fn role((id, name): (Oid, &str)) -> [(&'static str, Value); 11] {
    [
        ("oid", id.cell()),
        ("rolname", name.cell()),
        ("rolsuper", false.cell()),
        ("rolinherit", true.cell()),
        ("rolcreaterole", false.cell()),
        ("rolcreatedb", false.cell()),
        ("rolcanlogin", true.cell()),
        ("rolreplication", false.cell()),
        ("rolbypassrls", false.cell()),
        ("rolconnlimit", (-1_i32).cell()),
        ("rolpassword", "********".cell()),
    ]
}

/// The role that the schema `public` belongs to, which nobody is.
fn keeper() -> [(&'static str, Value); 11] {
    role((KEEPER, KEEPER_NAME)).map(|(column, value)| {
        let is_open = column == "rolcanlogin";
        (column, if is_open { false.cell() } else { value })
    })
}

fn user((id, name): (Oid, &str)) -> [(&'static str, Value); 7] {
    [
        ("usename", name.cell()),
        ("usesysid", id.cell()),
        ("usecreatedb", false.cell()),
        ("usesuper", false.cell()),
        ("userepl", false.cell()),
        ("usebypassrls", false.cell()),
        ("passwd", "********".cell()),
    ]
}
