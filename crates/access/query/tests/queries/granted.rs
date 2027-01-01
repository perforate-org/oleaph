//! Who sees and changes what of the graph, as it is granted and revoked.

mod explained;
mod looked;
mod sub_graph;
mod tabled;
pub(crate) mod written;

use std::collections::BTreeMap;
use std::pin::pin;
use std::time::Duration;

use futures_util::future::{join_all, select};
use leaph_gql::type_check::Type;
use oleaph_client::Error::Contended;
use oleaph_client::Shards as _;
use oleaph_crypto::Principal;
use oleaph_gql::Parsed;
use oleaph_query::{Denial, Mistaken, Queries, Text, Unanswered, Unfit, Ungranted, Value};
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_sim::Cluster;
use oleaph_storage::Deadline;
use oleaph_storage::group::Slot;
use openraft_rt_sim::SimRuntime;

use crate::graph::{HERE, cluster};
use crate::moved::hand_over_span;

/// Two people who know each other, one of whom is a doctor to the other.
const PEOPLE: &str = "INSERT (:Person {name: 'Ada', ill: 'yes'})-[:KNOWS {since: 1}]->\
    (b:Person {name: 'Bob', ill: 'no'}), (b)<-[:TREATS]-(:Doctor {name: 'Eve'})";

fn someone(byte: u8) -> Principal {
    Principal::from_bytes(&[byte]).unwrap()
}

/// Asks `text` as one who may write.
async fn say(cluster: &Cluster, text: &str) -> Result<(), Unanswered> {
    let queries = Queries::new(cluster);
    queries.gql(HERE, text, &BTreeMap::new()).await.map(|_| ())
}

/// What `reader` counts by `text`.
async fn counted(queries: &Queries<'_, Cluster>, reader: Option<u8>, text: Text) -> Vec<Value> {
    let reader = reader.map(someone);
    let parameters = BTreeMap::new();
    let queries = queries.by(reader);
    let answer = queries.ask(HERE, text.clone(), &parameters).await;
    let answer = answer.unwrap_or_else(|error| panic!("{text:?}: {error}"));
    answer.rows()[0].clone()
}

//= docs/queries.md#permissions
//# What someone may not see is answered as if it did not exist
#[test]
fn one_is_answered_as_if_there_were_what_they_may_see() {
    SimRuntime::with_seed(61).block_on(async {
        let cluster = cluster(61).await;
        say(&cluster, PEOPLE).await.unwrap();
        // They know the names, and who saw what, from query to query.
        let queries = Queries::new(&cluster);
        let nodes = || Text::gql("MATCH (n) RETURN count(*) AS n, count(n.ill) AS ill");
        let edges = || Text::gql("MATCH ()-[e]->() RETURN count(*) AS n, count(e.since) AS s");
        let table = || Text::sql("SELECT count(*), count(ill) FROM person");
        let counts = |some: [i64; 2]| some.map(Value::Int64).to_vec();
        let all = counts([3, 2]);
        assert_eq!(counted(&queries, None, nodes()).await, all, "nobody said");

        for (text, everyone, own) in [
            (
                "GRANT MATCH ON GRAPH CURRENT_GRAPH NODES Person TO PUBLIC",
                [[2, 0], [0, 0], [2, 0]],
                [[2, 0], [0, 0], [2, 0]],
            ),
            (
                "GRANT READ ON GRAPH CURRENT_GRAPH NODES Person {ill} TO PRINCIPAL '$me'",
                [[2, 0], [0, 0], [2, 0]],
                [[2, 2], [0, 0], [2, 2]],
            ),
            (
                "GRANT TRAVERSE ON GRAPH CURRENT_GRAPH EDGES * TO PRINCIPAL '$me'",
                [[2, 0], [0, 0], [2, 0]],
                [[2, 2], [1, 0], [2, 2]],
            ),
            (
                "GRANT MATCH ON GRAPH CURRENT_GRAPH NODES * TO PRINCIPAL '$me'",
                [[2, 0], [0, 0], [2, 0]],
                [[3, 2], [2, 0], [2, 2]],
            ),
            (
                "GRANT READ ON GRAPH CURRENT_GRAPH EDGES KNOWS {since} TO PUBLIC",
                [[2, 0], [0, 0], [2, 0]],
                [[3, 2], [2, 1], [2, 2]],
            ),
            (
                "REVOKE READ ON GRAPH CURRENT_GRAPH NODES Person {ill} FROM PRINCIPAL '$me'",
                [[2, 0], [0, 0], [2, 0]],
                [[3, 0], [2, 1], [2, 0]],
            ),
        ] {
            let text = text.replace("$me", &someone(1).to_string());
            say(&cluster, &text).await.unwrap();
            for (reader, sees) in [(None, everyone), (Some(2), everyone), (Some(1), own)] {
                let told =
                    [nodes(), edges(), table()].map(|asked| counted(&queries, reader, asked));
                assert_eq!(
                    join_all(told).await,
                    sees.map(counts),
                    "{reader:?} after {text}"
                );
            }
        }
        let trusted = queries.read(HERE, nodes(), &BTreeMap::new()).await;
        assert_eq!(trusted.unwrap().rows(), [all], "whom the graph is open to");
    });
}

