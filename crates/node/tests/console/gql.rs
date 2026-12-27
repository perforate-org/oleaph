//! Statements in GQL, asked from the console.

use super::{Console, ask_for};

#[test]
fn an_operator_asks_gql_and_makes_an_index() {
    let dir = tempfile::tempdir().unwrap();
    let mut console = Console::start(
        &["--id", "1", "--listen", "127.0.0.1:0", "--found"],
        dir.path(),
    );
    drop(ask_for(&mut console, "namespace notes cft", 1, "ok"));
    for _again in 0..2 {
        drop(ask_for(
            &mut console,
            "gql notes CREATE INDEX names IF NOT EXISTS FOR (n:Name) ON (n.at)",
            1,
            "ok",
        ));
    }
    drop(ask_for(
        &mut console,
        "gql notes INSERT (:Name {at: 'moss  green'})",
        1,
        "ok",
    ));
    assert_eq!(
        console.ask("gql notes MATCH (n:Name) RETURN n.at AS at", 1),
        r#"ok: {"columns":["at"],"rows":[["moss  green"]]}"#,
        "as it was typed"
    );
    drop(ask_for(&mut console, "gql notes MATCH (n", 1, "error"));
    assert_eq!(
        console.ask("gql diary MATCH (n) RETURN n", 1),
        "error: there is no namespace diary"
    );
}
