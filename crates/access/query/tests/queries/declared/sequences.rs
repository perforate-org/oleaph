//! Sequences that are there by themselves, and what is asked of any.

use std::collections::BTreeMap;
use std::time::Duration;

use oleaph_gql::{Memory, Whose};
use oleaph_query::{Queries, Text, Value};
use oleaph_raft::rt::AsyncRuntime as _;
use openraft_rt_sim::SimRuntime;

use super::together::Within;
use super::{Asked, counts_kept, numbers, over};
use crate::graph::HERE;

/// The numbers that `text`, which asks for one, comes to.
async fn number_of(asked: &Asked<'_>, text: &str) -> i64 {
    match *numbers(&asked.sql(text).await) {
        [number] => number,
        ref other => panic!("{text}: {other:?}"),
    }
}

#[test]
fn a_sequence_counts_as_it_was_made_to() {
    over(700, async |cluster| {
        let asked = Asked(cluster);
        asked
            .does("CREATE SEQUENCE down INCREMENT BY -5 MINVALUE -7 MAXVALUE 10 START WITH 10")
            .await;
        asked.does("CREATE SEQUENCE s START 7").await;
        for wanted in [10, 5, 0, -5] {
            assert_eq!(number_of(&asked, "SELECT nextval('down')").await, wanted);
        }
        asked
            .sql_fails("SELECT nextval('down')", "reached the last number")
            .await;
        // Names are read as SQL writes them.
        let texts = ["'s'", "'public.S'", "'\"s\"'::regclass"];
        for (name, wanted) in texts.into_iter().zip(7..) {
            let next = format!("SELECT nextval({name})");
            assert_eq!(number_of(&asked, &next).await, wanted, "{name}");
        }
        assert_eq!(counts_kept(cluster).await, 2);
        asked.sql_fails("CREATE SEQUENCE S", "there is").await;
        asked.does("CREATE SEQUENCE IF NOT EXISTS s").await;
        asked.does("DROP SEQUENCE s").await;
        asked.does("DROP SEQUENCE down").await;
        assert_eq!(counts_kept(cluster).await, 0);
        asked
            .sql_fails("SELECT nextval('s')", "the sequence s does not exist")
            .await;
        asked.does("DROP SEQUENCE IF EXISTS s").await;
    });
}

#[test]
fn a_sequence_is_a_table_of_one_row() {
    over(738, async |cluster| {
        let asked = Asked(cluster);
        asked
            .does("CREATE SEQUENCE \"it's\" START 5 MINVALUE 5 INCREMENT 2")
            .await;
        asked
            .does("CREATE TABLE t (id SERIAL PRIMARY KEY, name TEXT)")
            .await;
        let read = async |of: &str| {
            let row = format!("SELECT last_value, log_cnt, is_called FROM public.{of}");
            asked.sql(&row).await
        };
        let row = |last, is_called| [[Value::Int64(last), Value::Int64(0), Value::Bool(is_called)]];
        let named = "\"it's\"";
        assert_eq!(read(named).await, row(5, false), "none was given");
        assert_eq!(read("t_id_seq").await, row(1, false));
        let next = "SELECT nextval('\"it''s\"')";
        for wanted in [5, 7] {
            assert_eq!(number_of(&asked, next).await, wanted);
        }
        // Some are taken ahead of who asks for them.
        assert_eq!(read(named).await, row(7, true));
        let set = "SELECT setval('\"it''s\"', 21)";
        assert_eq!(number_of(&asked, set).await, 21);
        assert_eq!(read(named).await, row(21, true));
        let back = "SELECT setval('\"it''s\"', 5, false)";
        assert_eq!(number_of(&asked, back).await, 5);
        assert_eq!(read(named).await, row(5, false), "as it was at first");
        let ids = "INSERT INTO t (name) VALUES ('a'), ('b') RETURNING id";
        assert_eq!(numbers(&asked.sql(ids).await), [1, 2]);
        assert_eq!(read("t_id_seq").await, row(2, true));
        let last = "SELECT pg_sequence_last_value('t_id_seq'), pg_sequence_last_value(NULL)";
        assert_eq!(asked.sql(last).await, [[Value::Int64(2), Value::Null]]);
        // Also where rows are taken wherever the graph is.
        let beside = "SELECT pg_sequence_last_value('t_id_seq'), pg_sequence_last_value(NULL) \
                      FROM t WHERE name = 'a'";
        assert_eq!(asked.sql(beside).await, [[Value::Int64(2), Value::Null]]);
        let reset = "SELECT pg_sequence_last_value('\"it''s\"') FROM t WHERE name = 'a'";
        assert_eq!(asked.sql(reset).await, [[Value::Null]]);
        let both = "SELECT t.name, s.last_value, pg_sequence_last_value('t_id_seq') \
                    FROM t, \"it's\" AS s WHERE t.id > 1";
        let found = [Value::Text("b".into()), Value::Int64(5), Value::Int64(2)];
        assert_eq!(asked.sql(both).await, [found], "as it is set");
        asked.does("CREATE TABLE u (name TEXT)").await;
        asked.does("INSERT INTO u VALUES ('c')").await;
        let other = "SELECT name, pg_sequence_last_value('t_id_seq') FROM u WHERE name > 'a'";
        let other_row = [Value::Text("c".into()), Value::Int64(2)];
        assert_eq!(
            asked.sql(other).await,
            std::slice::from_ref(&other_row),
            "of a table not read"
        );
        let in_gql = "MATCH (n:u) WHERE n.name > 'a' \
                      CALL pg_sequence_last_value(['t_id_seq']) YIELD value RETURN n.name, value";
        assert_eq!(asked.gql(in_gql).await, [other_row], "in GQL");
        asked.sql_fails("SELECT * FROM u_id_seq", "u_id_seq").await;
    });
}