/// Whatever was sold, to whom the one who asks is.
const SOLD: &str = "GRANT MATCH ON GRAPH CURRENT_GRAPH NODES Order FOR (o:Order) \
    WHERE EXISTS { (o)-[:BY]->(p:Person) WHERE p.who = MSG_CALLER() } TO PUBLIC";

#[test]
fn each_is_told_of_what_is_their_own() {
    SimRuntime::with_seed(70).block_on(async {
        let cluster = cluster(70).await;
        let [ada, bob] = [1, 2].map(|byte| someone(byte).to_string());
        for text in [
            format!("INSERT (:Person {{who: '{ada}'}}), (:Person {{who: '{bob}'}})"),
            format!("INSERT (:Note {{owner: '{ada}'}}), (:Note {{owner: '{bob}'}}), (:Note)"),
            format!("INSERT (:Order {{no: 1, to: '{ada}'}}), (:Order {{no: 2, to: '{ada}'}})"),
            format!("INSERT (:Order {{no: 3, to: '{bob}'}}), (:Order {{no: 4}})"),
            "MATCH (o:Order), (p:Person) WHERE o.to = p.who \
             INSERT (o)-[:BY {open: o.no <> 2}]->(p)"
                .to_owned(),
        ] {
            say(&cluster, &text).await.unwrap();
        }
        let queries = Queries::new(&cluster);
        let ask = async |text: Text, wanted: [&[i64]; 3]| {
            for (reader, counts) in [Some(1), Some(2), None].into_iter().zip(wanted) {
                let told = counted(&queries, reader, text.clone()).await;
                let counts: Vec<_> = counts.iter().copied().map(Value::Int64).collect();
                assert_eq!(told, counts, "{reader:?}: {text:?}");
            }
        };
        let orders = || Text::gql("MATCH (o:Order) RETURN count(*) AS n, count(o.no) AS no");
        let bought = || Text::gql("MATCH (:Order)-[b:BY]->(:Person) RETURN count(*) AS n");
        let notes = || Text::sql("SELECT count(*) FROM note");
        for text in [
            SOLD,
            "GRANT READ ON GRAPH CURRENT_GRAPH NODES Order {no} TO PUBLIC",
            "GRANT MATCH ON GRAPH CURRENT_GRAPH NODES Note FOR (n:Note) \
             WHERE n.owner = MSG_CALLER() TO PUBLIC",
        ] {
            say(&cluster, text).await.unwrap();
        }
        // By a look at all of them, and by an index.
        for index in [None, Some("CREATE INDEX who FOR (p:Person) ON (p.who)")] {
            if let Some(index) = index {
                say(&cluster, index).await.unwrap();
            }
            ask(orders(), [&[2, 2], &[1, 1], &[0, 0]]).await;
            ask(notes(), [&[1], &[1], &[0]]).await;
            ask(bought(), [&[0], &[0], &[0]]).await;
        }
        for text in [
            "GRANT MATCH ON GRAPH CURRENT_GRAPH NODES Person TO PUBLIC",
            "GRANT TRAVERSE ON GRAPH CURRENT_GRAPH EDGES BY FOR ()-[b:BY]->() \
             WHERE b.open = true TO PUBLIC",
        ] {
            say(&cluster, text).await.unwrap();
        }
        ask(bought(), [&[1], &[1], &[0]]).await;
        ask(orders(), [&[2, 2], &[1, 1], &[0, 0]]).await;

        // It goes with what is written, and with the permit.
        let sold = format!(
            "MATCH (o:Order {{no: 4}}), (p:Person {{who: '{bob}'}}) \
                            INSERT (o)-[:BY]->(p)"
        );
        say(&cluster, &sold).await.unwrap();
        ask(orders(), [&[2, 2], &[2, 2], &[0, 0]]).await;
        say(
            &cluster,
            &format!("MATCH (p:Person {{who: '{ada}'}}) SET p.who = 'gone'"),
        )
        .await
        .unwrap();
        ask(orders(), [&[0, 0], &[2, 2], &[0, 0]]).await;
        let back = SOLD
            .replacen("GRANT", "REVOKE", 1)
            .replace(" TO PUBLIC", " FROM PUBLIC");
        say(&cluster, &back).await.unwrap();
        ask(orders(), [&[0, 0]; 3]).await;
    });
}

