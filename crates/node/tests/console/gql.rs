//! Statements in GQL, asked from the console.

use super::apps::Four;
use super::search::EMBEDDER;
use super::{Console, ask_for, key_of, principal_of};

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

/// Asks `question` of the space `notes` until the answer is `rows`, as a node first
/// reads every text and vector of a shard, and its model each text.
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
//# A vector of your own is found as soon as it is written, and a text once the
//# model has read it.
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
    let of_words = "gql notes CREATE TEXT INDEX words FOR (n:note) ON (n.says)";
    drop(ask_for(&mut console, of_words, 1, "ok"));
    for again in ["", "RERANK FOR 'how to paint a boat' ON n.says"] {
        let both = format!(
            "MATCH (n:note) SEARCH n IN (VECTOR INDEX said FOR 'how to paint a boat', \
             TEXT INDEX words FOR 'boat' LIMIT 1) {again} SCORE AS s RETURN n.no AS no, s"
        );
        finds(&mut console, &both, "[[2,1.0]]");
    }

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
    // An order by how far vectors are apart goes by an index of that.
    for statement in [
        "INSERT (:spot {no: 1, at: CAST('[1,0]' AS VECTOR)})",
        "CREATE VECTOR INDEX spots FOR (s:spot) ON (s.at) \
         OPTIONS {dimensions: 2, similarity: 'euclidean'}",
        "INSERT (:spot {no: 2, at: CAST('[5,5]' AS VECTOR)})",
    ] {
        let line = format!("gql notes {statement}");
        drop(ask_for(&mut console, &line, 1, "ok"));
    }
    let sorted = "MATCH (s:spot) LET far = l2_distance(s.at, CAST('[5,2]' AS VECTOR)) \
                  RETURN s.no AS no, far ORDER BY far LIMIT 1";
    finds(&mut console, sorted, "[[2,3.0]]");
    assert!(console.quit().is_empty(), "nothing more");
}

//= docs/queries.md#words-in-texts
//# In a BFT space each member scores the texts itself, and a score holds once `f + 1` of them give
//# the same.
//= docs/queries.md#what-is-nearest-to-something
//# In a BFT space `SEARCH` finds vectors of your own, but no texts by what they mean: the members may
//# have different models.
/// Each member has indexes of its own, and the client believes what enough of them
/// tell alike.
#[test]
fn the_members_of_a_committee_tell_alike_what_goes_with_words_and_vectors() {
    let (four, keys) = (Four::new(), tempfile::tempdir().unwrap());
    let controller = principal_of(keys.path());
    let lines = format!("shard 40\nspace 7 notes\ncontroller {controller}\n");
    let none = [const { Vec::new() }; 4];
    let mut consoles = four.start(&lines, &key_of(keys.path()), none);
    let statements = [
        "INSERT (:note {no: 1, says: 'a red boat on a red lake', face: [1.0, 0.0]})",
        "CREATE TEXT INDEX said FOR (n:note) ON (n.says)",
        "CREATE VECTOR INDEX face FOR (n:note) ON (n.face) OPTIONS {dimensions: 2}",
        "INSERT (:note {no: 2, says: 'the boat of someone else', face: [0.6, 0.8]})",
        "INSERT (:note {no: 3, says: 'green tea', face: [0.0, 1.0]})",
        "INSERT (:note {no: 4, says: 'one more red thing'})",
    ];
    for (statement, at) in statements.iter().zip([0, 1, 2, 3, 0, 1]) {
        let line = format!("gql notes {statement}");
        drop(ask_for(&mut consoles[at], &line, 1, "ok"));
    }
    let worded =
        "MATCH (n:note) RETURN n.no AS no ORDER BY text_score(n.says, 'red boat') DESC LIMIT 3";
    finds(&mut consoles[0], worded, "[[1],[4],[2]]");
    let phrased = "MATCH (n:note) WHERE text_score(n.says, '\"red boat\" lake') > 0 RETURN n.no";
    finds(&mut consoles[3], phrased, "[[1]]");
    let near = "MATCH (n:note) SEARCH n IN (VECTOR INDEX face FOR [0.5, 0.9] LIMIT 2) SCORE AS s \
                RETURN n.no AS no ORDER BY s DESC";
    finds(&mut consoles[1], near, "[[2],[3]]");
    for (weight, best) in [("", "[[2]]"), (" WEIGHT 0", "[[1]]")] {
        let both = format!(
            "MATCH (n:note) SEARCH n IN (VECTOR INDEX face FOR [0.5, 0.9]{weight}, \
             TEXT INDEX said FOR 'red boat' LIMIT 1) SCORE AS s RETURN n.no AS no"
        );
        finds(&mut consoles[2], &both, best);
    }
    let quoted = "MATCH (n:note) SEARCH n IN (VECTOR INDEX face FOR [0.5, 0.9] WEIGHT 0, \
                  TEXT INDEX said FOR '\"green tea\"' LIMIT 1) SCORE AS s RETURN n.no AS no";
    finds(&mut consoles[3], quoted, "[[3]]");
    let cypher = "CYPHER MATCH (n:note) WITH n.no % 2 AS odd, count(*) AS many \
                  RETURN odd, many ORDER BY odd";
    finds(&mut consoles[0], cypher, "[[0,2],[1,2]]");

    // What a write changed is seen by whoever asks after it, and the same by all.
    let scores = "gql notes MATCH (n:note) WHERE text_score(n.says, 'red boat') > 0 \
                  RETURN n.no AS no, text_score(n.says, 'red boat') AS score ORDER BY no";
    let mut before = String::new();
    for (statement, left) in [
        ("MATCH (n:note {no: 4}) DELETE n", "[1,"),
        (
            "MATCH (n:note {no: 1}) SET n.says = 'green tea, too'",
            "[2,",
        ),
        ("INSERT (:note {no: 5, says: 'boat'})", "[5,"),
    ] {
        drop(ask_for(
            &mut consoles[2],
            &format!("gql notes {statement}"),
            1,
            "ok",
        ));
        let told: Vec<_> = consoles.iter_mut().map(|one| one.ask(scores, 1)).collect();
        assert!(told.iter().all(|one| *one == told[0]), "{told:?}");
        assert!(told[0].contains(left), "{}", told[0]);
        assert!(!told[0].contains("[4,"), "it is gone: {}", told[0]);
        assert_ne!(told[0], before);
        before.clone_from(&told[0]);
    }

    let says = "gql notes CREATE VECTOR INDEX meant FOR (n:note) ON (n.says)";
    drop(ask_for(&mut consoles[0], says, 1, "ok"));
    let meant = "gql notes MATCH (n:note) SEARCH n IN (VECTOR INDEX meant FOR 'tea' LIMIT 1) \
                 SCORE AS s RETURN n.no AS no";
    let again = "gql notes MATCH (n:note) SEARCH n IN (VECTOR INDEX face FOR [1, 0] LIMIT 1) \
                 RERANK FOR 'tea' ON n.says SCORE AS s RETURN n.no AS no";
    for asked in [meant, again] {
        let told = consoles[0].ask(asked, 1);
        assert!(told.contains("SEARCH by what texts mean"), "{told}");
    }

    // One may be down.
    let down = consoles.pop().unwrap();
    assert!(down.quit().is_empty(), "nothing more");
    assert_eq!(consoles[0].ask(scores, 1), before);
    for console in consoles {
        assert!(console.quit().is_empty(), "nothing more");
    }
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
