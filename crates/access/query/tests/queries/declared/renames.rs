//! What is there, by another name.

use std::collections::BTreeMap;

use oleaph_crypto::Principal;
use oleaph_query::{Catalogs, Queries, Text, Value};

use super::together::Within;
use super::{Asked, held, over, text, told};
use crate::graph::HERE;

const INDEXES: &str = "SELECT indexdef FROM pg_indexes ORDER BY indexname";
const RULES: &str = "SELECT conname || ' ' || pg_get_constraintdef(oid) FROM pg_constraint \
                     WHERE contype <> 'n' ORDER BY conname";
const REMARKS: &str = "SELECT description FROM pg_description \
                       WHERE description NOT LIKE '%schema' ORDER BY description";

/// A team, and those who are on it.
const TEAMS: [&str; 7] = [
    "CREATE TABLE team (id INT PRIMARY KEY, name TEXT)",
    "CREATE TABLE person (id INT PRIMARY KEY, team INT CONSTRAINT in_team REFERENCES team, \
     age INT CONSTRAINT grown CHECK (age > 17))",
    "CREATE INDEX by_age ON person (age)",
    "INSERT INTO team VALUES (1, 'red'), (2, 'blue')",
    "INSERT INTO person VALUES (1, 1, 20), (2, 2, 30)",
    "COMMENT ON TABLE team IS 'those who play'",
    "COMMENT ON COLUMN team.name IS 'what they shout'",
];

#[test]
fn a_table_has_all_that_it_had_by_another_name() {
    over(740, async |cluster| {
        let asked = Asked(cluster);
        for statement in TEAMS {
            asked.does(statement).await;
        }
        asked.does("ALTER TABLE team RENAME TO club").await;
        asked.does("ALTER TABLE person RENAME TO member").await;
        asked.does("SELECT name FROM team").await;
        asked.sql_fails("DROP TABLE person", "person").await;
        let joined = "SELECT name FROM club JOIN member ON club.id = team WHERE age = 30";
        assert_eq!(told(&asked, joined).await, ["blue"]);
        let seen = asked.gql("MATCH (m:member {age: 20}) RETURN m.team").await;
        assert_eq!(seen, [[Value::Int32(1)]]);
        assert_eq!(
            told(&asked, INDEXES).await,
            [
                "CREATE INDEX by_age ON public.member USING btree (age)",
                "CREATE UNIQUE INDEX person_pkey ON public.member USING btree (id)",
                "CREATE UNIQUE INDEX team_pkey ON public.club USING btree (id)",
            ]
        );
        assert_eq!(
            told(&asked, RULES).await,
            [
                "grown CHECK ((age > 17))",
                "in_team FOREIGN KEY (team) REFERENCES club(id)",
                "person_pkey PRIMARY KEY (id)",
                "team_pkey PRIMARY KEY (id)",
            ]
        );
        assert_eq!(
            told(&asked, REMARKS).await,
            ["those who play", "what they shout"]
        );
        for (statement, why) in [
            ("INSERT INTO member VALUES (3, 9, 20)", "in_team"),
            ("INSERT INTO member VALUES (3, 1, 10)", "grown"),
            ("INSERT INTO club VALUES (1, 'green')", "only one may"),
            ("DELETE FROM club WHERE id = 1", "in_team"),
        ] {
            asked.sql_fails(statement, why).await;
        }

        // The names that they had are free, but for those of the rules.
        asked
            .does("CREATE TABLE team (id INT PRIMARY KEY, x INT)")
            .await;
        asked.does("INSERT INTO team VALUES (7, 8)").await;
        let keys = "SELECT conname FROM pg_constraint WHERE contype = 'p' ORDER BY 1";
        assert_eq!(
            told(&asked, keys).await,
            ["person_pkey", "team_pkey", "team_pkey1"]
        );
        let counts = "SELECT (SELECT count(*) FROM team) * 10 + (SELECT count(*) FROM club)";
        assert_eq!(asked.sql(counts).await, [[Value::Int64(12)]]);
    });
}