#[test]
fn a_sequence_goes_on_from_where_it_is_set() {
    over(701, async |cluster| {
        let asked = Asked(cluster);
        asked
            .does("CREATE SEQUENCE s INCREMENT BY 3 MAXVALUE 100")
            .await;
        assert_eq!(number_of(&asked, "SELECT setval('s', 20)").await, 20);
        assert_eq!(number_of(&asked, "SELECT nextval('s')").await, 23);
        assert_eq!(number_of(&asked, "SELECT setval('s', 20, false)").await, 20);
        assert_eq!(number_of(&asked, "SELECT nextval('s')").await, 20);
        for (number, wanted) in [("'50'", 50), ("7::smallint", 7)] {
            let set = format!("SELECT setval('s', {number})");
            assert_eq!(number_of(&asked, &set).await, wanted, "{set}");
        }
        for set in ["setval('s', NULL)", "setval('s', 5, NULL)"] {
            let none = asked.sql(&format!("SELECT {set} IS NULL")).await;
            assert_eq!(none, [[Value::Bool(true)]], "{set}");
        }
        assert_eq!(number_of(&asked, "SELECT nextval('s')").await, 10);
        asked
            .sql_fails("SELECT setval('s', 101)", "out of bounds")
            .await;
        asked.does("ALTER SEQUENCE s RESTART WITH 50").await;
        assert_eq!(number_of(&asked, "SELECT nextval('s')").await, 50);
        asked.does("ALTER SEQUENCE s RESTART").await;
        assert_eq!(number_of(&asked, "SELECT nextval('s')").await, 1);
        // As a database is told that goes on after rows it was given.
        asked.does("CREATE TABLE t (id SERIAL, name TEXT)").await;
        asked.does("INSERT INTO t (id) VALUES (41), (42)").await;
        let set = "SELECT setval(pg_get_serial_sequence('\"t\"', 'id'), \
                   coalesce(max(\"id\"), 1), max(\"id\") IS NOT null) FROM \"t\"";
        assert_eq!(number_of(&asked, set).await, 42);
        let made = "INSERT INTO t (name) VALUES ('a') RETURNING id";
        assert_eq!(number_of(&asked, made).await, 43);
        asked
            .does("ALTER TABLE t ALTER COLUMN id DROP DEFAULT")
            .await;
        let none = asked
            .sql("SELECT nextval(pg_get_serial_sequence('t', 'id')) IS NULL")
            .await;
        assert_eq!(none, [[Value::Bool(true)]]);
    });
}

