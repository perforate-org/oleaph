//! What is told of who may do what.

use std::collections::BTreeMap;

use oleaph_gql::{
    Allowed, Catalog, Definition, Granting, Parsed, Permission, Permitting, TableChange, Text,
    Unfit, Value, Whom,
};
use oleaph_system::Standing;

use super::{Client, declared, rows};

fn permitting(text: &Text) -> Permitting {
    match Parsed::of(text.clone()) {
        Err(Unfit::Granting(permitting)) => permitting,
        other => panic!("{text:?} grants nothing: {other:?}"),
    }
}

/// What was granted to whom once each of `grants` is done.
fn granted(catalog: &Catalog, grants: &[Text]) -> BTreeMap<Option<String>, Allowed> {
    let mut each: BTreeMap<_, Allowed> = BTreeMap::new();
    for text in grants {
        let permission = Permission::of(&permitting(text), catalog).unwrap();
        for granting in permission.iter() {
            let Granting::Grant { to, permits } = granting else {
                panic!("{text:?} takes something back");
            };
            let to = match to {
                Whom::Everyone => None,
                Whom::Principal(name) => Some(name.clone()),
            };
            each.entry(to).or_default().extend(permits.iter().cloned());
        }
    }
    each
}

/// Two tables, and one of edges between them.
fn office() -> Catalog {
    let mut catalog = Catalog::default();
    for table in [
        "CREATE TABLE person (name text PRIMARY KEY, boss text)",
        "CREATE TABLE \"Post\" (id int PRIMARY KEY, owner text, open boolean, title text)",
        "CREATE EDGE TABLE likes (FROM person TO \"Post\", since date)",
    ] {
        catalog = declared(&catalog, table);
    }
    catalog
}

fn owner(grants: &[Text]) -> Client {
    owner_of(office(), grants)
}

fn owner_of(catalog: Catalog, grants: &[Text]) -> Client {
    let standing = Standing::of_owner(granted(&catalog, grants));
    Client {
        standing,
        ..Client::of(catalog)
    }
}

/// One who is not the owner, called `name`.
fn other(name: Option<&str>, grants: &[Text]) -> Client {
    other_of(office(), name, grants)
}

fn other_of(catalog: Catalog, name: Option<&str>, grants: &[Text]) -> Client {
    let mut granted = granted(&catalog, grants);
    let everyone = granted.remove(&None).unwrap_or_default();
    let name = name.map(str::to_owned);
    let own = granted.remove(&name).unwrap_or_default();
    let mut client = Client {
        standing: Standing::of_other(name, everyone, own),
        ..Client::of(catalog)
    };
    let _was = client.session.remove("session.user");
    client
}

const LISTED: &str = "SELECT relname, relrowsecurity, relacl FROM pg_class \
                      WHERE relnamespace = 'public'::regnamespace AND relkind = 'r' ORDER BY 1";

const POLICIES: &str = "SELECT tablename, policyname, permissive, roles, cmd, qual, with_check \
                        FROM pg_policies ORDER BY tablename, policyname";

const TABLED: &str = "SELECT grantor, grantee, table_name, privilege_type, is_grantable, \
                      with_hierarchy FROM information_schema.table_privileges \
                      WHERE table_name = 'person' ORDER BY grantee, privilege_type";

const COLUMNED: &str = "SELECT grantee, table_name, column_name, privilege_type \
                        FROM information_schema.column_privileges \
                        WHERE is_grantable = 'NO' ORDER BY 1, 2, 3, 4";

