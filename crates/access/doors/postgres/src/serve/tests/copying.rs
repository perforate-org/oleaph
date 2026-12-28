//! Rows that clients send and get by `COPY`.

use super::client::{Asks, Client, over};
use super::{fill, follow};

/// Has `client` ask each of these, and be told what is beside it.
async fn tell<const N: usize>(client: &mut Client, script: [(Asks, &str); N]) {
    for (asks, told) in script {
        assert_eq!(client.told(asks).await, told);
    }
}

#[test]
fn rows_go_out_as_lines() {
    over(40, async |server| {
        let mut client = Client::of(server).await;
        fill(&mut client).await;
        let more = "INSERT INTO t VALUES (3, E'a\\tb\\\\c'), (4, 'say \"hi\", you'), (5, '')";
        let script = [
            (more, "INSERT 0 3, idle"),
            (
                "COPY (SELECT k, v FROM t WHERE k < 4 ORDER BY k) TO STDOUT",
                r#"out 0 [0, 0], "1\tone\n", "2\ttwo\n", "3\ta\\tb\\\\c\n", all, COPY 3, idle"#,
            ),
            (
                "COPY (SELECT v, nullif(k, 4) AS k FROM t WHERE k > 3 ORDER BY t.k) \
                 TO STDOUT (FORMAT csv, HEADER)",
                r#"out 0 [0, 0], "v,k\n", "\"say \"\"hi\"\", you\",\n", "\"\",5\n", all, COPY 2, idle"#,
            ),
            (
                "COPY (SELECT k, v FROM t WHERE k = 1) TO STDOUT (FORMAT csv, FORCE_QUOTE (v))",
                r#"out 0 [0, 0], "1,\"one\"\n", all, COPY 1, idle"#,
            ),
            ("COPY t (v) TO STDOUT WHERE k = 1", "error 42601, idle"),
            (
                "SELECT 1 AS a; COPY (SELECT 2 AS b) TO STDOUT; SELECT 3 AS c",
                r#"gives [a:23], (1), SELECT 1, out 0 [0], "2\n", all, COPY 1, gives [c:23], (3), SELECT 1, idle"#,
            ),
            ("COPY nowhere TO STDOUT", "error 42601, idle"),
            ("COPY t TO '/tmp/t'", "error 22023, idle"),
            ("COPY t TO STDOUT (DELIMITER 'ab')", "error 22023, idle"),
        ];
        follow(&mut client, &script).await;
    });
}

//= docs/postgresql.md#copy
//# All rows that a `COPY` brings are added, or none.
#[test]
fn rows_come_in_as_lines_all_or_none() {
    over(41, async |server| {
        let mut client = Client::of(server).await;
        fill(&mut client).await;
        let seen = "SELECT string_agg(k || '=' || v, ' ' ORDER BY k) AS s FROM t";
        let rows = "3\tthree\n4\ta\\tb\n";
        let asks = [
            (
                Asks::default().copy("COPY t FROM STDIN", rows),
                "in 0 [0, 0], COPY 2, idle",
            ),
            (
                // In whatever pieces they come, and in the order that it says.
                Asks::default()
                    .query("COPY t (v, k) FROM STDIN (FORMAT csv, HEADER)")
                    .copied("v,k\r")
                    .copied("\n\"fi")
                    .copied("ve\",5\r\n")
                    .copied("six,")
                    .copied("6")
                    .copied_all(),
                "in 0 [0, 0], COPY 2, idle",
            ),
            (
                Asks::default().copy("COPY t FROM STDIN", ""),
                "in 0 [0, 0], COPY 0, idle",
            ),
            (
                Asks::default().copy("COPY t FROM STDIN WHERE k > 7", "7\tx\n8\ty\n9\tz\n"),
                "in 0 [0, 0], COPY 2, idle",
            ),
            // Whatever comes after the end is not read.
            (
                Asks::default().copy("COPY t FROM STDIN", "10\tten\n\\.\nx\n"),
                "in 0 [0, 0], COPY 1, idle",
            ),
            // One is there already.
            (
                Asks::default().copy("COPY t FROM STDIN", "20\tx\n1\ty\n"),
                "in 0 [0, 0], error 23505, idle",
            ),
            (
                Asks::default().copy("COPY t FROM STDIN", "20\t\\N\n"),
                "in 0 [0, 0], error 23502, idle",
            ),
            (
                Asks::default()
                    .query("COPY t FROM STDIN")
                    .copied("20\tx\n")
                    .copied_none("no"),
                "in 0 [0, 0], error 57014, idle",
            ),
            (
                Asks::default().query("COPY t FROM STDIN").query("SELECT 1"),
                "in 0 [0, 0], error 08P01, idle",
            ),
        ];
        tell(&mut client, asks).await;
        let all = "1=one 2=two 3=three 4=a\tb 5=five 6=six 8=y 9=z 10=ten";
        let all = format!("gives [s:25], ({all}), SELECT 1, idle");
        assert_eq!(client.sql(seen).await, all);
    });
}