#[test]
fn a_name_is_of_one_thing() {
    over(741, async |cluster| {
        let asked = Asked(cluster);
        for statement in [
            "CREATE TABLE t (id INT PRIMARY KEY, a INT, CONSTRAINT t_a CHECK (t.a > 0))",
            "CREATE TABLE u (id SERIAL PRIMARY KEY, a INT)",
            "CREATE INDEX i ON u (a)",
            "CREATE INDEX j ON u (a DESC)",
            "CREATE VIEW v AS SELECT a FROM u",
            "CREATE VIEW w AS SELECT a FROM v",
            "CREATE SEQUENCE s",
            "INSERT INTO u (a) VALUES (1)",
        ] {
            asked.does(statement).await;
        }
        asked.writes("INSERT (:loose {a: 1})").await;
        for (statement, why) in [
            ("ALTER TABLE t RENAME TO u", "a table called u"),
            ("ALTER TABLE t RENAME TO t", "a table called t"),
            ("ALTER TABLE t RENAME TO v", "a view called v"),
            ("ALTER TABLE t RENAME TO s", "s"),
            ("ALTER TABLE t RENAME TO loose", "loose is not empty"),
            ("ALTER TABLE t RENAME TO z", "the constraint t_a needs that"),
            ("ALTER TABLE u RENAME TO z", "the view v needs that"),
            ("ALTER VIEW v RENAME TO z", "the view w needs that"),
            ("ALTER VIEW w RENAME TO t", "a table called t"),
            ("ALTER VIEW w RENAME TO v", "a view called v"),
            ("ALTER SEQUENCE s RENAME TO u", "a table called u"),
            ("ALTER SEQUENCE u_id_seq RENAME TO s", "s"),
            ("ALTER SEQUENCE s RENAME TO u_id_seq", "u_id_seq"),
            ("ALTER INDEX i RENAME TO j", "an index called j"),
            ("ALTER INDEX i RENAME TO u_pkey", "an index called u_pkey"),
            ("ALTER INDEX none RENAME TO z", "none"),
            ("ALTER TABLE none RENAME TO z", "none"),
            (
                "ALTER TABLE t RENAME CONSTRAINT t_a TO t_pkey",
                "called t_pkey",
            ),
            ("ALTER TABLE t RENAME CONSTRAINT none TO z", "none"),
        ] {
            asked.sql_fails(statement, why).await;
        }
        for statement in [
            "ALTER TABLE IF EXISTS none RENAME TO z",
            "ALTER INDEX IF EXISTS none RENAME TO z",
            "ALTER VIEW IF EXISTS none RENAME TO z",
            "ALTER SEQUENCE IF EXISTS none RENAME TO z",
            // The label is there, but nothing has it any more.
            "DELETE FROM u",
        ] {
            asked.does(statement).await;
        }
        asked.writes("MATCH (n:loose) DELETE n").await;
        asked.does("ALTER VIEW w RENAME TO loose").await;
        let left = "SELECT relname FROM pg_class WHERE relnamespace = 'public'::regnamespace \
                    AND relkind <> 'i' ORDER BY relname";
        assert_eq!(
            told(&asked, left).await,
            ["loose", "s", "t", "u", "u_id_seq", "v"]
        );
    });
}

#[test]
fn all_but_tables_go_by_other_names_too() {
    over(742, async |cluster| {
        let asked = Asked(cluster);
        for statement in [
            "CREATE TABLE t (id SERIAL PRIMARY KEY, a INT CONSTRAINT one UNIQUE, \
             b INT CONSTRAINT up CHECK (b > 0), c INT CONSTRAINT to_t REFERENCES t)",
            "CREATE INDEX i ON t (b)",
            "CREATE INDEX j ON t (b)",
            "CREATE SEQUENCE s",
            "CREATE TABLE counted (n INT DEFAULT nextval('s'))",
            "CREATE VIEW v AS SELECT a FROM t",
            "COMMENT ON CONSTRAINT up ON t IS 'a rule'",
            "COMMENT ON INDEX i IS 'an index'",
            "COMMENT ON SEQUENCE s IS 'a sequence'",
            "COMMENT ON VIEW v IS 'a view'",
            "INSERT INTO t (a, b) VALUES (5, 6)",
            "INSERT INTO counted VALUES (DEFAULT)",
            "ALTER TABLE t RENAME CONSTRAINT one TO sole",
            "ALTER TABLE t RENAME CONSTRAINT up TO above",
            "ALTER TABLE t RENAME CONSTRAINT to_t TO itself",
            // The index of a key is called as the key is.
            "ALTER INDEX t_pkey RENAME TO first",
            "ALTER INDEX i RENAME TO by_b",
            "ALTER SEQUENCE s RENAME TO steps",
            "ALTER SEQUENCE t_id_seq RENAME TO own",
            "ALTER VIEW v RENAME TO shown",
            "INSERT INTO counted VALUES (DEFAULT)",
        ] {
            asked.does(statement).await;
        }
        assert_eq!(
            told(&asked, RULES).await,
            [
                "above CHECK ((b > 0))",
                "first PRIMARY KEY (id)",
                "itself FOREIGN KEY (c) REFERENCES t(id)",
                "sole UNIQUE (a)",
            ]
        );
        assert_eq!(
            told(&asked, INDEXES).await,
            [
                "CREATE INDEX by_b ON public.t USING btree (b)",
                "CREATE UNIQUE INDEX first ON public.t USING btree (id)",
                "CREATE INDEX j ON public.t USING btree (b)",
                "CREATE UNIQUE INDEX sole ON public.t USING btree (a)",
            ]
        );
        assert_eq!(
            told(&asked, REMARKS).await,
            ["a rule", "a sequence", "a view", "an index"]
        );
        let counted = asked.sql("SELECT n FROM counted ORDER BY n").await;
        assert_eq!(counted, [[Value::Int32(1)], [Value::Int32(2)]]);
        assert_eq!(asked.sql("SELECT a FROM shown").await, [[Value::Int32(5)]]);
        for (statement, why) in [
            ("INSERT INTO t (a) VALUES (5)", "only one may"),
            ("INSERT INTO t (b) VALUES (0)", "above"),
            ("INSERT INTO t (c) VALUES (9)", "itself"),
            ("DROP INDEX i", "i"),
            ("SELECT nextval('s')", "s"),
        ] {
            asked.sql_fails(statement, why).await;
        }
        assert!(asked.sql("SELECT a FROM v").await.is_empty());
        // Only the case of a letter is another, and the table is a view.
        asked.does("ALTER TABLE shown RENAME TO \"Shown\"").await;
        assert_eq!(
            told(
                &asked,
                "SELECT viewname FROM pg_views WHERE schemaname = 'public'"
            )
            .await,
            ["Shown"]
        );
    });
}