#[test]
fn whoever_took_numbers_ahead_heeds_that_they_are_set() {
    over(702, async |cluster| {
        let asked = Asked(cluster);
        asked.does("CREATE SEQUENCE s").await;
        let queries = Queries::new(cluster);
        let next = async || {
            let none = BTreeMap::new();
            let next = Text::sql("SELECT nextval('s')");
            let answer = queries.ask(HERE, next, &none).await.unwrap();
            numbers(answer.rows())
        };
        for wanted in 1..=6 {
            assert_eq!(next().await, [wanted]);
        }
        assert_eq!(number_of(&asked, "SELECT setval('s', 1000)").await, 1000);
        SimRuntime::sleep(Duration::from_millis(1100)).await;
        assert_eq!(next().await, [1001]);
        // Whoever sets them does so at once.
        let mut within = Within::new(&queries);
        within.does(&["ALTER SEQUENCE s RESTART WITH 5000"]).await;
        within.commit().await;
        assert_eq!(next().await, [5000]);
    });
}

#[test]
fn a_transaction_reads_how_far_it_counted() {
    over(718, async |cluster| {
        let asked = Asked(cluster);
        asked.does("CREATE SEQUENCE old START 5").await;
        let old = "SELECT nextval('old') FROM generate_series(1, 2)";
        assert_eq!(numbers(&asked.sql(old).await), [5, 6]);
        let queries = Queries::new(cluster);
        let mut within = Within::new(&queries);
        let read = [
            "CREATE SEQUENCE s START 7",
            "SELECT last_value FROM s",
            "SELECT nextval('s') FROM generate_series(1, 3)",
            "SELECT last_value FROM s",
            "SELECT last_value FROM old",
        ];
        let read = within.all(&read).await;
        let read: Vec<_> = read.iter().map(|rows| numbers(rows)).collect();
        assert_eq!(read, [&[][..], &[7], &[7, 8, 9], &[9], &[6]]);
        within.commit().await;
        let last = asked.sql("SELECT last_value FROM s").await;
        assert_eq!(numbers(&last), [9]);
    });
}

#[test]
fn a_sequence_that_is_gone_is_not_set_by_whoever_knew_it() {
    over(717, async |cluster| {
        let asked = Asked(cluster);
        asked.does("CREATE SEQUENCE s").await;
        let queries = Queries::new(cluster);
        let set = async || {
            let none = BTreeMap::new();
            let set = Text::sql("SELECT setval('s', 5)");
            queries.ask(HERE, set, &none).await
        };
        let last = async || {
            let (last, none) = (Text::sql("SELECT last_value FROM s"), BTreeMap::new());
            queries.ask(HERE, last, &none).await
        };
        assert_eq!(numbers(set().await.unwrap().rows()), [5]);
        assert_eq!(numbers(last().await.unwrap().rows()), [5]);
        asked.does("DROP SEQUENCE s").await;
        // It is a table now that nobody declared.
        assert_eq!(last().await.unwrap().rows().len(), 0);
        let why = set().await.unwrap_err().to_string();
        assert!(why.contains("the sequence s does not exist"), "{why}");
        assert_eq!(counts_kept(cluster).await, 0);
    });
}

#[test]
fn the_last_numbers_are_given_though_there_are_none_to_take_ahead() {
    over(714, async |cluster| {
        let asked = Asked(cluster);
        asked.does("CREATE SEQUENCE s AS integer").await;
        let queries = Queries::new(cluster);
        let ask = async |text: &str| {
            let none = BTreeMap::new();
            let answer = queries.ask(HERE, Text::sql(text), &none).await;
            answer.map(|answer| numbers(answer.rows()))
        };
        // Whoever asks again and again takes more of them ahead.
        for wanted in 1..=4 {
            assert_eq!(ask("SELECT nextval('s')").await.unwrap(), [wanted]);
        }
        let last = i64::from(i32::MAX);
        let set = format!("SELECT setval('s', {})", last - 2);
        assert_eq!(ask(&set).await.unwrap(), [last - 2]);
        for wanted in [last - 1, last] {
            assert_eq!(ask("SELECT nextval('s')").await.unwrap(), [wanted]);
        }
        let _spent = ask("SELECT nextval('s')").await.unwrap_err();
    });
}