//= docs/tables.md#numbers-and-uuids
//# A `GENERATED ALWAYS` column takes a value only from `COPY` and from `INSERT
//# … OVERRIDING SYSTEM VALUE`
#[test]
fn rows_keep_the_numbers_that_they_come_with() {
    over(48, async |server| {
        let mut client = Client::of(server).await;
        let made = "CREATE TABLE n (k INT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, v TEXT)";
        assert_eq!(client.sql(made).await, "CREATE TABLE, idle");
        let asks = [
            (
                Asks::default().copy("COPY n FROM STDIN", "70\ta\n80\tb\n"),
                "in 0 [0, 0], COPY 2, idle",
            ),
            (
                Asks::default().copy("COPY n (v) FROM STDIN", "c\n"),
                "in 0 [0], COPY 1, idle",
            ),
        ];
        tell(&mut client, asks).await;
        let refused = client.sql("INSERT INTO n VALUES (90, 'd')").await;
        assert_eq!(refused, "error 428C9, idle");
        let seen = client.sql("SELECT string_agg(k || v, ' ' ORDER BY v) AS s FROM n");
        assert_eq!(seen.await, "gives [s:25], (70a 80b 1c), SELECT 1, idle");
    });
}

//= docs/postgresql.md#copy
//# The error for a bad row names its line and column.
#[test]
fn a_row_that_is_none_is_told_of_with_its_place() {
    over(42, async |server| {
        let mut client = Client::of(server).await;
        fill(&mut client).await;
        for (sql, rows, why) in [
            (
                "COPY t FROM STDIN",
                "3\tx\n4\n",
                r#"22P04 "missing data for column "v"" at COPY t, line 2"#,
            ),
            (
                "COPY t FROM STDIN",
                "3\tx\ty\n",
                r#"22P04 "extra data after last expected column" at COPY t, line 1"#,
            ),
            (
                "COPY t FROM STDIN",
                "3\tx\n4\ty\nfive\tz\n",
                r#"22P02 "invalid input syntax for type integer: "five"" at COPY t, line 3, column k: "five""#,
            ),
            (
                "COPY t FROM STDIN",
                "three\n",
                r#"22P02 "invalid input syntax for type integer: "three"" at COPY t, line 1, column k: "three""#,
            ),
            (
                "COPY t FROM STDIN (FORMAT csv, HEADER MATCH)",
                "k,w\n",
                r#"22P04 "column name mismatch in header line field 2: got "w", expected "v"" at COPY t, line 1"#,
            ),
            (
                "COPY t FROM STDIN (HEADER MATCH)",
                "k\n",
                r#"22P04 "wrong number of fields in header line: got 1, expected 2" at COPY t, line 1"#,
            ),
            (
                "COPY t FROM STDIN (HEADER MATCH)",
                "\\N\tv\n",
                r#"22P04 "column name mismatch in header line field 1: got null value ("\N"), expected "k"" at COPY t, line 1"#,
            ),
        ] {
            let told = client.told(Asks::default().copy(sql, rows)).await;
            assert_eq!(told, format!("in 0 [0, 0], error {why}, idle"), "{rows}");
        }
        let script = [
            ("COPY t (k, w) FROM STDIN", "error 42703, idle"),
            ("COPY t (k, k) FROM STDIN", "error 42701, idle"),
            ("COPY t (k, k) TO STDOUT", "error 42701, idle"),
            (
                "COPY t (k) FROM STDIN (FORMAT csv, FORCE_NULL (v))",
                "error 42P10, idle",
            ),
            (
                "SELECT count(*) AS n FROM t",
                "gives [n:20], (2), SELECT 1, idle",
            ),
        ];
        follow(&mut client, &script).await;
    });
}

