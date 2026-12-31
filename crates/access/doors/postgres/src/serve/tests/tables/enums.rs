//! Labels, as clients have them.

use super::super::client::{Asks, Client, over};
use super::super::follow;

//= docs/tables.md#enumerated-types
//# PostgreSQL's clients are told that the values are texts.
#[test]
fn labels_go_as_texts() {
    over(70, async |server| {
        let mut client = Client::of(server).await;
        let said = [
            (
                "CREATE TYPE mood AS ENUM ('sad', 'ok', 'happy')",
                "CREATE TYPE, idle",
            ),
            (
                "CREATE TABLE p (id INT PRIMARY KEY, m mood DEFAULT 'ok')",
                "CREATE TABLE, idle",
            ),
            (
                "INSERT INTO p VALUES (1, 'sad') RETURNING m",
                "gives [m:134217729], (sad), INSERT 0 1, idle",
            ),
            ("INSERT INTO p VALUES (2, 'nope')", "error 22P02, idle"),
            ("CREATE TYPE mood AS ENUM ('sad')", "error 42710, idle"),
            ("ALTER TYPE mood ADD VALUE 'ok'", "error 42710, idle"),
            ("ALTER TYPE mood ADD VALUE 'best'", "ALTER TYPE, idle"),
            (
                "ALTER TYPE mood RENAME VALUE 'nope' TO 'x'",
                "error 22023, idle",
            ),
            (
                "CREATE CAST (text AS mood) WITH INOUT AS IMPLICIT",
                "CREATE CAST, idle",
            ),
            ("CREATE CAST (gone AS text) WITH INOUT", "error 42704, idle"),
            ("DROP TYPE nothing", "error 42704, idle"),
            ("DROP TYPE mood", "error 2BP01, idle"),
        ];
        follow(&mut client, &said).await;
        let write = Asks::default().run(
            "INSERT INTO p VALUES ($1, $2), ($3, $4::mood)",
            &[Some("2"), Some("best"), Some("3"), Some("happy")],
        );
        let written = "parsed, bound, INSERT 0 2, idle";
        assert_eq!(client.told(write.sync()).await, written);
        let read = Asks::default().run(
            "SELECT id FROM p WHERE m > $1 AND m = ANY($2) ORDER BY m DESC",
            &[Some("sad"), Some("{best,happy}")],
        );
        let ids = "parsed, bound, (2), (3), SELECT 2, idle";
        assert_eq!(client.told(read.sync()).await, ids);
        let undone = [
            ("BEGIN", "BEGIN, within"),
            ("DROP TYPE mood CASCADE", "note 00000, DROP TYPE, within"),
            (
                "SELECT * FROM p ORDER BY id",
                "gives [id:23], (1), (2), (3), SELECT 3, within",
            ),
            ("ROLLBACK", "ROLLBACK, idle"),
            (
                "SELECT max(m) AS most FROM p",
                "gives [most:25], (best), SELECT 1, idle",
            ),
        ];
        follow(&mut client, &undone).await;
    });
}

#[test]
fn labels_have_the_number_of_their_type() {
    over(152, async |server| {
        let mut client = Client::of(server).await;
        let made = [
            (
                "CREATE TYPE mood AS ENUM ('sad', 'ok')",
                "CREATE TYPE, idle",
            ),
            (
                "CREATE TABLE p (id INT PRIMARY KEY, m mood, ms mood[])",
                "CREATE TABLE, idle",
            ),
            (
                "SELECT oid, typarray FROM pg_type WHERE typname = 'mood'",
                "gives [oid:26 typarray:26], (134217729 201326593), SELECT 1, idle",
            ),
        ];
        follow(&mut client, &made).await;
        let read = "SELECT m, ms FROM p WHERE m = $1";
        let asked = Asks::default().parse("", read, &[]).describe("S").sync();
        let types = "parsed, takes [134217729], gives [m:134217729 ms:201326593], idle";
        assert_eq!(client.told(asked).await, types);
        // A client may say so itself, as it does once it has asked for the type.
        let add = "INSERT INTO p VALUES (1, $1, $2) RETURNING m, ms";
        let added = Asks::default()
            .parse("", add, &[134_217_729, 201_326_593])
            .bind(("", ""), &[Some("ok"), Some("{sad,ok}")])
            .execute("", 0);
        let row = "parsed, bound, (ok {sad,ok}), INSERT 0 1, idle";
        assert_eq!(client.told(added.sync()).await, row);
    });
}

#[test]
fn what_cannot_be_read_is_told_from_what_is_no_time() {
    over(153, async |server| {
        let mut client = Client::of(server).await;
        for (sql, told) in [
            ("SELECT 'x'::int", "22P02"),
            ("SELECT 'x'::uuid", "22P02"),
            ("SELECT 'x'::date", "22007"),
            ("SELECT 'x'::timestamptz", "22007"),
        ] {
            let fails = format!("error {told}, idle");
            assert_eq!(client.sql(sql).await, fails, "{sql}");
        }
        for (as_type, told) in [("int", "22P02"), ("date", "22007")] {
            let asks = Asks::default().run(&format!("SELECT $1::{as_type}"), &[Some("x")]);
            let fails = format!("parsed, error {told}, idle");
            assert_eq!(client.told(asks.sync()).await, fails, "{as_type}");
        }
        let day = Asks::default().run("SELECT $1::date AS at", &[Some("1990-01-02 +00")]);
        let row = "parsed, bound, (1990-01-02), SELECT 1, idle";
        assert_eq!(client.told(day.sync()).await, row);
    });
}