#[test]
fn whoever_was_let_see_a_table_sees_it_by_its_name() {
    over(743, async |cluster| {
        let asked = Asked(cluster);
        for statement in [
            "CREATE TABLE open (id INT PRIMARY KEY)",
            "CREATE TABLE shut (id INT PRIMARY KEY)",
            "INSERT INTO open VALUES (1)",
            "INSERT INTO shut VALUES (2)",
        ] {
            asked.does(statement).await;
        }
        for table in ["open", "gone"] {
            for (what, of) in [("MATCH", ""), ("READ", " {id}")] {
                let grant =
                    format!("GRANT {what} ON GRAPH CURRENT_GRAPH NODES {table}{of} TO PUBLIC");
                asked.writes(&grant).await;
            }
        }
        // One who knows what was there before, and one who does not.
        let queries = Queries::new(cluster);
        let reader = Principal::from_bytes(&[3]).unwrap();
        let sees = async |by: &Queries<'_, _>, table: &str| {
            let text = Text::sql(format!("SELECT id FROM {table}"));
            let nothing = BTreeMap::new();
            let theirs = by.by(Some(reader));
            let read = theirs.ask(HERE, text, &nothing).await;
            read.map(|answer| answer.rows().to_vec()).ok()
        };
        let one = Some(vec![vec![Value::Int32(1)]]);
        assert_eq!(sees(&queries, "open").await, one);
        assert_eq!(
            sees(&queries, "shut").await.filter(|rows| !rows.is_empty()),
            None
        );

        asked.does("ALTER TABLE open RENAME TO free").await;
        // Someone was let see what was called so once, which is another thing.
        asked.does("ALTER TABLE shut RENAME TO gone").await;
        for by in [&queries, &Queries::new(cluster)] {
            assert_eq!(sees(by, "free").await, one);
            for hidden in ["gone", "open"] {
                let rows = sees(by, hidden).await;
                assert_eq!(rows.filter(|rows| !rows.is_empty()), None, "{hidden}");
            }
        }
    });
}

