//! Texts that are searched, as connections do.

use super::super::client::{Asks, Client, over};
use super::super::follow;

#[test]
fn a_text_is_searched_in_the_language_that_a_connection_sets() {
    over(166, async |server| {
        let mut one = Client::of(server).await;
        let script = [
            (
                "CREATE TABLE post (id INT PRIMARY KEY, says TEXT, found TSVECTOR \
                 GENERATED ALWAYS AS (to_tsvector('english', says)) STORED)",
                "CREATE TABLE, idle",
            ),
            (
                "CREATE INDEX ON post USING gin (found)",
                "CREATE INDEX, idle",
            ),
            (
                "INSERT INTO post VALUES (1, 'The cats sat'), (2, 'Zwei Katzen'), (3, NULL)",
                "INSERT 0 3, idle",
            ),
            (
                "SELECT id, found FROM post WHERE found @@ to_tsquery('sitting | cat')",
                "gives [id:23 found:3614], (1 'cat':2 'sat':3), SELECT 1, idle",
            ),
            (
                "SELECT to_tsvector(says) AS v, 'cat:*'::tsquery AS q FROM post WHERE id = 2",
                "gives [v:3614 q:3615], ('katzen':2 'zwei':1 'cat':*), SELECT 1, idle",
            ),
            // What is worked out is neither sent nor taken.
            (
                "COPY post TO STDOUT (HEADER)",
                r#"out 0 [0, 0], "id\tsays\n", "1\tThe cats sat\n", "2\tZwei Katzen\n", "3\t\\N\n", all, COPY 3, idle"#,
            ),
            ("COPY post (id, found) TO STDOUT", "error 42P10, idle"),
            ("COPY post (found) FROM STDIN", "error 42P10, idle"),
            (
                "SHOW default_text_search_config",
                "gives [default_text_search_config:25], (pg_catalog.english), SHOW, idle",
            ),
            (
                "SET default_text_search_config = 'pg_catalog.german'",
                "SET, idle",
            ),
            (
                "SELECT id FROM post WHERE says @@ 'Katze'",
                "gives [id:23], (2), SELECT 1, idle",
            ),
            (
                "SELECT get_current_ts_config() AS c",
                "gives [c:25], (german), SELECT 1, idle",
            ),
            (
                "SET default_text_search_config = 'klingon'",
                "error 22023, idle",
            ),
            ("SELECT to_tsvector('klingon', 'a')", "error 42704, idle"),
            ("SELECT to_tsquery('a b')", "error 42601, idle"),
            ("SELECT 'a:x'::tsvector", "error 42601, idle"),
            (
                "SELECT ts_headline('a', 'a'::tsquery, 'Size=1')",
                "error 22023, idle",
            ),
            (
                "SELECT 'a:1'::tsvector @@ 'b'",
                "gives [?column?:16], (f), SELECT 1, idle",
            ),
        ];
        follow(&mut one, &script).await;
        let copied = Asks::default().copy("COPY post FROM STDIN", "4\tnothing\n");
        assert_eq!(one.told(copied).await, "in 0 [0, 0], COPY 1, idle");
        // Whoever comes later has the language of all.
        let mut other = Client::of(server).await;
        let asked = [(
            "SELECT id FROM post WHERE says @@ 'Katze'",
            "gives [id:23], SELECT 0, idle",
        )];
        follow(&mut other, &asked).await;
    });
}