//= docs/tables.md#views
//# To whoever may not see one of the tables or columns that it reads, the
//# view itself is not there.
//= docs/tables.md#comments
//# show it to those who may see what it is on
//= docs/postgresql.md#say-who-may-connect
//# Hidden tables and columns are missing from `pg_catalog` too.
#[test]
fn the_system_tells_of_the_tables_that_one_may_see() {
    SimRuntime::with_seed(68).block_on(async {
        let cluster = cluster(68).await;
        let queries = Queries::new(&cluster);
        let none = BTreeMap::new();
        for table in [
            "CREATE TABLE person (name TEXT, ill TEXT)",
            "CREATE TABLE doctor (name TEXT)",
            "COMMENT ON TABLE person IS 'of anyone'",
            "COMMENT ON COLUMN person.ill IS 'of illness'",
            "COMMENT ON TABLE doctor IS 'of doctors'",
            "CREATE VIEW names AS SELECT name FROM person",
            "CREATE VIEW illnesses AS SELECT name, ill FROM person",
            "CREATE VIEW both_of AS SELECT names.name FROM names, illnesses",
            "CREATE VIEW doctors AS SELECT name FROM doctor",
        ] {
            let _made = queries.sql(HERE, table, &[]).await.unwrap();
        }
        for grant in [
            "GRANT MATCH ON GRAPH CURRENT_GRAPH NODES person TO PUBLIC",
            "GRANT READ ON GRAPH CURRENT_GRAPH NODES person { name } TO PUBLIC",
        ] {
            say(&cluster, grant).await.unwrap();
        }
        let columns = "SELECT table_name, column_name FROM information_schema.columns \
                       WHERE table_schema = 'public' AND column_name IN ('name', 'ill') \
                       ORDER BY table_name, column_name";
        let told = |answer: Result<oleaph_query::Answer, Unanswered>| {
            let answer = answer.unwrap_or_else(|error| panic!("{error}"));
            format!("{:?}", answer.rows())
        };
        let public = queries.by(None);
        let seen = told(public.ask(HERE, Text::sql(columns), &none).await);
        let mut within = public.begin(HERE);
        let seen_within = told(within.ask(Text::sql(columns), &none).await);
        assert_eq!(seen_within, seen);
        let all = told(queries.read(HERE, Text::sql(columns), &none).await);
        for (name, there) in [("person", "is"), ("ill", "is not"), ("doctor", "is not")] {
            assert!(all.contains(name), "{all}");
            assert_eq!(seen.contains(name), there == "is", "{seen}");
        }
        // Whoever may change what they never read knows its names alone.
        let written = [
            "GRANT UPDATE ON GRAPH CURRENT_GRAPH NODES person { ill } TO PUBLIC",
            "GRANT UPDATE ON GRAPH CURRENT_GRAPH NODES doctor { name } TO PUBLIC",
        ];
        for grants in [&[][..], &written] {
            for grant in grants {
                say(&cluster, grant).await.unwrap();
            }
            let said = "SELECT description FROM pg_description \
                        WHERE description NOT LIKE '%schema'";
            let comments = public.ask(HERE, Text::sql(said), &none).await;
            assert_eq!(comments.unwrap().rows(), [[Value::from("of anyone")]]);
            let views = "SELECT viewname FROM pg_views WHERE schemaname = 'public'";
            let views = public.ask(HERE, Text::sql(views), &none).await;
            assert_eq!(views.unwrap().rows(), [[Value::from("names")]]);
        }
        for (view, there) in [
            ("names", "is"),
            ("illnesses", "is not"),
            ("both_of", "is not"),
            ("doctors", "is not"),
        ] {
            let read = format!("SELECT * FROM {view}");
            let own = queries.read(HERE, Text::sql(&read), &none).await;
            assert!(own.is_ok(), "{view}: {own:?}");
            let theirs = public.ask(HERE, Text::sql(&read), &none).await;
            assert_eq!(theirs.is_ok(), there == "is", "{view}: {theirs:?}");
        }
    });
}