#[test]
fn a_column_has_all_that_it_had_by_another_name() {
    over(744, async |cluster| {
        let asked = Asked(cluster);
        for statement in [
            "CREATE TABLE team (id SERIAL PRIMARY KEY, name TEXT UNIQUE)",
            "CREATE TABLE person (id INT PRIMARY KEY, \
             team INT CONSTRAINT in_team REFERENCES team, \
             age INT DEFAULT 18 CONSTRAINT grown CHECK (age > 17 AND team IS NOT NULL))",
            "CREATE INDEX by_age ON person (age, team)",
            "CREATE INDEX by_double ON person ((age * 2))",
            "INSERT INTO team (name) VALUES ('red'), ('blue')",
            "INSERT INTO person VALUES (1, 1, 20), (2, 2, 30)",
            "COMMENT ON COLUMN person.age IS 'in years'",
            // Another table keeps its column of the name.
            "CREATE TABLE tree (id INT PRIMARY KEY, age INT)",
            "INSERT INTO tree VALUES (1, 900)",
            "ALTER TABLE person RENAME COLUMN age TO years",
            "ALTER TABLE person RENAME team TO side",
            "ALTER TABLE team RENAME COLUMN id TO no",
        ] {
            asked.does(statement).await;
        }
        let both = "SELECT p.id, years, side FROM person p JOIN team ON no = side \
                    WHERE years > 10 ORDER BY 1";
        assert_eq!(
            asked.sql(both).await,
            [[1, 20, 1], [2, 30, 2]].map(|row| row.map(Value::Int32))
        );
        let trees = asked.sql("SELECT age FROM tree").await;
        assert_eq!(trees, [[Value::Int32(900)]]);
        let seen = asked
            .gql("MATCH (p:person {years: 30}) RETURN p.side")
            .await;
        assert_eq!(seen, [[Value::Int32(2)]]);
        assert_eq!(
            told(&asked, RULES).await,
            [
                "grown CHECK ((years > 17 AND side IS NOT NULL))",
                "in_team FOREIGN KEY (side) REFERENCES team(no)",
                "person_pkey PRIMARY KEY (id)",
                "team_name_key UNIQUE (name)",
                "team_pkey PRIMARY KEY (no)",
                "tree_pkey PRIMARY KEY (id)",
            ]
        );
        assert_eq!(
            told(&asked, INDEXES).await,
            [
                "CREATE INDEX by_age ON public.person USING btree (years, side)",
                "CREATE INDEX by_double ON public.person USING btree (((years * 2)))",
                "CREATE UNIQUE INDEX person_pkey ON public.person USING btree (id)",
                "CREATE UNIQUE INDEX team_name_key ON public.team USING btree (name)",
                "CREATE UNIQUE INDEX team_pkey ON public.team USING btree (no)",
                "CREATE UNIQUE INDEX tree_pkey ON public.tree USING btree (id)",
            ]
        );
        assert_eq!(told(&asked, REMARKS).await, ["in years"]);
        for (statement, why) in [
            ("INSERT INTO person VALUES (3, 9, 20)", "in_team"),
            ("INSERT INTO person VALUES (3, 1, 10)", "grown"),
            ("INSERT INTO person VALUES (3, NULL, 20)", "grown"),
            ("INSERT INTO person VALUES (1, 1, 20)", "only one may"),
            ("INSERT INTO team VALUES (1, 'green')", "only one may"),
            ("DELETE FROM team WHERE no = 1", "in_team"),
            ("INSERT INTO person (id, age) VALUES (3, 20)", "age"),
        ] {
            asked.sql_fails(statement, why).await;
        }
        // It goes on where it was, by the name that its sequence has.
        for statement in [
            "INSERT INTO team (name) VALUES ('green')",
            "INSERT INTO person (id, side) VALUES (3, 3)",
        ] {
            asked.does(statement).await;
        }
        let last = "SELECT no, years FROM person p JOIN team ON no = side WHERE p.id = 3";
        assert_eq!(asked.sql(last).await, [[Value::Int32(3), Value::Int32(18)]]);
        let next = asked.sql("SELECT nextval('team_id_seq')").await;
        assert_eq!(next, [[Value::Int64(4)]]);
    });
}

#[test]
fn a_column_is_of_one_name() {
    over(745, async |cluster| {
        let asked = Asked(cluster);
        for statement in [
            "CREATE TABLE t (id INT PRIMARY KEY, a INT, b INT, c INT)",
            "CREATE INDEX i ON t (b)",
            "CREATE VIEW v AS SELECT c FROM t",
            "INSERT INTO t VALUES (1, 2, 3, 4)",
        ] {
            asked.does(statement).await;
        }
        for (statement, why) in [
            ("ALTER TABLE t RENAME COLUMN a TO b", "b"),
            ("ALTER TABLE t RENAME COLUMN none TO z", "none"),
            (
                "ALTER TABLE t RENAME COLUMN c TO z",
                "the view v needs that",
            ),
            ("ALTER TABLE none RENAME COLUMN a TO z", "none"),
        ] {
            asked.sql_fails(statement, why).await;
        }
        asked
            .does("ALTER TABLE IF EXISTS none RENAME COLUMN a TO z")
            .await;
        // The names go round.
        for statement in [
            "ALTER TABLE t RENAME COLUMN a TO z",
            "ALTER TABLE t RENAME COLUMN b TO a",
            "ALTER TABLE t RENAME COLUMN z TO b",
        ] {
            asked.does(statement).await;
        }
        let seen = asked.sql("SELECT a, b, c FROM t").await;
        assert_eq!(seen, [[3, 2, 4].map(Value::Int32)]);
        let found = asked.sql("SELECT id FROM t WHERE a = 3").await;
        assert_eq!(found, [[Value::Int32(1)]]);
        // What was never declared is of the rows, and stays.
        asked.writes("MATCH (n:t) SET n.loose = 5").await;
        asked
            .sql_fails("ALTER TABLE t RENAME COLUMN a TO loose", "")
            .await;
        // A row that is of another table too says one thing of both.
        asked
            .does("CREATE TABLE o (id INT PRIMARY KEY, b INT)")
            .await;
        asked.writes("INSERT (:t&o {id: 7, b: 8})").await;
        asked
            .sql_fails("ALTER TABLE t RENAME COLUMN b TO d", "another table")
            .await;
    });
}