#[test]
fn a_sequence_that_numbers_a_column_goes_with_it() {
    over(703, async |cluster| {
        let asked = Asked(cluster);
        // As a dump has a column that numbers its rows.
        asked
            .does("CREATE TABLE t (id INTEGER NOT NULL, a TEXT)")
            .await;
        asked.does("CREATE SEQUENCE t_id_seq AS integer").await;
        asked.does("ALTER SEQUENCE t_id_seq OWNED BY t.id").await;
        asked
            .does("ALTER TABLE ONLY t ALTER COLUMN id SET DEFAULT nextval('t_id_seq'::regclass)")
            .await;
        asked.does("INSERT INTO t (id) VALUES (1), (2)").await;
        let set = "SELECT pg_catalog.setval('t_id_seq', 2, true)";
        assert_eq!(number_of(&asked, set).await, 2);
        let made = "INSERT INTO t (a) VALUES ('x'), ('y') RETURNING id";
        assert_eq!(numbers(&asked.sql(made).await), [3, 4]);
        asked.sql_fails("DROP SEQUENCE t_id_seq", "t_id_seq").await;
        asked.does("DROP SEQUENCE t_id_seq CASCADE").await;
        asked
            .sql_fails("INSERT INTO t (a) VALUES ('z')", "may not be null")
            .await;
        asked.does("CREATE SEQUENCE own OWNED BY t.a").await;
        asked.does("DELETE FROM t").await;
        asked.does("DROP TABLE t").await;
        asked
            .sql_fails("SELECT nextval('own')", "does not exist")
            .await;
        assert_eq!(counts_kept(cluster).await, 0);
    });
}

#[test]
fn a_transaction_counts_by_what_it_made() {
    over(704, async |cluster| {
        let asked = Asked(cluster);
        let queries = Queries::new(cluster);
        for is_kept in [false, true] {
            let mut within = Within::new(&queries);
            within
                .does(&[
                    "CREATE SEQUENCE s START 5",
                    "CREATE TABLE t (id BIGINT DEFAULT nextval('s'), a TEXT)",
                    "INSERT INTO t (a) VALUES ('x'), ('y')",
                ])
                .await;
            let ids = within.all(&["SELECT id FROM t ORDER BY id"]).await;
            assert_eq!(numbers(&ids[0]), [5, 6]);
            within
                .does(&["SELECT setval('s', 20)", "INSERT INTO t (a) VALUES ('z')"])
                .await;
            asked
                .sql_fails("SELECT nextval('s')", "does not exist")
                .await;
            if is_kept {
                within.commit().await;
            }
        }
        assert_eq!(number_of(&asked, "SELECT max(id) FROM t").await, 21);
        assert_eq!(number_of(&asked, "SELECT nextval('s')").await, 22);
        // What it takes of one that others count by, it does not give back.
        let mut within = Within::new(&queries);
        within
            .does(&["SELECT nextval('s')", "SELECT setval('s', 90)"])
            .await;
        drop(within);
        assert_eq!(number_of(&asked, "SELECT nextval('s')").await, 91);
        // That one is to begin anew is of the transaction, though.
        let mut anew = Within::new(&queries);
        anew.does(&["ALTER SEQUENCE s RESTART WITH 3"]).await;
        let next = anew.all(&["SELECT nextval('s')"]).await;
        assert_eq!(numbers(&next[0]), [3]);
        assert_eq!(number_of(&asked, "SELECT nextval('s')").await, 92);
        anew.commit().await;
        assert_eq!(number_of(&asked, "SELECT nextval('s')").await, 4);
    });
}

#[test]
fn an_answer_says_which_numbers_it_took() {
    over(705, async |cluster| {
        let asked = Asked(cluster);
        asked.does("CREATE SEQUENCE s").await;
        asked.does("CREATE TABLE t (id SERIAL, a TEXT)").await;
        let queries = Queries::new(cluster);
        let mut memory = Memory::default();
        let of_s = queries.sequence(HERE, &["s"]).await.unwrap().unwrap();
        let of_t = queries.sequence(HERE, &["t", "id"]).await.unwrap().unwrap();
        for (text, wanted) in [
            ("SELECT nextval('s')", (Some(1), None, Some(1))),
            ("SELECT setval('s', 30)", (Some(30), None, Some(30))),
            (
                "INSERT INTO t (a) VALUES ('x'), ('y')",
                (Some(30), Some(2), Some(2)),
            ),
            ("SELECT setval('s', 40)", (Some(40), Some(2), Some(2))),
        ] {
            let none = BTreeMap::new();
            let answer = queries.ask(HERE, Text::sql(text), &none).await;
            memory.keep(answer.unwrap().recalled(), Whose::Shared);
            let has = (
                memory.current(&of_s, Whose::Shared),
                memory.current(&of_t, Whose::Shared),
                memory.last(),
            );
            assert_eq!(has, wanted, "{text}");
        }
    });
}