#[test]
fn who_may_do_what_goes_by_the_names_of_the_transaction_that_says_so() {
    SimRuntime::with_seed(766).block_on(async {
        let cluster = cluster(766).await;
        let trusted = Queries::new(&cluster);
        let public = trusted.by(None);
        let none = BTreeMap::new();
        for text in [
            "CREATE TABLE person (name TEXT, ill TEXT)",
            "INSERT INTO person VALUES ('Ada', 'yes')",
            "GRANT SELECT (name) ON person TO PUBLIC",
        ] {
            drop(trusted.sql(HERE, text, &[]).await.unwrap());
        }
        for (made, seen, unseen) in [
            // What was granted before, and in it, before the name and after.
            (
                &[
                    "ALTER TABLE person RENAME COLUMN name TO called",
                    "ALTER TABLE person ADD COLUMN age INT DEFAULT 7",
                    "GRANT SELECT (age) ON person TO PUBLIC",
                    "ALTER TABLE person RENAME COLUMN age TO years",
                    "ALTER TABLE person RENAME TO patient",
                ][..],
                "SELECT called, years FROM patient",
                "SELECT ill FROM patient",
            ),
            (
                &["ALTER TABLE patient RENAME COLUMN years TO since"],
                "SELECT called, since FROM patient",
                "SELECT ill FROM patient",
            ),
            (
                &[
                    "ALTER TABLE patient RENAME COLUMN called TO name",
                    "REVOKE SELECT (name) ON patient FROM PUBLIC",
                ],
                "SELECT since FROM patient",
                "SELECT name FROM patient",
            ),
        ] {
            let mut within = trusted.begin(HERE);
            for text in made {
                drop(within.ask(Text::sql(*text), &none).await.unwrap());
            }
            within.commit().await.unwrap();
            let answer = public.ask(HERE, Text::sql(seen), &none).await.unwrap();
            assert_eq!(answer.rows().len(), 1, "{seen}");
            assert!(!answer.rows()[0].contains(&Value::Null), "{seen}");
            let refused = public.ask(HERE, Text::sql(unseen), &none).await;
            assert!(refused.is_err(), "{unseen}: {refused:?}");
        }
    });
}

#[test]
fn what_is_computed_tells_nobody_of_a_column_that_they_do_not_see() {
    SimRuntime::with_seed(765).block_on(async {
        let cluster = cluster(765).await;
        let queries = Queries::new(&cluster);
        let none = BTreeMap::new();
        for statement in [
            "CREATE TABLE person (name TEXT, mail TEXT, \
             low TEXT GENERATED ALWAYS AS (lower(mail)) STORED)",
            "CREATE INDEX lows ON person (lower(mail))",
            "CREATE INDEX adas ON person (name) WHERE mail = 'Ada@x'",
            "INSERT INTO person (name, mail) VALUES ('Ada', 'Ada@x'), ('Bob', 'Bob@x')",
        ] {
            let _made = queries.sql(HERE, statement, &[]).await.unwrap();
        }
        let asked = [
            "SELECT name FROM person WHERE lower(mail) = 'ada@x'",
            "SELECT name FROM person WHERE name = 'Ada' AND mail = 'Ada@x'",
            "SELECT name FROM person WHERE low = 'ada@x'",
            "SELECT low FROM person WHERE name = 'Ada' AND low IS NOT NULL",
            "SELECT indexname FROM pg_indexes WHERE tablename = 'person' AND indexname <> 'x'",
            "SELECT column_name FROM information_schema.columns \
             WHERE generation_expression IS NOT NULL",
        ];
        for text in asked {
            let all = queries.read(HERE, Text::sql(text), &none).await.unwrap();
            assert!(!all.rows().is_empty(), "{text}");
        }
        for (grant, seen) in [
            (
                "GRANT MATCH ON GRAPH CURRENT_GRAPH NODES person TO PUBLIC",
                [0; 6],
            ),
            (
                "GRANT READ ON GRAPH CURRENT_GRAPH NODES person { name } TO PUBLIC",
                [0; 6],
            ),
            // What was computed is a column as any other, once it is granted.
            (
                "GRANT READ ON GRAPH CURRENT_GRAPH NODES person { low } TO PUBLIC",
                [0, 0, 1, 1, 0, 0],
            ),
        ] {
            say(&cluster, grant).await.unwrap();
            let public = queries.by(None);
            let mut told = Vec::new();
            for text in asked {
                let answer = public.ask(HERE, Text::sql(text), &none).await;
                told.push(answer.map_or(0, |answer| answer.rows().len()));
            }
            assert_eq!(told, seen, "{grant}");
        }
    });
}