#[test]
fn columns_of_edges_and_those_that_lie_inline_go_by_other_names() {
    over(746, async |cluster| {
        let asked = Asked(cluster);
        for statement in [
            "CREATE TABLE person (id INT PRIMARY KEY, born INT STORAGE INLINE, name TEXT)",
            "CREATE EDGE TABLE knows (FROM person TO person, \
             since INT STORAGE INLINE, how TEXT CHECK (how <> ''))",
            "CREATE INDEX by_how ON knows (how)",
            "INSERT INTO person VALUES (1, 1990, 'a'), (2, 1980, 'b')",
            "INSERT INTO knows (src, dst, since, how) VALUES (1, 2, 2020, 'x'), (2, 1, 2010, 'y')",
            "ALTER TABLE person RENAME born TO year",
            "ALTER TABLE knows RENAME since TO from_year",
            "ALTER TABLE knows RENAME how TO manner",
        ] {
            asked.does(statement).await;
        }
        let people = "SELECT id FROM person WHERE year > 1985";
        assert_eq!(asked.sql(people).await, [[Value::Int32(1)]]);
        let ends = "MATCH (a:person)-[k:knows {manner: 'y'}]->(b:person) \
                    RETURN a.year, k.from_year, b.year";
        assert_eq!(
            asked.gql(ends).await,
            [[1980, 2010, 1990].map(Value::Int32)]
        );
        let all = "SELECT src, from_year FROM knows ORDER BY from_year";
        assert_eq!(
            asked.sql(all).await,
            [[2, 2010], [1, 2020]].map(|row| row.map(Value::Int32))
        );
        asked
            .sql_fails(
                "INSERT INTO knows (src, dst, from_year, manner) VALUES (1, 2, 1, '')",
                "knows_how_check",
            )
            .await;
        asked
            .does("UPDATE knows SET from_year = 5 WHERE src = 1")
            .await;
        assert_eq!(
            asked.sql(all).await,
            [[1, 5], [2, 2010]].map(|row| row.map(Value::Int32))
        );
    });
}

#[test]
fn who_was_let_read_a_column_reads_it_by_its_name() {
    over(747, async |cluster| {
        let asked = Asked(cluster);
        for statement in [
            "CREATE TABLE t (id INT PRIMARY KEY, open INT, shut INT)",
            "INSERT INTO t VALUES (1, 2, 3)",
        ] {
            asked.does(statement).await;
        }
        for grant in [
            "GRANT MATCH ON GRAPH CURRENT_GRAPH NODES t TO PUBLIC",
            "GRANT READ ON GRAPH CURRENT_GRAPH NODES t {id, open, gone} TO PUBLIC",
        ] {
            asked.writes(grant).await;
        }
        let queries = Queries::new(cluster);
        let reader = Principal::from_bytes(&[3]).unwrap();
        let sees = async |by: &Queries<'_, _>, column: &str| {
            let text = Text::sql(format!("SELECT {column} FROM t"));
            let nothing = BTreeMap::new();
            let theirs = by.by(Some(reader));
            let read = theirs.ask(HERE, text, &nothing).await;
            read.map(|answer| answer.rows().to_vec()).ok()
        };
        let two = Some(vec![vec![Value::Int32(2)]]);
        assert_eq!(sees(&queries, "open").await, two);
        assert_eq!(sees(&queries, "shut").await, None);
        asked.does("ALTER TABLE t RENAME open TO free").await;
        // Someone was let read what was called so once, which is another thing.
        asked.does("ALTER TABLE t RENAME shut TO gone").await;
        for by in [&queries, &Queries::new(cluster)] {
            assert_eq!(sees(by, "free").await, two);
            assert_eq!(sees(by, "gone").await, None);
            assert_eq!(sees(by, "open").await, None);
        }
    });
}

#[test]
fn a_transaction_goes_on_by_the_new_names() {
    over(748, async |cluster| {
        let asked = Asked(cluster);
        for statement in [
            "CREATE TABLE t (id SERIAL PRIMARY KEY, a INT UNIQUE)",
            "INSERT INTO t (a) VALUES (1), (2), (3)",
        ] {
            asked.does(statement).await;
        }
        let queries = Queries::new(cluster);
        let mut within = Within::new(&queries);
        within
            .does(&[
                "INSERT INTO t (a) VALUES (4)",
                "UPDATE t SET a = 20 WHERE a = 2",
                "DELETE FROM t WHERE a = 3",
                "ALTER TABLE t RENAME a TO b",
                "ALTER TABLE t RENAME id TO no",
                "INSERT INTO t (b) VALUES (5)",
                "UPDATE t SET b = 10 WHERE b = 1",
                "ALTER TABLE t RENAME TO u",
                "INSERT INTO u (b) VALUES (6)",
            ])
            .await;
        let all = "SELECT no, b FROM u ORDER BY no";
        let seen = [[1, 10], [2, 20], [4, 4], [5, 5], [6, 6]].map(|row| row.map(Value::Int32));
        assert_eq!(within.ask(all).await.unwrap(), seen);
        within.commit().await;
        assert_eq!(asked.sql(all).await, seen);
        for value in [10, 4] {
            let again = format!("INSERT INTO u (b) VALUES ({value})");
            asked.sql_fails(&again, "only one may").await;
        }
        for value in [1, 2, 3] {
            asked
                .does(&format!("INSERT INTO u (b) VALUES ({value})"))
                .await;
        }
    });
}