#[test]
fn numbers_are_not_for_whoever_only_reads() {
    over(706, async |cluster| {
        let asked = Asked(cluster);
        asked.does("CREATE SEQUENCE s").await;
        let queries = Queries::new(cluster);
        let reads = queries.by(None);
        let none = BTreeMap::new();
        for text in ["SELECT nextval('s')", "SELECT setval('s', 7)"] {
            let read = reads.read(HERE, Text::sql(text), &none).await;
            assert!(read.is_err(), "{text}: {read:?}");
        }
        assert_eq!(number_of(&asked, "SELECT nextval('s')").await, 1);
    });
}

#[test]
fn a_sequence_is_set_to_what_each_row_has() {
    over(715, async |cluster| {
        let asked = Asked(cluster);
        asked.does("CREATE SEQUENCE s").await;
        asked.does("CREATE TABLE t (a INT, b INT)").await;
        asked.does("INSERT INTO t VALUES (3, 30), (4, 40)").await;
        let mut set = numbers(&asked.sql("SELECT setval('s', a * b) FROM t").await);
        set.sort_unstable();
        assert_eq!(set, [90, 160]);
    });
}

#[test]
fn a_sequence_begins_anew_as_its_table_is_changed_step_by_step() {
    over(716, async |cluster| {
        let asked = Asked(cluster);
        asked
            .does("CREATE TABLE t (id INT GENERATED ALWAYS AS IDENTITY, a INT)")
            .await;
        asked.does("INSERT INTO t (a) VALUES (1), (2)").await;
        asked
            .does("ALTER TABLE t ALTER COLUMN id RESTART WITH 70, ADD UNIQUE (a)")
            .await;
        let made = "INSERT INTO t (a) VALUES (3) RETURNING id";
        assert_eq!(number_of(&asked, made).await, 70);
    });
}

#[test]
fn two_tables_count_by_the_numbers_of_one() {
    over(770, async |cluster| {
        let asked = Asked(cluster);
        let copy = "CREATE TABLE copy (nr BIGINT DEFAULT nextval('pet_no_seq'))";
        asked.does("CREATE TABLE pet (no SERIAL, a TEXT)").await;
        asked.does(copy).await;
        let pet = "INSERT INTO pet (a) VALUES ('x')";
        let copied = "INSERT INTO copy VALUES (DEFAULT) RETURNING nr";
        assert_eq!(number_of(&asked, copied).await, 1);
        asked.does(pet).await;
        // Neither the name nor the type of the first has it begin again.
        for (change, wanted) in [
            ("ALTER TABLE pet RENAME COLUMN no TO id", 3),
            ("ALTER TABLE pet ALTER COLUMN id TYPE BIGINT", 5),
            ("ALTER TABLE pet RENAME TO animal", 7),
        ] {
            asked.does(change).await;
            assert_eq!(number_of(&asked, copied).await, wanted, "{change}");
            let ours = "INSERT INTO animal (a) VALUES ('x') RETURNING id";
            let ours = if wanted == 7 {
                ours.to_owned()
            } else {
                ours.replace("animal", "pet")
            };
            let next = wanted.checked_add(1).unwrap();
            assert_eq!(number_of(&asked, &ours).await, next, "{change}");
        }
        asked.does("DELETE FROM animal").await;
        asked.does("DELETE FROM copy").await;
        asked.sql_fails("DROP TABLE animal", "pet_no_seq").await;
        asked.does("DROP TABLE animal CASCADE").await;
        assert_eq!(counts_kept(cluster).await, 0);
        asked.does("INSERT INTO copy VALUES (DEFAULT)").await;
        let none = "SELECT count(*) FROM copy WHERE nr IS NULL";
        assert_eq!(number_of(&asked, none).await, 1);
        asked.does("DELETE FROM copy").await;
        asked.does("DROP TABLE copy").await;

        asked.does("CREATE TABLE pet (no SERIAL, a TEXT)").await;
        asked.does(copy).await;
        asked.does("DROP TABLE pet, copy").await;
        assert_eq!(counts_kept(cluster).await, 0);
    });
}