//= docs/queries.md#seeing-what-is-granted
//# A sequence is listed only to those who see the column that it belongs to,
//# and `has_sequence_privilege(…, 'USAGE')` says whether they may take its
//# numbers.
#[test]
fn the_system_tells_of_a_sequence_with_the_column_that_has_its_numbers() {
    SimRuntime::with_seed(71).block_on(async {
        let cluster = cluster(71).await;
        let trusted = Queries::new(&cluster);
        for text in [
            "CREATE TABLE seen (id SERIAL, much INT)",
            "CREATE TABLE unseen (id SERIAL)",
            "CREATE SEQUENCE hidden OWNED BY seen.much",
            "CREATE SEQUENCE alone",
            "GRANT SELECT (id) ON seen TO PUBLIC",
        ] {
            drop(trusted.sql(HERE, text, &[]).await.unwrap());
        }
        for (from, name) in [
            ("information_schema.sequences", "sequence_name"),
            ("pg_sequences", "sequencename"),
            ("pg_class WHERE relkind = 'S'", "relname"),
            ("pg_sequence", "seqrelid::regclass::text"),
        ] {
            let text = format!("SELECT {name} AS name FROM {from} ORDER BY 1");
            let ask = async |queries: &Queries<'_, Cluster>| {
                let answer = queries.sql(HERE, &text, &[]).await.unwrap();
                let names = answer.rows().iter().map(|row| told(&row[0]));
                names.collect::<Vec<_>>()
            };
            let all = ["alone", "hidden", "seen_id_seq", "unseen_id_seq"];
            assert_eq!(ask(&trusted).await, all, "{text}");
            assert_eq!(ask(&trusted.by(None)).await, ["seen_id_seq"], "{text}");
        }
    });
}

#[test]
fn what_the_system_tells_beside_a_table_is_as_it_is_now() {
    const THERE: &str = "SELECT k.name FROM kept k JOIN pg_catalog.pg_class c \
                         ON c.relname = k.name ORDER BY 1";
    SimRuntime::with_seed(141).block_on(async {
        let cluster = cluster(141).await;
        let trusted = Queries::new(&cluster);
        let does = async |queries: &Queries<'_, Cluster>, text: &str| {
            drop(queries.sql(HERE, text, &[]).await.unwrap());
        };
        for text in [
            "CREATE TABLE kept (name TEXT)",
            "CREATE TABLE seen (id INT)",
            "CREATE TABLE unseen (id INT)",
            "INSERT INTO kept VALUES ('seen'), ('unseen'), ('newer'), ('nowhere')",
            "GRANT SELECT ON kept TO PUBLIC",
            "GRANT SELECT ON seen TO PUBLIC",
        ] {
            does(&trusted, text).await;
        }
        let ask = async |queries: &Queries<'_, Cluster>, text: &str| {
            let answer = queries.sql(HERE, text, &[]).await.unwrap();
            let names = answer.rows().iter().map(|row| told(&row[0]));
            names.collect::<Vec<_>>()
        };
        let anyone = trusted.by(None);
        assert_eq!(ask(&trusted, THERE).await, ["seen", "unseen"]);
        assert_eq!(ask(&anyone, THERE).await, ["seen"]);
        // Nobody who asks here has heard of what is done elsewhere.
        let elsewhere = Queries::new(&cluster);
        does(&elsewhere, "CREATE TABLE newer (id INT)").await;
        assert_eq!(ask(&trusted, THERE).await, ["newer", "seen", "unseen"]);
        does(&elsewhere, "GRANT SELECT ON newer TO PUBLIC").await;
        assert_eq!(ask(&anyone, THERE).await, ["newer", "seen"]);
        let granted = "SELECT k.name FROM kept k JOIN pg_class c ON c.relname = k.name \
                       WHERE array_length(c.relacl, 1) > 1 ORDER BY 1";
        assert_eq!(ask(&trusted, granted).await, ["newer", "seen"]);
        does(&elsewhere, "REVOKE SELECT ON newer FROM PUBLIC").await;
        assert_eq!(ask(&trusted, granted).await, ["seen"]);
        assert_eq!(ask(&anyone, THERE).await, ["seen"]);
        // A change is told the same.
        does(&elsewhere, "CREATE TABLE newest (id INT)").await;
        let written = "INSERT INTO kept SELECT relname FROM pg_class WHERE relname = 'newest' \
                       RETURNING name";
        assert_eq!(ask(&trusted, written).await, ["newest"]);
        does(&elsewhere, "GRANT SELECT ON newest TO PUBLIC").await;
        let gone = "DELETE FROM kept WHERE name IN (SELECT relname FROM pg_class \
                    WHERE array_length(relacl, 1) > 1) RETURNING name";
        let mut gone = ask(&trusted, gone).await;
        gone.sort();
        assert_eq!(gone, ["newest", "seen"]);
    });
}