#[test]
fn a_row_names_another_in_the_end_whatever_the_column_is_called_by_then() {
    over(765, async |cluster| {
        let asked = Asked(cluster);
        asked
            .does("CREATE TABLE team (id INTEGER PRIMARY KEY)")
            .await;
        asked
            .does(
                "CREATE TABLE seat (id INTEGER PRIMARY KEY, team INTEGER \
                 REFERENCES team DEFERRABLE INITIALLY DEFERRED)",
            )
            .await;
        let queries = Queries::new(cluster);
        let begun = [
            "INSERT INTO seat VALUES (1, 7)",
            "ALTER TABLE seat RENAME team TO side",
        ];
        let mut lacking = Within::new(&queries);
        lacking.does(&begun).await;
        lacking.comes_to_nothing("team").await;
        let mut whole = Within::new(&queries);
        whole.does(&begun).await;
        whole.does(&["INSERT INTO team VALUES (7)"]).await;
        whole.commit().await;
        let seats = asked.sql("SELECT id, side FROM seat").await;
        assert_eq!(seats, [[1, 7].map(Value::Int32)]);
    });
}

#[test]
fn a_table_is_emptied_with_what_needs_its_rows() {
    over(749, async |cluster| {
        let asked = Asked(cluster);
        for statement in [
            "CREATE TABLE team (id SERIAL PRIMARY KEY, name TEXT UNIQUE)",
            "CREATE TABLE person (id SERIAL PRIMARY KEY, team INT REFERENCES team)",
            "CREATE EDGE TABLE knows (FROM person TO person, since INT)",
            "CREATE TABLE apart (id INT PRIMARY KEY)",
        ] {
            asked.does(statement).await;
        }
        let fill = [
            "INSERT INTO team (name) VALUES ('red'), ('blue')",
            "INSERT INTO person (team) VALUES (1), (2)",
            "INSERT INTO knows (src, dst, since) SELECT min(id), max(id), 1 FROM person",
        ];
        let counts = "SELECT (SELECT count(*) FROM team) * 100 \
                      + (SELECT count(*) FROM person) * 10 + (SELECT count(*) FROM knows)";
        for statement in fill {
            asked.does(statement).await;
        }
        asked.does("INSERT INTO apart VALUES (1)").await;
        assert_eq!(asked.sql(counts).await, [[Value::Int64(221)]]);
        for (statement, why) in [
            ("TRUNCATE team", "person_team_fkey"),
            ("TRUNCATE person", "knows"),
            ("TRUNCATE team, person", "knows"),
            ("TRUNCATE none", "none"),
            ("TRUNCATE apart, none", "none"),
        ] {
            asked.sql_fails(statement, why).await;
        }
        assert_eq!(asked.sql(counts).await, [[Value::Int64(221)]]);
        asked.does("TRUNCATE knows").await;
        assert_eq!(asked.sql(counts).await, [[Value::Int64(220)]]);
        asked.does("TRUNCATE TABLE team CASCADE").await;
        assert_eq!(asked.sql(counts).await, [[Value::Int64(0)]]);
        let ids = "SELECT id FROM team ORDER BY id";
        for (then, first) in [("TRUNCATE team CASCADE", 3), ("", 5)] {
            // What was there is of no index any more, and numbers go on.
            asked.does(fill[0]).await;
            assert_eq!(
                asked.sql(ids).await,
                [[Value::Int32(first)], [Value::Int32(first + 1)]]
            );
            if !then.is_empty() {
                asked.does(then).await;
            }
        }
        asked.does("TRUNCATE team RESTART IDENTITY CASCADE").await;
        for statement in fill {
            asked.does(statement).await;
        }
        assert_eq!(asked.sql(ids).await, [[Value::Int32(1)], [Value::Int32(2)]]);
        assert_eq!(asked.sql(counts).await, [[Value::Int64(221)]]);
        assert_eq!(asked.sql("SELECT id FROM apart").await.len(), 1);

        // With other things in one transaction, which may come to nothing.
        let queries = Queries::new(cluster);
        let mut within = Within::new(&queries);
        within
            .does(&[
                "INSERT INTO apart VALUES (2)",
                "TRUNCATE apart",
                "INSERT INTO apart VALUES (1)",
            ])
            .await;
        assert_eq!(within.ask("SELECT id FROM apart").await.unwrap().len(), 1);
        drop(within);
        let mut again = Within::new(&queries);
        again
            .does(&["TRUNCATE apart", "INSERT INTO apart VALUES (1), (3)"])
            .await;
        again.commit().await;
        assert_eq!(asked.sql("SELECT id FROM apart").await.len(), 2);
    });
}