#[test]
fn rows_come_within_what_came_before_them() {
    over(43, async |server| {
        let mut client = Client::of(server).await;
        fill(&mut client).await;
        let two = "INSERT INTO t VALUES (3, 'c'); COPY t FROM STDIN; COPY t FROM STDIN; \
                   SELECT count(*) AS n FROM t";
        let both = Asks::default().copy(two, "4\td\n");
        // All of a text is undone if one of it fails.
        let fails = "UPDATE t SET v = 'x'; COPY t FROM STDIN; COPY t (v) TO STDOUT WHERE false";
        let asks = [
            (
                both.copied("5\te\n").copied_all(),
                "INSERT 0 1, in 0 [0, 0], COPY 1, in 0 [0, 0], COPY 1, \
                 gives [n:20], (5), SELECT 1, idle",
            ),
            (
                Asks::default().copy(fails, "6\tf\n"),
                "UPDATE 5, in 0 [0, 0], COPY 1, error 42601, idle",
            ),
            (Asks::default().query("BEGIN"), "BEGIN, within"),
            (
                Asks::default().query("DELETE FROM t WHERE k > 2"),
                "DELETE 3, within",
            ),
            (
                Asks::default().copy("COPY t FROM STDIN", "7\tg\n"),
                "in 0 [0, 0], COPY 1, within",
            ),
        ];
        tell(&mut client, asks).await;
        let script = [
            (
                "COPY (SELECT * FROM t ORDER BY k) TO STDOUT (DELIMITER '|')",
                r#"out 0 [0, 0], "1|one\n", "2|two\n", "7|g\n", all, COPY 3, within"#,
            ),
            ("ROLLBACK", "ROLLBACK, idle"),
            (
                "SELECT count(*) AS n FROM t",
                "gives [n:20], (5), SELECT 1, idle",
            ),
            ("BEGIN READ ONLY", "BEGIN, within"),
            ("COPY t FROM STDIN", "error 25006, failed"),
            ("COPY t FROM STDIN", "error 25P02, failed"),
            ("ROLLBACK", "ROLLBACK, idle"),
        ];
        follow(&mut client, &script).await;
    });
}