#[test]
fn the_system_tells_who_was_granted_what() {
    const WHO: &str = "SELECT grantee, privilege_type FROM information_schema.table_privileges \
                       WHERE table_name = 'note' ORDER BY 1, 2";
    SimRuntime::with_seed(69).block_on(async {
        let cluster = cluster(69).await;
        let trusted = Queries::new(&cluster);
        let none = BTreeMap::new();
        let text = |cells: &[Value]| {
            let cells = cells.iter().map(told);
            cells.collect::<Vec<_>>().join(" ")
        };
        let told = |answer: Result<oleaph_query::Answer, Unanswered>| {
            let answer = answer.unwrap_or_else(|error| panic!("{error}"));
            answer
                .rows()
                .iter()
                .map(|row| text(row))
                .collect::<Vec<_>>()
        };
        let own = ["DELETE", "INSERT", "SELECT", "UPDATE"].map(|word| format!("oleaph {word}"));
        let _made = trusted
            .sql(HERE, "CREATE TABLE note (owner TEXT)", &[])
            .await
            .unwrap();
        let public = trusted.by(None);
        let mine = trusted.by(Some(someone(1)));
        let ask = async |queries: &Queries<'_, Cluster>| {
            told(queries.ask(HERE, Text::sql(WHO), &none).await)
        };
        // Where nobody granted anything, whoever is let in reads all.
        assert_eq!(ask(&public).await, ["PUBLIC SELECT"]);
        assert_eq!(ask(&trusted).await, own);

        let me = someone(1).to_string();
        let grant = format!("GRANT UPDATE ON note WHERE owner = current_user TO \"{me}\"");
        let mut within = trusted.begin(HERE);
        let _granted = within.ask(Text::sql(grant), &none).await.unwrap();
        let theirs = format!("{me} UPDATE");
        let mut all = own.to_vec();
        all.push(theirs.clone());
        all.sort();
        let known = told(within.ask(Text::sql(WHO), &none).await);
        assert_eq!(known, all, "it goes by what it did");
        assert_eq!(ask(&trusted).await, own, "nobody else does");
        within.commit().await.unwrap();
        assert_eq!(ask(&trusted).await, all);
        let mut later = trusted.begin(HERE);
        assert_eq!(told(later.ask(Text::sql(WHO), &none).await), all);

        assert!(ask(&public).await.is_empty());
        let policies = "SELECT cmd, qual FROM pg_policies";
        let policies = async |queries: &Queries<'_, Cluster>| {
            told(queries.ask(HERE, Text::sql(policies), &none).await)
        };
        assert_eq!(policies(&trusted).await, ["UPDATE (owner = CURRENT_USER)"]);
        // They see no such table yet, and never why.
        assert!(ask(&mine).await.is_empty());
        let seen = "GRANT SELECT ON note TO PUBLIC";
        drop(trusted.sql(HERE, seen, &[]).await.unwrap());
        let shown = ["PUBLIC SELECT".to_owned(), theirs];
        assert_eq!(ask(&mine).await, shown);
        assert_eq!(ask(&public).await, shown[..1]);
        assert!(policies(&mine).await.is_empty());
    });
}

#[test]
fn who_sees_what_is_for_one_who_may_write_to_say() {
    SimRuntime::with_seed(62).block_on(async {
        let cluster = cluster(62).await;
        let grant = "GRANT MATCH ON GRAPH CURRENT_GRAPH NODES * TO PUBLIC";
        let revoke = "REVOKE MATCH ON GRAPH CURRENT_GRAPH NODES * FROM PUBLIC";
        let queries = Queries::new(&cluster);
        let none = BTreeMap::new();
        let read = queries.read(HERE, Text::gql(grant), &none).await;
        let is_refused = matches!(read, Err(Unanswered::Unfit(Unfit::Granting(_))));
        assert!(is_refused, "{read:?}");
        let public = queries.by(None);
        let theirs = public.ask(HERE, Text::gql(grant), &none).await;
        let is_denied = matches!(theirs, Err(Unanswered::Denied(Denial::Declaring)));
        assert!(is_denied, "{theirs:?}");
        let unheld = |said| {
            matches!(
                said,
                Err(Unanswered::Ungranted(Ungranted::Mistaken(Mistaken::Unheld)))
            )
        };
        assert!(unheld(say(&cluster, revoke).await), "nobody said anything");
        for text in [grant, grant, revoke] {
            say(&cluster, text).await.unwrap();
        }
        assert!(unheld(say(&cluster, revoke).await), "it is taken back");
        let nobody = grant.replace("PUBLIC", "PRINCIPAL 'me'");
        let nobody = say(&cluster, &nobody).await;
        let is_nobody = matches!(
            nobody,
            Err(Unanswered::Ungranted(Ungranted::Mistaken(
                Mistaken::Nobody(..)
            )))
        );
        assert!(is_nobody, "{nobody:?}");
        let count = Text::gql("MATCH (n) RETURN count(*) AS n");
        assert_eq!(counted(&queries, None, count).await, [Value::Int64(0)]);
    });
}

/// What someone counts by `text` of the graph as it was at `moment`.
async fn counted_at(
    reads: &Queries<'_, Cluster>,
    moment: Deadline,
    text: &Text,
) -> Result<Vec<Value>, Unanswered> {
    let none = BTreeMap::new();
    let answer = reads.read_at((HERE, moment), text.clone(), &none).await?;
    Ok(answer.rows()[0].clone())
}