//= docs/tables.md#what-a-table-checks
//# `TRUNCATE task` empties a table at one moment, however many rows it has, and
//# `RESTART IDENTITY` has its numbers begin anew.
#[test]
fn a_large_table_that_is_emptied_is_as_it_was_but_for_its_rows() {
    over(799, async |cluster| {
        let asked = Asked(cluster);
        for statement in [
            "CREATE TABLE person (id SERIAL PRIMARY KEY, name TEXT UNIQUE, \
             boss INT CONSTRAINT led REFERENCES person)",
            "CREATE EDGE TABLE knows (FROM person TO person, since INT STORAGE INLINE)",
            "CREATE TABLE beside (id INT DEFAULT nextval('person_id_seq'))",
            "CREATE INDEX boss_too ON person (boss, name)",
            "CREATE VIEW seen AS SELECT count(*) AS n FROM person",
            "COMMENT ON COLUMN person.name IS 'full'",
            "COMMENT ON CONSTRAINT led ON person IS 'by whom'",
            "COMMENT ON INDEX boss_too IS 'both'",
        ] {
            asked.does(statement).await;
        }
        for _ in 0..2 {
            asked
                .does(
                    "INSERT INTO person (name) \
                     SELECT gen_random_uuid()::text FROM generate_series(1, 4000)",
                )
                .await;
        }
        let knows = "INSERT INTO knows (src, dst, since) SELECT 1, id, 5 FROM person WHERE id < 4";
        asked.does(knows).await;

        // Nobody loses anything by a transaction that comes to nothing.
        let queries = Queries::new(cluster);
        let mut within = Within::new(&queries);
        within.does(&["TRUNCATE person CASCADE"]).await;
        assert_eq!(within.ask("SELECT id FROM person").await.unwrap().len(), 0);
        drop(within);
        let seen = "SELECT n FROM seen";
        assert_eq!(asked.sql(seen).await, [[Value::Int64(8_000)]]);

        asked.does("TRUNCATE person CASCADE").await;
        let left = held(cluster).await;
        assert!(left > 2_000, "some are left: {left}");
        assert_eq!(asked.sql(seen).await, [[Value::Int64(0)]]);
        assert!(asked.gql("MATCH (n) RETURN n.id").await.is_empty());
        assert!(
            asked
                .gql("MATCH ()-[k:knows]->() RETURN k")
                .await
                .is_empty()
        );

        asked
            .does("INSERT INTO person (name) VALUES ('Ann'), ('Bob')")
            .await;
        asked.does("INSERT INTO beside DEFAULT VALUES").await;
        let both = "SELECT id FROM person UNION ALL SELECT id FROM beside ORDER BY id";
        let ids = [
            [Value::Int32(8_001)],
            [Value::Int32(8_002)],
            [Value::Int32(8_003)],
        ];
        assert_eq!(asked.sql(both).await, ids);
        asked
            .does("INSERT INTO knows (src, dst, since) VALUES (8001, 8002, 9)")
            .await;
        let since = "MATCH (a:person)-[k:knows]->(b) RETURN a.name, k.since, b.name";
        let two = [[text("Ann"), Value::Int32(9), text("Bob")]];
        assert_eq!(asked.gql(since).await, two);
        for (statement, why) in [
            ("INSERT INTO person (name) VALUES ('Ann')", "only one may"),
            ("INSERT INTO person (name, boss) VALUES ('Cid', 1)", "led"),
            ("DROP TABLE person", "knows"),
        ] {
            asked.sql_fails(statement, why).await;
        }
        assert_eq!(told(&asked, REMARKS).await, ["both", "by whom", "full"]);

        queries.clear_away(HERE).await.unwrap();
        assert_eq!(held(cluster).await, 3, "all of it is gone");
        let catalog = Catalogs::new(cluster).read(HERE).await.unwrap();
        assert!(!catalog.has_left());
        assert_eq!(asked.gql(since).await, two);

        // Twice in a transaction, and with what that added before.
        let mut again = Within::new(&queries);
        again
            .does(&[
                "INSERT INTO person (name) VALUES ('Cid')",
                "TRUNCATE person CASCADE",
                "INSERT INTO person (name) VALUES ('Dan')",
                "TRUNCATE person, knows RESTART IDENTITY",
                "INSERT INTO person (name) VALUES ('Eve')",
            ])
            .await;
        again.commit().await;
        let all = "SELECT id, name FROM person";
        assert_eq!(asked.sql(all).await, [[Value::Int32(1), text("Eve")]]);
        queries.clear_away(HERE).await.unwrap();
        assert_eq!(held(cluster).await, 2);
    });
}

#[test]
fn what_is_left_of_a_table_goes_in_nobodys_way() {
    over(800, async |cluster| {
        let asked = Asked(cluster);
        let fill = "INSERT INTO person SELECT n, n FROM generate_series(1, 5000) AS g(n)";
        for statement in [
            "CREATE TABLE person (id INT PRIMARY KEY, no INT UNIQUE)",
            fill,
            "TRUNCATE person",
        ] {
            asked.does(statement).await;
        }
        let catalogs = Catalogs::new(cluster);
        assert!(catalogs.read(HERE).await.unwrap().has_left());

        let queries = Queries::new(cluster);
        let mut within = Within::new(&queries);
        within.does(&[fill]).await;
        queries.clear_away(HERE).await.unwrap();
        assert!(!catalogs.read(HERE).await.unwrap().has_left());
        within.commit().await;
        let count = asked.sql("SELECT count(*) FROM person").await;
        assert_eq!(count, [[Value::Int64(5_000)]]);
    });
}

