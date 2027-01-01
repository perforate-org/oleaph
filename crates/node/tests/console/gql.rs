//! Statements in GQL, asked from the console.

use super::search::EMBEDDER;
use super::{Console, ask_for};

#[test]
fn an_operator_asks_gql_and_makes_an_index() {
    let dir = tempfile::tempdir().unwrap();
    let mut console = Console::start(
        &["--id", "1", "--listen", "127.0.0.1:0", "--found"],
        dir.path(),
    );
    drop(ask_for(&mut console, "space notes cft", 1, "ok"));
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
        "error: there is no space diary"
    );
}

/// Asks `question` of the space `notes` until the answer is `rows`, as a vector index
/// follows the graph a moment later.
fn finds(console: &mut Console, question: &str, rows: &str) {
    let wanted = format!("\"rows\":{rows}}}");
    let mut told = String::new();
    let is_found = console.rounds_until("keep index", |console| {
        told = console.ask(&format!("gql notes {question}"), 1);
        told.ends_with(&wanted)
    });
    assert!(is_found, "{question}: {told}, not {rows}");
}

//= docs/queries.md#what-is-nearest-to-something
//# The index follows the graph a moment later, and a text once the model has
//# read it.
#[test]
fn a_node_finds_the_nearest_of_what_a_graph_has() {
    let dir = tempfile::tempdir().unwrap();
    let start = [
        "--id",
        "1",
        "--listen",
        "127.0.0.1:0",
        "--embedder",
        &EMBEDDER,
        "--found",
    ];
    let mut console = Console::start(&start, dir.path());
    drop(ask_for(&mut console, "space notes cft", 1, "ok"));
    for statement in [
        "INSERT (:photo {no: 1, owner: 'ada', face: [1.0, 0.0]})",
        "INSERT (:photo {no: 2, owner: 'bob', face: [0.9, 0.1]})",
        "CREATE VECTOR INDEX face FOR (p:photo) ON (p.face) WITH [p.owner] \
         OPTIONS {dimensions: 2, similarity: 'cosine'}",
        "CREATE VECTOR INDEX said FOR (n:note) ON (n.says)",
        "INSERT (:photo {no: 3, owner: 'ada', face: [0.0, 1.0]})",
        "INSERT (:note {no: 1, says: '緑茶の淹れ方'})",
        "INSERT (:note {no: 2, says: 'how to paint a boat'})",
    ] {
        drop(ask_for(
            &mut console,
            &format!("gql notes {statement}"),
            1,
            "ok",
        ));
    }
    let nearest = "MATCH (p:photo) SEARCH p IN (VECTOR INDEX face FOR [0.9, 0.1] LIMIT 2) \
                   SCORE AS s RETURN p.no AS no ORDER BY s DESC";
    finds(&mut console, nearest, "[[2],[1]]");
    let own = "MATCH (p:photo) SEARCH p IN (VECTOR INDEX face FOR [0.1, 0.9] \
               WHERE p.owner = 'ada' LIMIT 1) SCORE AS s RETURN p.no AS no";
    finds(&mut console, own, "[[3]]");
    // The model that the node has makes the vectors of texts.
    let says = "MATCH (n:note) SEARCH n IN (VECTOR INDEX said FOR 'how to paint a boat' LIMIT 1) \
                SCORE AS s RETURN n.no AS no, s > 0.99 AS same";
    finds(&mut console, says, "[[2,true]]");

    let changed = "MATCH (p:photo {no: 3}) SET p.face = [1.0, -0.1]";
    drop(ask_for(
        &mut console,
        &format!("gql notes {changed}"),
        1,
        "ok",
    ));
    finds(&mut console, own, "[[1]]");
    let gone = "MATCH (p:photo {no: 2}) DELETE p";
    drop(ask_for(&mut console, &format!("gql notes {gone}"), 1, "ok"));
    finds(&mut console, nearest, "[[1],[3]]");
    drop(ask_for(
        &mut console,
        "gql notes DROP VECTOR INDEX face",
        1,
        "ok",
    ));
    let told = console.ask(&format!("gql notes {own}"), 1);
    assert!(told.contains("there is no vector index face"), "{told}");
    assert!(console.quit().is_empty(), "nothing more");
}

#[test]
fn a_node_without_a_model_says_that_it_finds_no_texts_by_what_they_mean() {
    let dir = tempfile::tempdir().unwrap();
    let start = ["--id", "1", "--listen", "127.0.0.1:0", "--found"];
    let mut console = Console::start(&start, dir.path());
    drop(ask_for(&mut console, "space notes cft", 1, "ok"));
    for statement in [
        "CREATE VECTOR INDEX said FOR (n:note) ON (n.says)",
        "INSERT (:note {says: 'a'})",
    ] {
        let told = format!("gql notes {statement}");
        drop(ask_for(&mut console, &told, 1, "ok"));
    }
    let search = "gql notes MATCH (n:note) SEARCH n IN (VECTOR INDEX said FOR 'a' LIMIT 1) \
                  SCORE AS s RETURN s";
    let told = console.ask(search, 1);
    assert!(told.contains("no model that embeds texts"), "{told}");
    assert!(console.quit().is_empty(), "nothing more");
}