#[test]
fn an_owner_is_told_who_may_do_what() {
    let client = owner(&[
        Text::sql("GRANT SELECT, INSERT ON person TO PUBLIC"),
        Text::sql("GRANT UPDATE (boss), DELETE ON person TO \"a-b\""),
        Text::gql("GRANT MATCH ON GRAPH CURRENT_GRAPH EDGES likes TO PUBLIC"),
        Text::gql("GRANT CREATE ON GRAPH CURRENT_GRAPH EDGES * TO PRINCIPAL 'a-b'"),
        Text::sql("GRANT SELECT ON person TO ann"),
        // Nobody sees one by that.
        Text::gql("GRANT READ ON GRAPH CURRENT_GRAPH NODES Post TO PUBLIC"),
    ]);
    for (text, wanted) in [
        (
            LISTED,
            &[
                "Post | false | -",
                "likes | false | {ann=arwd/ann,\"a-b\"=a/ann}",
                "person | false | {ann=arwd/ann,=ar/ann,\"a-b\"=d/ann}",
            ][..],
        ),
        (POLICIES, &[]),
        (
            TABLED,
            &[
                "ann | PUBLIC | person | INSERT | NO | NO",
                "ann | PUBLIC | person | SELECT | NO | YES",
                "ann | a-b | person | DELETE | NO | NO",
                "ann | ann | person | DELETE | YES | NO",
                "ann | ann | person | INSERT | YES | NO",
                "ann | ann | person | SELECT | YES | YES",
                "ann | ann | person | UPDATE | YES | NO",
            ],
        ),
        (
            COLUMNED,
            &[
                "PUBLIC | likes | dst | SELECT",
                "PUBLIC | likes | src | SELECT",
                "PUBLIC | person | boss | INSERT",
                "PUBLIC | person | boss | SELECT",
                "PUBLIC | person | name | INSERT",
                "PUBLIC | person | name | SELECT",
                "a-b | likes | dst | INSERT",
                "a-b | likes | since | INSERT",
                "a-b | likes | src | INSERT",
                "a-b | person | boss | UPDATE",
            ],
        ),
        (
            "SELECT attname, attacl FROM pg_attribute WHERE attacl IS NOT NULL ORDER BY 1",
            &["boss | {\"a-b\"=w/ann}", "dst | {=r/ann}", "src | {=r/ann}"],
        ),
        (
            "SELECT r.rolname, pg_get_userbyid(r.oid), u.usename FROM pg_roles r \
             JOIN pg_user u ON u.usesysid = r.oid ORDER BY 1",
            &["a-b | a-b | a-b", "ann | ann | ann"],
        ),
    ] {
        assert_eq!(rows(&client, text), wanted, "{text}");
    }
}

#[test]
fn what_is_granted_of_some_rows_is_told_as_policies() {
    let client = owner(&[
        Text::sql(
            "GRANT SELECT ON \"Post\" WHERE open OR owner = current_user \
             AND title IN ('a''b', 'c') TO PUBLIC",
        ),
        Text::sql("GRANT INSERT, UPDATE (title) ON \"Post\" WHERE owner = current_user TO PUBLIC"),
        Text::sql("GRANT SELECT, DELETE ON \"Post\" TO bob"),
        Text::sql("GRANT DELETE ON \"Post\" WHERE id >= 3 AND id <> 7 TO PUBLIC"),
        Text::gql(
            "GRANT MATCH ON GRAPH CURRENT_GRAPH NODES person FOR (p:person) WHERE EXISTS { \
             (p)-[:likes]->(o:\"Post\")<-[:likes]-(q:person) WHERE q.boss = MSG_CALLER() } TO PUBLIC",
        ),
        // It says nothing of which rows.
        Text::gql(
            "GRANT READ ON GRAPH CURRENT_GRAPH NODES person {boss} FOR (p:person) \
             WHERE p.name = 'x' TO PUBLIC",
        ),
        Text::gql(
            "GRANT DELETE ON GRAPH CURRENT_GRAPH EDGES likes \
             FOR (a:person)-[k:likes]->(b:\"Post\") WHERE a.name = MSG_CALLER() TO PUBLIC",
        ),
    ]);
    for (text, wanted) in [
        (
            POLICIES,
            &[
                "Post | delete_5 | PERMISSIVE | {public} | DELETE | ((id >= 3) AND (id <> 7)) | -",
                "Post | delete_7 | PERMISSIVE | {bob} | DELETE | true | -",
                "Post | insert_1 | PERMISSIVE | {public} | INSERT | - | (owner = CURRENT_USER)",
                "Post | select_2 | PERMISSIVE | {public} | SELECT | (open = true) | -",
                "Post | select_3 | PERMISSIVE | {public} | SELECT | ((owner = CURRENT_USER) AND \
                 (title = ANY (ARRAY['a''b'::text, 'c'::text]))) | -",
                "Post | select_6 | PERMISSIVE | {bob} | SELECT | true | -",
                "Post | update_4 | PERMISSIVE | {public} | UPDATE | (owner = CURRENT_USER) | -",
                "likes | delete_1 | PERMISSIVE | {public} | DELETE | ((src IS LABELED person) AND \
                 (src.name = CURRENT_USER) AND (dst IS LABELED \"Post\")) | -",
                "person | select_1 | PERMISSIVE | {public} | SELECT | EXISTS { (person)-[:likes]->\
                 (:\"Post\")<-[:likes]-(person_1:person) WHERE (person_1.boss = CURRENT_USER) } | -",
            ][..],
        ),
        (
            "SELECT relname, relrowsecurity FROM pg_class WHERE relrowsecurity ORDER BY 1",
            &["Post | true", "likes | true", "person | true"],
        ),
        (
            "SELECT tablename, rowsecurity FROM pg_tables WHERE schemaname = 'public' ORDER BY 1",
            &["Post | true", "likes | true", "person | true"],
        ),
        (
            "SELECT p.polname, c.relname, p.polcmd, p.polpermissive, r.rolname, \
             pg_get_expr(p.polqual, p.polrelid), pg_get_expr(p.polwithcheck, p.polrelid) \
             FROM pg_policy p JOIN pg_class c ON c.oid = p.polrelid \
             LEFT JOIN pg_roles r ON r.oid = ANY (p.polroles) \
             WHERE p.polname IN ('insert_1', 'delete_7') ORDER BY 1",
            &[
                "delete_7 | Post | d | true | bob | true | -",
                "insert_1 | Post | a | true | - | - | (owner = CURRENT_USER)",
            ],
        ),
        (
            "SELECT count(DISTINCT oid) = count(*) FROM pg_policy",
            &["true"],
        ),
    ] {
        assert_eq!(rows(&client, text), wanted, "{text}");
    }
}

