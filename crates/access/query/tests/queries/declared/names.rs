//! What indexes are called.

use oleaph_query::Value;

use super::{Asked, over, text};

/// The indexes, as they would be declared, by their names.
const INDEXES: &str = "SELECT indexdef FROM pg_indexes ORDER BY indexname";

/// The texts that `question` comes to.
async fn told(asked: &Asked<'_>, question: &str) -> Vec<String> {
    let rows = asked.sql(question).await;
    let texts = rows.iter().map(|row| match &**row {
        [Value::Text(text)] => text.clone(),
        other => panic!("{question}: {other:?}"),
    });
    texts.collect()
}

#[test]
fn an_index_that_is_like_another_goes_by_a_name_of_its_own() {
    over(730, async |cluster| {
        let asked = Asked(cluster);
        for statement in [
            "CREATE TABLE t (id INT PRIMARY KEY, a INT, b INT)",
            "INSERT INTO t VALUES (1, 5, 6), (2, 7, 8)",
            "CREATE INDEX ON t (a)",
            "CREATE INDEX ON t (a)",
            "CREATE INDEX down ON t (a DESC)",
            "COMMENT ON INDEX down IS 'the last first'",
            "COMMENT ON INDEX t_a_idx IS 'the first'",
        ] {
            asked.does(statement).await;
        }
        asked
            .sql_fails("CREATE INDEX down ON t (a DESC)", "down")
            .await;
        let [key, first, second, down] = [
            "CREATE UNIQUE INDEX t_pkey ON public.t USING btree (id)",
            "CREATE INDEX t_a_idx ON public.t USING btree (a)",
            "CREATE INDEX t_a_idx1 ON public.t USING btree (a)",
            "CREATE INDEX down ON public.t USING btree (a DESC)",
        ];
        assert_eq!(told(&asked, INDEXES).await, [down, first, second, key]);
        let number = "SELECT CAST('down'::regclass AS oid) :: text";
        let before = told(&asked, number).await;

        // It is read, and has the rest, by whatever name is left.
        asked.does("DROP INDEX t_a_idx").await;
        asked.does("DROP INDEX t_a_idx1").await;
        assert_eq!(told(&asked, INDEXES).await, [down, key]);
        assert_eq!(told(&asked, number).await, before);
        let said = "SELECT description FROM pg_description \
                    WHERE objoid = 'down'::regclass";
        assert_eq!(told(&asked, said).await, ["the last first"]);
        let found = asked.sql("SELECT b FROM t WHERE a = 7").await;
        assert_eq!(found, [[Value::Int32(8)]]);
        asked.does("DROP INDEX down").await;
        assert_eq!(told(&asked, INDEXES).await, [key]);
        asked.sql_fails("DROP INDEX down", "down").await;
    });
}

#[test]
fn the_index_of_a_key_keeps_its_name_and_leaves_its_likes() {
    over(731, async |cluster| {
        let asked = Asked(cluster);
        for statement in [
            "CREATE TABLE t (id INT PRIMARY KEY, a INT CONSTRAINT one UNIQUE)",
            "CREATE UNIQUE INDEX like_it ON t (a)",
        ] {
            asked.does(statement).await;
        }
        asked.sql_fails("DROP INDEX one", "t").await;
        asked.does("ALTER TABLE t DROP CONSTRAINT one").await;
        let left = asked
            .sql("SELECT indexname FROM pg_indexes ORDER BY 1")
            .await;
        assert_eq!(left, [[text("like_it")], [text("t_pkey")]]);
        asked.does("INSERT INTO t VALUES (1, 5)").await;
        asked
            .sql_fails("INSERT INTO t VALUES (2, 5)", "another")
            .await;
        // The other way round, the key needs what is left.
        asked
            .does("ALTER TABLE t ADD CONSTRAINT two UNIQUE (a)")
            .await;
        asked.sql_fails("DROP INDEX like_it", "t").await;
        asked.does("ALTER TABLE t DROP CONSTRAINT two").await;
        asked.does("DROP INDEX like_it").await;
        let last = asked.sql("SELECT indexname FROM pg_indexes").await;
        assert_eq!(last, [[text("t_pkey")]]);
        asked.does("INSERT INTO t VALUES (2, 5)").await;
    });
}