#[test]
fn what_has_a_label_besides_that_of_a_table_that_is_emptied_stays_without() {
    over(772, async |cluster| {
        let asked = Asked(cluster);
        for statement in [
            "CREATE TABLE apart (id INT PRIMARY KEY)",
            "CREATE TABLE worker (no INT PRIMARY KEY)",
            "CREATE TABLE tool (id INT PRIMARY KEY, held INT REFERENCES worker)",
        ] {
            asked.does(statement).await;
        }
        asked
            .writes("INSERT (:apart&worker {id: 1, no: 7}), (:apart {id: 2})")
            .await;
        asked.does("INSERT INTO tool VALUES (1, 7)").await;
        asked.does("TRUNCATE apart").await;
        assert_eq!(asked.sql("SELECT id FROM apart").await.len(), 0);
        let worker = "SELECT w.no, t.id FROM worker w JOIN tool t ON t.held = w.no";
        assert_eq!(
            asked.sql(worker).await,
            [[Value::Int32(7), Value::Int32(1)]]
        );
        let labels = "MATCH (n:apart|worker) RETURN n.no";
        assert_eq!(asked.gql(labels).await, [[Value::Int32(7)]]);
    });
}

#[test]
fn a_table_takes_the_name_of_a_label_that_nothing_has() {
    over(801, async |cluster| {
        let asked = Asked(cluster);
        asked.does("CREATE TABLE t (id INT PRIMARY KEY)").await;
        asked.does("INSERT INTO t VALUES (1)").await;
        asked.writes("INSERT (:loose {id: 2})").await;
        let renames = "ALTER TABLE t RENAME TO loose";
        asked.sql_fails(renames, "loose is not empty").await;
        asked.writes("MATCH (n:loose) DELETE n").await;
        asked.does(renames).await;
        let labelled = "MATCH (n:loose) RETURN n.id";
        assert_eq!(asked.gql(labelled).await, [[Value::Int32(1)]]);
    });
}

#[test]
fn the_sequence_of_a_column_is_called_as_it_was_first() {
    over(750, async |cluster| {
        let asked = Asked(cluster);
        let own =
            "SELECT pg_get_serial_sequence('t', 'id') || ' ' || pg_get_serial_sequence('u', 'id')";
        for statement in [
            "CREATE TABLE t (id SERIAL PRIMARY KEY)",
            "COMMENT ON SEQUENCE t_id_seq IS 'its own'",
            "INSERT INTO t DEFAULT VALUES",
            "ALTER TABLE t RENAME TO u",
            // The name that it would have is taken.
            "CREATE TABLE t (id SERIAL PRIMARY KEY)",
        ] {
            asked.does(statement).await;
        }
        assert_eq!(
            told(&asked, own).await,
            ["public.t_id_seq1 public.t_id_seq"]
        );
        assert_eq!(told(&asked, REMARKS).await, ["its own"]);
        for statement in [
            "ALTER SEQUENCE t_id_seq RENAME TO first",
            "INSERT INTO u DEFAULT VALUES",
        ] {
            asked.does(statement).await;
        }
        assert_eq!(told(&asked, own).await, ["public.t_id_seq1 public.first"]);
        assert_eq!(told(&asked, REMARKS).await, ["its own"]);
        assert_eq!(
            asked.sql("SELECT nextval('first')").await,
            [[Value::Int64(3)]]
        );
        asked
            .sql_fails("SELECT nextval('t_id_seq')", "t_id_seq")
            .await;
        for (statement, why) in [
            ("CREATE TABLE first (a INT)", "first"),
            ("CREATE VIEW first AS SELECT 1", "first"),
            ("CREATE SEQUENCE first", "first"),
            (
                "CREATE TABLE v (id INT GENERATED ALWAYS AS IDENTITY (SEQUENCE NAME first))",
                "first",
            ),
        ] {
            asked.sql_fails(statement, why).await;
        }
        for statement in [
            "CREATE TABLE v (id INT GENERATED ALWAYS AS IDENTITY (SEQUENCE NAME of_v), \
             more INT NOT NULL)",
            "ALTER TABLE v ALTER COLUMN more ADD GENERATED BY DEFAULT AS IDENTITY \
             (SEQUENCE NAME public.of_more START 7)",
            "INSERT INTO v DEFAULT VALUES",
        ] {
            asked.does(statement).await;
        }
        let next = "SELECT nextval('of_v') * 100 + nextval('of_more')";
        assert_eq!(asked.sql(next).await, [[Value::Int64(208)]]);
    });
}