//= docs/queries.md#seeing-what-is-granted
//# Others see their own and those of `PUBLIC`, and are not told that there is
//# a condition, since that would tell them that something is hidden.
#[test]
fn another_is_told_what_is_theirs_and_not_that_something_is_hidden() {
    let grants = [
        Text::sql("GRANT SELECT (name) ON person WHERE boss = current_user TO PUBLIC"),
        Text::sql("GRANT UPDATE ON person TO bob"),
        Text::sql("GRANT DELETE ON person TO eve"),
    ];
    let bob = other(Some("bob"), &grants);
    let nobody = other(None, &grants);
    let [post, likes] = ["Post | false | -", "likes | false | -"];
    let name = "PUBLIC | person | name | SELECT";
    for (text, mine, public) in [
        (
            LISTED,
            &[
                post,
                likes,
                "person | false | {oleaph=arwd/oleaph,bob=w/oleaph}",
            ][..],
            &[post, likes, "person | false | -"][..],
        ),
        (POLICIES, &[], &[]),
        (TABLED, &["oleaph | bob | person | UPDATE | NO | NO"], &[]),
        (
            COLUMNED,
            &[
                name,
                "bob | person | boss | UPDATE",
                "bob | person | name | UPDATE",
            ],
            &[name],
        ),
        (
            "SELECT rolname FROM pg_roles ORDER BY 1",
            &["bob", "oleaph", "pg_database_owner"],
            &["oleaph", "pg_database_owner", "public"],
        ),
        (
            "SELECT role_name FROM information_schema.enabled_roles",
            &["bob"],
            &["public"],
        ),
        (
            "SELECT tableowner FROM pg_tables WHERE tablename = 'person'",
            &["oleaph"],
            &["oleaph"],
        ),
    ] {
        assert_eq!(rows(&bob, text), mine, "{text}");
        assert_eq!(rows(&nobody, text), public, "{text}");
    }
}

