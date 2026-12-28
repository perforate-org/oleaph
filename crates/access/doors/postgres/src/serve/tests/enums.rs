//! Labels, as clients have them.

use super::client::{Asks, Client, over};
use super::follow;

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
                "gives [m:25], (sad), INSERT 0 1, idle",
            ),
            ("INSERT INTO p VALUES (2, 'nope')", "error 22P02, idle"),
            ("CREATE TYPE mood AS ENUM ('sad')", "error 42710, idle"),
            ("ALTER TYPE mood ADD VALUE 'ok'", "error 42710, idle"),
            ("ALTER TYPE mood ADD VALUE 'best'", "ALTER TYPE, idle"),
            (
                "ALTER TYPE mood RENAME VALUE 'nope' TO 'x'",
                "error 22023, idle",
            ),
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
            ("DROP TYPE mood CASCADE", "DROP TYPE, within"),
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