#[test]
fn a_moment_is_told_while_who_sees_it_stays() {
    SimRuntime::with_seed(68).block_on(async {
        let cluster = cluster(68).await;
        say(&cluster, PEOPLE).await.unwrap();
        let queries = Queries::new(&cluster);
        let [mine, public] = [Some(someone(1)), None].map(|who| Queries::new(&cluster).by(who));
        let nodes = &Text::gql("MATCH (n) RETURN count(*) AS n, count(n.ill) AS ill");
        let counts = |some: [i64; 2]| some.map(Value::Int64).to_vec();
        let is_changed = |told: &Result<_, _>| {
            matches!(
                told,
                Err(Unanswered::Ungranted(Ungranted::Client(Contended)))
            )
        };
        let first = cluster.now();
        say(&cluster, "INSERT (:Person)").await.unwrap();
        for reads in [&mine, &public] {
            let told = counted_at(reads, first, nodes).await.unwrap();
            assert_eq!(told, counts([3, 2]), "nobody ever said");
        }

        say(
            &cluster,
            "GRANT MATCH ON GRAPH CURRENT_GRAPH NODES Person TO PUBLIC",
        )
        .await
        .unwrap();
        let ill = format!(
            "GRANT READ ON GRAPH CURRENT_GRAPH NODES Person {{ill}} TO PRINCIPAL '{}'",
            someone(1)
        );
        say(&cluster, &ill).await.unwrap();
        for reads in [&mine, &public] {
            let told = counted_at(reads, first, nodes).await;
            assert!(is_changed(&told), "it was another time: {told:?}");
        }
        let second = cluster.now();
        say(&cluster, "INSERT (:Person)").await.unwrap();
        let sees = [(&mine, [3, 2], [4, 2]), (&public, [3, 0], [4, 0])];
        for (reads, then, now) in sees {
            // By what is known, and by what is not.
            for _ in 0..2 {
                let told = counted_at(reads, second, nodes).await.unwrap();
                assert_eq!(told, counts(then));
            }
            let told = reads.read(HERE, nodes.clone(), &BTreeMap::new()).await;
            assert_eq!(told.unwrap().rows(), [counts(now)]);
        }

        // Then it was a secret, and now it is none.
        let shown = ill.replace(&format!("PRINCIPAL '{}'", someone(1)), "PUBLIC");
        say(&cluster, &shown).await.unwrap();
        let told = counted_at(&public, second, nodes).await;
        assert!(is_changed(&told), "{told:?}");
        let none = BTreeMap::new();
        let trusted = queries.read_at((HERE, second), nodes.clone(), &none);
        assert_eq!(trusted.await.unwrap().rows(), [counts([4, 2])]);
    });
}

#[test]
fn what_a_query_gives_is_told_as_far_as_it_is_seen() {
    SimRuntime::with_seed(69).block_on(async {
        let cluster = cluster(69).await;
        let queries = Queries::new(&cluster);
        let [mine, public] = [Some(someone(1)), None].map(|who| Queries::new(&cluster).by(who));
        let none = BTreeMap::new();
        let table = "CREATE TABLE t (k INT PRIMARY KEY, name TEXT, ill INT)";
        let _made = queries.ask(HERE, Text::sql(table), &none).await.unwrap();
        let named = &Parsed::of(&Text::sql("SELECT name FROM t")).unwrap();
        let ill = &Parsed::of(&Text::sql("SELECT ill FROM t")).unwrap();
        for parsed in [named, ill] {
            let whole = queries.shape(HERE, parsed).await.unwrap();
            assert_ne!(whole.columns[0].value_type, Type::Unknown);
            for reads in [&mine, &public] {
                let told = reads.shape(HERE, parsed).await.unwrap();
                assert_eq!(format!("{told:?}"), format!("{whole:?}"));
            }
        }
        let to = format!("PRINCIPAL '{}'", someone(1));
        for (what, whom) in [("k, name", "PUBLIC"), ("ill", &to)] {
            for text in [
                format!("GRANT MATCH ON GRAPH CURRENT_GRAPH NODES t TO {whom}"),
                format!("GRANT READ ON GRAPH CURRENT_GRAPH NODES t {{{what}}} TO {whom}"),
            ] {
                say(&cluster, &text).await.unwrap();
            }
        }
        for (reads, parsed, is_seen) in [
            (&mine, named, true),
            (&mine, ill, true),
            (&public, named, true),
            (&public, ill, false),
        ] {
            let shape = reads.shape(HERE, parsed).await;
            assert_eq!(shape.is_ok(), is_seen, "{shape:?}");
        }
        assert!(queries.shape(HERE, ill).await.is_ok(), "it is there");
    });
}