#[test]
fn whoever_may_do_something_has_the_privilege() {
    let grants = [
        Text::sql("GRANT SELECT (name), INSERT ON person TO PUBLIC"),
        Text::sql("GRANT UPDATE ON person TO bob"),
    ];
    let clients = [
        owner(&grants),
        other(Some("bob"), &grants),
        other(None, &grants),
    ];
    for (asked, wanted) in [
        (
            "has_table_privilege('person', 'SELECT')",
            [true, false, false],
        ),
        (
            "has_table_privilege('person', 'insert')",
            [true, true, true],
        ),
        (
            "has_table_privilege('person', 'DELETE, UPDATE')",
            [true, true, false],
        ),
        (
            "has_table_privilege('person', 'TRUNCATE')",
            [true, false, false],
        ),
        (
            "has_table_privilege('person'::regclass::oid, 'UPDATE')",
            [true, true, false],
        ),
        (
            "has_column_privilege('person', 'name', 'SELECT')",
            [true, true, true],
        ),
        (
            "has_column_privilege('person', 'boss', 'SELECT')",
            [true, false, false],
        ),
        (
            "has_column_privilege('person', 1, 'SELECT')",
            [true, true, true],
        ),
        (
            "has_column_privilege('person', 2, 'SELECT')",
            [true, false, false],
        ),
        (
            "has_table_privilege('oleaph', 'person', 'DELETE')",
            [false, true, true],
        ),
        (
            "has_table_privilege('bob', 'person', 'UPDATE')",
            [true, true, false],
        ),
        ("has_table_privilege('never', 'SELECT')", [false; 3]),
        // It is no table, whoever is called so.
        ("has_table_privilege('bob', 'SELECT')", [false; 3]),
        ("has_schema_privilege('public', 'USAGE')", [true; 3]),
        ("has_table_privilege('pg_class', 'SELECT')", [true; 3]),
        ("has_table_privilege('person_pkey', 'SELECT')", [true; 3]),
    ] {
        let told = clients.each_ref().map(|client| {
            let answer = client.ask(&format!("SELECT {asked}"));
            answer.unwrap()[0][0] == Value::Bool(true)
        });
        assert_eq!(told, wanted, "{asked}");
    }
    // An owner is told of someone else what is so of them.
    let bob = rows(
        &clients[0],
        "SELECT has_table_privilege('bob', 'person', 'UPDATE'), \
         has_table_privilege('bob', 'person', 'DELETE'), \
         has_column_privilege('bob', 'person', 'name', 'SELECT')",
    );
    assert_eq!(bob, ["true | false | true"]);
}

/// `catalog` once the sequence that `text` declares is there.
fn counting(catalog: &Catalog, text: &str) -> Catalog {
    let Err(Unfit::Defining(defining)) = Parsed::of(Text::sql(text)) else {
        panic!("{text} declares no sequence");
    };
    let definition = Definition::of(&defining, catalog).unwrap();
    let mut counting = catalog.learn(&definition.names().unwrap()).unwrap();
    for piece in definition.pieces() {
        let change = piece.change(&counting).unwrap();
        let made = if let TableChange::Count(name, separate, _) = &change {
            counting.count(name, separate)
        } else if let TableChange::Own(name, owner) = &change {
            counting.own(name, *owner)
        } else {
            panic!("{text} does {change:?}")
        };
        counting = made.unwrap();
    }
    counting
}

//= docs/queries.md#seeing-what-is-granted
//# A sequence is listed only to those who see the column that it belongs to,
//# and `has_sequence_privilege(…, 'USAGE')` says whether they may take its
//# numbers.
#[test]
fn numbers_are_for_whoever_may_make_or_write_what_has_them() {
    let mut catalog = Catalog::default();
    for made in [
        "CREATE TABLE made (id serial, note text)",
        "CREATE TABLE kept (id serial, much int)",
    ] {
        catalog = declared(&catalog, made);
    }
    for made in [
        "CREATE SEQUENCE own OWNED BY kept.much",
        "CREATE SEQUENCE alone",
    ] {
        catalog = counting(&catalog, made);
    }
    let grants = [
        Text::sql("GRANT SELECT ON made TO PUBLIC"),
        Text::sql("GRANT SELECT, UPDATE (much) ON kept TO PUBLIC"),
        Text::sql("GRANT INSERT (note) ON made TO bob"),
    ];
    let clients = [
        owner_of(catalog.clone(), &grants),
        other_of(catalog.clone(), Some("bob"), &grants),
        other_of(catalog, None, &grants),
    ];
    for (asked, wanted) in [
        ("'made_id_seq', 'USAGE'", [true, true, false]),
        ("'made_id_seq', 'update, usage'", [true, true, false]),
        ("'made_id_seq', 'UPDATE'", [true, false, false]),
        ("'kept_id_seq', 'USAGE'", [true, false, false]),
        ("'own', 'USAGE'", [true, true, true]),
        ("'own', 'SELECT'", [true, false, false]),
        ("'alone', 'USAGE'", [true, false, false]),
        ("'bob', 'made_id_seq', 'USAGE, UPDATE'", [true, true, false]),
    ] {
        let told = clients.each_ref().map(|client| {
            let answer = client.ask(&format!("SELECT has_sequence_privilege({asked})"));
            answer.unwrap()[0][0] == Value::Bool(true)
        });
        assert_eq!(told, wanted, "{asked}");
    }
}