#[test]
fn rows_come_to_a_statement_that_was_prepared() {
    over(44, async |server| {
        let mut client = Client::of(server).await;
        fill(&mut client).await;
        // As most clients do it: the end of what they ask comes first.
        let begun = Asks::default()
            .parse("s", "COPY t FROM STDIN (FORMAT binary)", &[])
            .describe("Ss")
            .bind(("", "s"), &[])
            .describe("P")
            .execute("", 0)
            .sync();
        client.send(begun).await;
        let told = "parsed, takes [], gives nothing, bound, gives nothing, in 1 [1, 1]";
        assert_eq!(client.until(b'G').await, told);
        let mut rows = b"PGCOPY\n\xFF\r\n\0\0\0\0\0\0\0\0\0".to_vec();
        rows.extend(b"\0\x02\0\0\0\x04\0\0\0\x03\0\0\0\x01c\xFF\xFF");
        let row = r#""PGCOPY\n�\r\n\0\0\0\0\0\0\0\0\0\0\u{2}\0\0\0\u{1}c\0\0\0\u{4}\0\0\0\u{3}""#;
        let sent = format!("out 1 [1, 1], {row}, \"��\", all, COPY 1");
        let out = "COPY (SELECT v, k FROM t WHERE k = 3) TO STDOUT (FORMAT binary)";
        let why =
            r#""invalid input syntax for type integer: "x"" at COPY t, line 1, column k: "x""#;
        let asks = [
            (
                Asks::default().copied(&rows).copied_all().sync(),
                "COPY 1, idle",
            ),
            (
                Asks::default()
                    .run(
                        "COPY (SELECT 1 AS a WHERE false) TO STDOUT (FORMAT binary)",
                        &[],
                    )
                    .sync(),
                r#"parsed, bound, out 1 [1], "PGCOPY\n�\r\n\0\0\0\0\0\0\0\0\0��", all, COPY 0, idle"#,
            ),
            (
                Asks::default().run(out, &[]).sync(),
                &format!("parsed, bound, {sent}, idle"),
            ),
            // What comes after one that failed is passed over up to the end.
            (
                Asks::default()
                    .run("COPY t FROM STDIN", &[])
                    .copied("x\ty\n")
                    .copied("4\td\n")
                    .copied_all()
                    .run("SELECT 1 AS one", &[])
                    .sync(),
                &format!("parsed, bound, in 0 [0, 0], error 22P02 {why}, idle"),
            ),
            (
                Asks::default()
                    .run("COPY (SELECT $1::int) TO STDOUT", &[Some("1")])
                    .sync(),
                "error 42601, idle",
            ),
        ];
        tell(&mut client, asks).await;
    });
}

#[test]
fn values_of_all_types_go_out_and_come_back() {
    over(45, async |server| {
        let mut client = Client::of(server).await;
        let columns = "k INT PRIMARY KEY, a INT[], j JSONB, n NUMERIC(10, 2), f FLOAT8, \
                       b BOOLEAN, d DATE, z TIMESTAMPTZ, u UUID, y BYTEA";
        let row = "1, '{1,NULL}', '{\"a\": [\"b\"]}', 2.5, 0.1, true, '2026-01-02', \
                   '2026-01-02 03:04:05+00', '11111111-2222-3333-4444-555555555555', '\\x00ff'";
        for sql in [
            format!("CREATE TABLE one ({columns})"),
            format!("CREATE TABLE two ({columns})"),
            format!("INSERT INTO one VALUES ({row}), (2{})", ", NULL".repeat(9)),
            "SET TIME ZONE 'Asia/Tokyo'".to_owned(),
        ] {
            let told = client.sql(&sql).await;
            assert!(!told.contains("error"), "{sql}: {told}");
        }
        let line = r#""1\t{1,NULL}\t{\"a\": [\"b\"]}\t2.50\t0.1\tt\t2026-01-02\t2026-01-02 12:04:05+09\t11111111-2222-3333-4444-555555555555\t\\\\x00ff\n""#;
        let nulls = format!("\"2{}\\n\"", "\\t\\\\N".repeat(9));
        let out = client
            .sql("COPY (SELECT * FROM one ORDER BY k) TO STDOUT")
            .await;
        let zeros = [0; 10];
        assert_eq!(
            out,
            format!("out 0 {zeros:?}, {line}, {nulls}, all, COPY 2, idle")
        );
        for format in ["text", "csv", "binary"] {
            let sent = client
                .rows(&format!("COPY one TO STDOUT (FORMAT {format})"))
                .await;
            let sql = format!("COPY two FROM STDIN (FORMAT {format})");
            let told = client.told(Asks::default().copy(&sql, &sent)).await;
            assert!(told.ends_with("COPY 2, idle"), "{format}: {told}");
            let same = "SELECT string_agg(o::text, ' ' ORDER BY k) = \
                        (SELECT string_agg(w::text, ' ' ORDER BY k) FROM two AS w) AS same \
                        FROM one AS o";
            let script = [
                (same, "gives [same:16], (t), SELECT 1, idle"),
                ("DELETE FROM two", "DELETE 2, idle"),
            ];
            follow(&mut client, &script).await;
        }
    });
}