#[test]
fn whoever_was_granted_a_part_has_nobody_told_of_anything() {
    SimRuntime::with_seed(71).block_on(async {
        let cluster = cluster(71).await;
        let queries = Queries::new(&cluster).heeded(1);
        let none = BTreeMap::new();
        let table = "CREATE TABLE t (k INT PRIMARY KEY)";
        let _made = queries.ask(HERE, Text::sql(table), &none).await.unwrap();
        for (what, whole) in [("MATCH", ""), ("READ", " {k}"), ("CREATE", " {k}")] {
            let to = format!("PRINCIPAL '{}'", someone(1));
            let text = format!("GRANT {what} ON GRAPH CURRENT_GRAPH NODES t{whole} TO {to}");
            say(&cluster, &text).await.unwrap();
        }
        let add = |k: u8, more: &str| format!("INSERT INTO t VALUES ({k}){more}");
        let telling = " RETURNING pg_notify('a', 'x')";
        for theirs in [
            queries.by(Some(someone(1))),
            queries.by(Some(someone(1))).heeded(1),
        ] {
            let text = add(1, telling);
            let refused = theirs.ask(HERE, Text::sql(&text), &none).await;
            let error = refused.unwrap_err().to_string();
            assert!(error.contains("listen and notify"), "{error}");
        }
        let theirs = queries.by(Some(someone(1)));
        let silent = Text::sql(add(1, ""));
        let _added = theirs.ask(HERE, silent, &none).await.unwrap();
        let heard = Text::sql(add(2, telling));
        let answer = queries.ask(HERE, heard, &none).await.unwrap();
        assert_eq!(answer.notices().count(), 1);
    });
}

/// How often what everyone sees becomes a secret.
const TURNS: usize = 12;

/// Shows everyone what a node says, takes that back before it says a secret,
/// and so on, as who sees what goes from shard to shard.
async fn keep_secrets(cluster: &Cluster) {
    let to = "READ ON GRAPH CURRENT_GRAPH NODES N {says}";
    for turn in 0..TURNS {
        for text in [
            "MATCH (n:N) SET n.says = 'hello'".to_owned(),
            format!("GRANT {to} TO PUBLIC"),
            format!("REVOKE {to} FROM PUBLIC"),
            "MATCH (n:N) SET n.says = 'secret'".to_owned(),
        ] {
            say(cluster, &text).await.unwrap();
            SimRuntime::sleep(Duration::from_millis(30)).await;
        }
        if turn % 3 == 0 {
            let number = Slot::of(b"grants").get();
            let [start, end] = [number, number + 1].map(|at| Slot::new(at).unwrap().start());
            hand_over_span(cluster, start.to_vec()..end.to_vec()).await;
        }
    }
}

/// Counts in `told` what a node says to everyone, again and again.
async fn listen(queries: &Queries<'_, Cluster>, told: &mut BTreeMap<String, u32>) {
    loop {
        SimRuntime::sleep(Duration::from_millis(3)).await;
        let text = Text::gql("MATCH (n:N) RETURN n.says AS says");
        let answer = queries.by(None).ask(HERE, text, &BTreeMap::new()).await;
        let says = match answer {
            Ok(answer) => format!("{:?}", answer.rows()),
            Err(Unanswered::Broken(_) | Unanswered::Ungranted(_)) => continue,
            Err(error) => panic!("{error}"),
        };
        assert!(!says.contains("secret"), "{says}");
        let count = told.entry(says).or_default();
        *count = count.saturating_add(1);
    }
}

//= docs/queries.md#permissions
//# A query that starts after a `REVOKE` returned answers under the new
//# permissions
#[test]
fn nobody_reads_a_secret_that_was_written_once_they_may_not() {
    for seed in 63..67 {
        SimRuntime::with_seed(seed).block_on(async {
            let cluster = cluster(seed).await;
            for text in [
                "GRANT MATCH ON GRAPH CURRENT_GRAPH NODES * TO PUBLIC",
                "INSERT (:N {says: 'secret'})",
            ] {
                say(&cluster, text).await.unwrap();
            }
            let queries = Queries::new(&cluster);
            let mut told = BTreeMap::new();
            let ask = async { listen(&queries, &mut told).await };
            let _done = select(pin!(keep_secrets(&cluster)), pin!(ask)).await;
            assert_eq!(told.len(), 2, "{seed}: hello, and nothing: {told:?}");
        });
    }
}

/// What a cell reads as.
fn told(cell: &Value) -> String {
    if let Value::Text(text) = cell {
        text.clone()
    } else {
        cell.to_string()
    }
}