#[test]
fn a_sequence_that_counts_otherwise_goes_on_from_the_last_number() {
    over(787, async |cluster| {
        let asked = Asked(cluster);
        asked.does("CREATE SEQUENCE s").await;
        let queries = Queries::new(cluster);
        let next = async || {
            let none = BTreeMap::new();
            let next = Text::sql("SELECT nextval('s')");
            numbers(queries.ask(HERE, next, &none).await.unwrap().rows())
        };
        for wanted in 1..=6 {
            assert_eq!(next().await, [wanted], "some are taken ahead");
        }
        asked.does("ALTER SEQUENCE s INCREMENT BY 5").await;
        let from = number_of(&asked, "SELECT nextval('s')").await;
        assert!(from >= 11, "{from} was given before");
        // Whoever took some ahead gives them for a while.
        SimRuntime::sleep(Duration::from_millis(1100)).await;
        assert_eq!(next().await, [from.checked_add(5).unwrap()]);
        for (text, wanted) in [
            ("ALTER SEQUENCE s INCREMENT BY 2 RESTART WITH 70", 70),
            ("ALTER SEQUENCE s INCREMENT BY -10", 60),
            ("ALTER SEQUENCE s MAXVALUE 60 START 20 RESTART", 20),
        ] {
            asked.does(text).await;
            assert_eq!(
                number_of(&asked, "SELECT nextval('s')").await,
                wanted,
                "{text}"
            );
            assert_eq!(counts_kept(cluster).await, 1, "{text}");
        }
        // None was given of this one, so that it is still to begin.
        asked.does("CREATE SEQUENCE r START 8").await;
        asked.does("ALTER SEQUENCE r INCREMENT BY 3 START 1").await;
        assert_eq!(number_of(&asked, "SELECT nextval('r')").await, 8);
        let beyond = "ALTER SEQUENCE r MAXVALUE 7";
        asked.sql_fails(beyond, "out of bounds").await;
        let too_far = "ALTER SEQUENCE r MAXVALUE 20 RESTART WITH 21";
        asked.sql_fails(too_far, "out of bounds").await;
        assert_eq!(number_of(&asked, "SELECT nextval('r')").await, 11);
    });
}

#[test]
fn rows_are_numbered_as_their_column_counts_now() {
    over(788, async |cluster| {
        let asked = Asked(cluster);
        asked
            .does("CREATE TABLE t (id INT GENERATED ALWAYS AS IDENTITY, a INT)")
            .await;
        let made = "INSERT INTO t (a) VALUES (1), (2) RETURNING id";
        assert_eq!(numbers(&asked.sql(made).await), [1, 2]);
        let queries = Queries::new(cluster);
        // Nothing comes of what is taken back.
        let mut within = Within::new(&queries);
        let twice = "ALTER TABLE t ALTER COLUMN id SET INCREMENT BY 10";
        within.does(&[twice]).await;
        assert_eq!(numbers(&within.all(&[made]).await[0]), [12, 22]);
        drop(within);
        assert_eq!(numbers(&asked.sql(made).await), [3, 4]);
        let mut later = Within::new(&queries);
        later.does(&[made, twice, made]).await;
        later
            .does(&["ALTER TABLE t ALTER COLUMN id SET INCREMENT BY 1 RESTART WITH 100"])
            .await;
        assert_eq!(numbers(&later.all(&[made]).await[0]), [100, 101]);
        later.commit().await;
        assert_eq!(numbers(&asked.sql(made).await), [102, 103]);
        assert_eq!(counts_kept(cluster).await, 1);
    });
}

#[test]
fn whoever_has_a_sequence_begin_anew_gives_none_of_before() {
    over(789, async |cluster| {
        let queries = Queries::new(cluster);
        let ask = async |text: &str| {
            let none = BTreeMap::new();
            let answer = queries.ask(HERE, Text::sql(text), &none).await;
            numbers(answer.unwrap().rows())
        };
        for (change, wanted) in [
            ("ALTER SEQUENCE s RESTART WITH 40", 40),
            ("ALTER SEQUENCE s INCREMENT BY 100 RESTART WITH 50", 50),
            ("SELECT setval('s', 60, false)", 60),
        ] {
            let _made = ask("CREATE SEQUENCE s").await;
            for _ in 0..5 {
                let _some = ask("SELECT nextval('s')").await;
            }
            let _changed = ask(change).await;
            assert_eq!(ask("SELECT nextval('s')").await, [wanted], "{change}");
            let _gone = ask("DROP SEQUENCE s").await;
        }
    });
}