//= docs/postgresql.md#copy
//# `src` and `dst` of an edge table are given as the primary keys of the rows
//# at the ends.
#[test]
fn edges_come_between_the_rows_that_they_name() {
    over(47, async |server| {
        let mut client = Client::of(server).await;
        fill(&mut client).await;
        for sql in [
            "CREATE TABLE place (name TEXT PRIMARY KEY)",
            "CREATE TABLE person (id INT PRIMARY KEY)",
            "CREATE EDGE TABLE road (FROM place TO place, km INT)",
            "CREATE EDGE TABLE knows (FROM person TO person)",
            "INSERT INTO place VALUES ('a'), ('b')",
            "INSERT INTO person VALUES (5), (6)",
        ] {
            let told = client.sql(sql).await;
            assert!(!told.contains("error"), "{sql}: {told}");
        }
        let asks = [
            (
                Asks::default().copy("COPY road FROM STDIN", "a\tb\t7\n"),
                "in 0 [0, 0, 0], COPY 1, idle",
            ),
            (
                Asks::default().copy("COPY road (src, dst) FROM STDIN", "a\tc\n"),
                "in 0 [0, 0], error 23503, idle",
            ),
            (
                Asks::default().copy("COPY knows FROM STDIN", "5\t6\n"),
                "in 0 [0, 0], COPY 1, idle",
            ),
        ];
        tell(&mut client, asks).await;
        let script = [
            (
                "COPY (SELECT a.name AS a, b.name AS b, km FROM road AS r \
                 JOIN place AS a ON a._id = r._src JOIN place AS b ON b.name = r.dst) TO STDOUT",
                r#"out 0 [0, 0, 0], "a\tb\t7\n", all, COPY 1, idle"#,
            ),
            (
                "COPY road TO STDOUT",
                r#"out 0 [0, 0, 0], "a\tb\t7\n", all, COPY 1, idle"#,
            ),
            (
                "COPY knows TO STDOUT",
                r#"out 0 [0, 0], "5\t6\n", all, COPY 1, idle"#,
            ),
        ];
        follow(&mut client, &script).await;
    });
}

#[test]
fn many_rows_are_added_as_one() {
    over(46, async |server| {
        let (mut client, mut other) = (Client::of(server).await, Client::of(server).await);
        fill(&mut client).await;
        client
            .send(Asks::default().query("COPY t FROM STDIN"))
            .await;
        for k in 3..40 {
            let row = format!("{k}\tx\n");
            client.send(Asks::default().copied(row)).await;
        }
        let seen = "SELECT count(*) AS n FROM t";
        // None is seen before all are there.
        follow(&mut other, &[(seen, "gives [n:20], (2), SELECT 1, idle")]).await;
        client.send(Asks::default().copied_all()).await;
        assert_eq!(client.until(b'Z').await, "in 0 [0, 0], COPY 37, idle");
        follow(&mut other, &[(seen, "gives [n:20], (39), SELECT 1, idle")]).await;
        // None is there if a late one fails.
        let rows: Vec<_> = (40..80).map(|k| format!("{k}\tx\n")).collect();
        let rows = rows.concat() + "1\tx\n";
        let asks = Asks::default().copy("COPY t FROM STDIN", rows);
        let told = client.told(asks).await;
        assert_eq!(told, "in 0 [0, 0], error 23505, idle");
        follow(&mut other, &[(seen, "gives [n:20], (39), SELECT 1, idle")]).await;
    });
}
