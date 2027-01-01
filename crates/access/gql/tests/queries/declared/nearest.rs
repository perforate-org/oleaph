//! The vertices nearest to something, which an index of their vectors, or of what
//! their texts mean, says: `SEARCH`.

use std::collections::BTreeMap;

use oleaph_gql::{Text, Value};

use crate::graph::Held;
use crate::graph::asked::{Asked, listed};

/// Photos with a vector each, but one, and notes, one of which has no text.
fn kept() -> Asked {
    let mut asked = Asked::default();
    asked.indexes(
        "CREATE VECTOR INDEX face FOR (p:photo) ON (p.face) WITH [p.owner, p.at] \
         OPTIONS {dimensions: 2, similarity: 'cosine'}",
    );
    asked.indexes(
        "CREATE VECTOR INDEX place FOR (p:photo) ON (p.place) \
         OPTIONS {dimensions: 2, similarity: 'dot'}",
    );
    asked.indexes(
        "CREATE VECTOR INDEX lies FOR (p:photo) ON (p.place) \
         OPTIONS {dimensions: 2, similarity: 'euclidean'}",
    );
    asked.indexes("CREATE VECTOR INDEX said FOR (n:note) ON (n.says) WITH [n.owner]");
    asked.indexes("CREATE INDEX words FOR (n:note) ON (n.says)");
    asked.indexes("CREATE TEXT INDEX texts FOR (n:note) ON (n.says) WITH [n.owner]");
    asked.indexes("CREATE TEXT INDEX captions FOR (p:photo) ON (p.about)");
    asked.indexes("CREATE VECTOR INDEX shown FOR (p:photo) ON (p.about)");
    for (label, no, owner, at, face, place) in [
        ("photo", 1, "'ada'", 10, "[2.0, 0.0]", "[1.0, 1.0]"),
        ("photo", 2, "'ada'", 20, "[3, 4]", "[5.0, 0.0]"),
        ("photo", 3, "'bob'", 30, "[0.0, 1.0]", "[0.0, 2.0]"),
        ("photo&old", 4, "'bob'", 40, "[-1.0, 0.0]", "NULL"),
        ("photo", 5, "NULL", 50, "NULL", "[0.0, 9.0]"),
        ("old", 6, "'ada'", 60, "[1.0, 0.0]", "[1.0, 0.0]"),
    ] {
        asked.writes(&format!(
            "INSERT (:{label} {{no: {no}, owner: {owner}, at: {at}, face: {face}, place: {place}}})"
        ));
    }
    asked.writes("MATCH (p:photo {no: 2}) SET p.about = 'x y'");
    asked.writes("MATCH (p:photo {no: 3}) SET p.about = 'y'");
    for (no, owner, says) in [
        (1, "'ada'", "'a b'"),
        (2, "'bob'", "'a a'"),
        (3, "'ada'", "'c'"),
        (4, "'ada'", "NULL"),
    ] {
        asked.writes(&format!(
            "INSERT (:note {{no: {no}, owner: {owner}, says: {says}}})"
        ));
    }
    for (note, photo) in [(1, 1), (1, 3), (1, 4), (2, 3), (2, 4), (3, 2)] {
        asked.writes(&format!(
            "MATCH (n:note {{no: {note}}}), (p:photo {{no: {photo}}}) INSERT (n)-[:shows]->(p)"
        ));
    }
    asked
}

/// What is given to each query.
fn given() -> BTreeMap<String, Value> {
    let bytes = [1.0_f32, 0.0].into_iter().flat_map(f32::to_le_bytes);
    let list = |owners: &[&str]| {
        let owners = owners.iter().map(|owner| Value::Text((*owner).to_owned()));
        Value::List(owners.collect())
    };
    [
        ("me", Value::Text("ada".to_owned())),
        ("like", Value::Bytes(bytes.collect())),
        ("both", list(&["bob", "ada"])),
        ("most", Value::Int64(2)),
        ("nothing", Value::Null),
    ]
    .map(|(name, value)| (name.to_owned(), value))
    .into()
}

/// What `text` comes to, however the graph is kept.
fn told(held: &Held, text: &str) -> String {
    let whole = held.gql(text, &given());
    let whole = whole.unwrap_or_else(|error| panic!("{text}: {error}"));
    let apart = held.spread(text, &given()).unwrap();
    let [whole, apart] = [whole, apart].map(|found| listed(found.rows()).join(" ; "));
    assert_eq!(whole, apart, "{text}");
    whole
}

/// Queries, what each comes to, and how often it asks an index for the nearest and
/// looks at all vertices of a label.
const FOUND: &[(&str, &str, [usize; 2])] = &[
    (
        "MATCH (p:photo) SEARCH p IN (VECTOR INDEX face FOR [1, 0] LIMIT 2) SCORE AS near \
         RETURN p.no, near ORDER BY near DESC",
        "1 | 1 ; 2 | 0.6000000238418579",
        [1, 0],
    ),
    (
        "MATCH (p:photo) SEARCH p IN (VECTOR INDEX face FOR $like LIMIT $most) DISTANCE AS far \
         RETURN p.no, far < 0.5 ORDER BY far",
        "1 | t ; 2 | t",
        [1, 0],
    ),
    (
        "MATCH (p) SEARCH p IN (VECTOR INDEX place FOR [1, 0.5] LIMIT 3) SCORE AS near \
         RETURN p.no, near ORDER BY near DESC",
        "2 | 5 ; 5 | 4.5 ; 1 | 1.5",
        [1, 0],
    ),
    // By how far they are apart, the score is 1 / (1 + d²).
    (
        "MATCH (p) SEARCH p IN (VECTOR INDEX lies FOR [1, 0] LIMIT 2) SCORE AS near \
         RETURN p.no, near ORDER BY near DESC, p.no",
        "1 | 0.5 ; 3 | 0.16666666666666666",
        [1, 0],
    ),
    (
        "MATCH (p) SEARCH p IN (VECTOR INDEX lies FOR [5, 3] LIMIT 1) DISTANCE AS far \
         RETURN p.no, far",
        "2 | 3",
        [1, 0],
    ),
    // A note says something else than the question, the more so the farther it is.
    (
        "MATCH (n:note) SEARCH n IN (VECTOR INDEX said FOR 'a' LIMIT 9) SCORE AS near \
         RETURN n.no, near ORDER BY near DESC",
        "2 | 0.5 ; 1 | 0 ; 3 | -0.5",
        [1, 0],
    ),
    // The index says by itself whose they are.
    (
        "MATCH (p:photo) SEARCH p IN (VECTOR INDEX face FOR [-1, 0] WHERE p.owner = $me LIMIT 1) \
         SCORE AS near RETURN p.no",
        "2",
        [1, 0],
    ),
    (
        "MATCH (p:photo) SEARCH p IN (VECTOR INDEX face FOR [-1, 0] \
         WHERE p.owner IN ['bob', 'eve'] AND 40 > p.at LIMIT 9) SCORE AS near RETURN p.no",
        "3",
        [1, 0],
    ),
    (
        "MATCH (p:photo) WHERE any(x IN $both WHERE p.owner = x) AND p.at >= 20 \
         SEARCH p IN (VECTOR INDEX face FOR [1, 0] LIMIT 2) SCORE AS near RETURN p.no \
         ORDER BY near DESC",
        "2 ; 3",
        [1, 0],
    ),
    (
        "MATCH (p:photo) SEARCH p IN (VECTOR INDEX face FOR [1, 0] WHERE p.owner = $nothing \
         LIMIT 2) SCORE AS near RETURN p.no",
        "",
        [1, 0],
    ),
    // What the index does not have beside the vector is looked up of all.
    (
        "MATCH (p:photo) SEARCH p IN (VECTOR INDEX face FOR [1, 0] WHERE p.no > 1 LIMIT 1) \
         SCORE AS near RETURN p.no",
        "2",
        [1, 1],
    ),
    (
        "MATCH (p:photo) SEARCH p IN (VECTOR INDEX face FOR [1, 0] WHERE p.at > 15.5 LIMIT 1) \
         SCORE AS near RETURN p.no",
        "2",
        [1, 1],
    ),
    (
        "MATCH (p:photo) SEARCH p IN (VECTOR INDEX face FOR [1, 0] WHERE p.no > 9 LIMIT 1) \
         SCORE AS near RETURN p.no",
        "",
        [0, 1],
    ),
    (
        "MATCH (p:photo&old) SEARCH p IN (VECTOR INDEX face FOR [1, 0] LIMIT 1) \
         SCORE AS near RETURN p.no",
        "4",
        [1, 1],
    ),
    (
        "MATCH (p:old) SEARCH p IN (VECTOR INDEX face FOR [1, 0] LIMIT 1) \
         SCORE AS near RETURN p.no",
        "4",
        [1, 1],
    ),
    // Of those that the rows have, each of which stays with all its rows.
    (
        "MATCH (n:note)-[:shows]->(p) SEARCH p IN (VECTOR INDEX face FOR [-1, 1.5] LIMIT 2) \
         SCORE AS near RETURN n.no, p.no ORDER BY near DESC, n.no, p.no",
        "1 | 3 ; 2 | 3 ; 1 | 4 ; 2 | 4",
        [1, 1],
    ),
    (
        "MATCH (n:note)-[:shows]->(p) SEARCH p IN (VECTOR INDEX face FOR [-1, 1] \
         WHERE n.owner = p.owner LIMIT 1) SCORE AS near RETURN n.no, p.no ORDER BY n.no",
        "1 | 1 ; 2 | 3 ; 3 | 2",
        [3, 1],
    ),
    (
        "MATCH (n:note {no: 1})-[:shows]->(p) SEARCH p IN (VECTOR INDEX face FOR [1, 0] LIMIT 2) \
         SCORE AS near FILTER p.no <> 1 RETURN p.no",
        "3",
        [1, 1],
    ),
    // What else a node goes with, and what goes with what is found.
    (
        "MATCH (q:photo {no: 3}) MATCH (p:photo) SEARCH p IN (VECTOR INDEX face FOR q.face \
         WHERE p.no <> q.no LIMIT 1) SCORE AS near RETURN p.no",
        "2",
        [1, 2],
    ),
    (
        "MATCH (q:photo) MATCH (p:photo) SEARCH p IN (VECTOR INDEX face FOR q.face LIMIT 1) \
         SCORE AS near RETURN q.no, p.no ORDER BY q.no",
        "1 | 1 ; 2 | 2 ; 3 | 3 ; 4 | 4",
        [4, 1],
    ),
    (
        "MATCH (q:note {no: 2}) MATCH (p:photo) SEARCH p IN (VECTOR INDEX face FOR [1, 0] \
         WHERE p.owner = q.owner LIMIT 1) SCORE AS near RETURN p.no",
        "3",
        [1, 1],
    ),
    (
        "MATCH (q:note), (p:photo) WHERE p.owner = q.owner AND q.no < 3 AND p.at > q.no \
         SEARCH p IN (VECTOR INDEX face FOR [1, 0] LIMIT 1) SCORE AS near RETURN q.no, p.no \
         ORDER BY q.no",
        "1 | 1 ; 2 | 3",
        [2, 1],
    ),
    (
        "MATCH (m:note)-[:shows]->(q), (p:photo), (n:note {no: 3}) \
         SEARCH p IN (VECTOR INDEX face FOR q.face WHERE p.no <> q.no LIMIT 1) SCORE AS near \
         RETURN m.no, q.no, p.no, n.no ORDER BY m.no, q.no",
        "1 | 1 | 2 | 3 ; 1 | 3 | 2 | 3 ; 1 | 4 | 3 | 3 ; 2 | 3 | 2 | 3 ; 2 | 4 | 3 | 3 ; \
         3 | 2 | 3 | 3",
        [4, 3],
    ),
    (
        "MATCH (p:photo) SEARCH p IN (VECTOR INDEX face FOR [0, -1] LIMIT 2) SCORE AS near \
         MATCH (n)-[:shows]->(p) RETURN p.no, count(n) AS notes ORDER BY p.no",
        "1 | 1 ; 4 | 2",
        [1, 0],
    ),
    (
        "MATCH (p:photo) SEARCH p IN (VECTOR INDEX face FOR [1, 0] LIMIT 3) SCORE AS near \
         RETURN count(*) AS many, max(near)",
        "3 | 1",
        [1, 0],
    ),
    (
        "MATCH (p:photo) SEARCH p IN (VECTOR INDEX face FOR $nothing LIMIT 3) SCORE AS near \
         RETURN p.no",
        "",
        [0, 0],
    ),
    (
        "MATCH (p:photo) SEARCH p IN (VECTOR INDEX face FOR [1, 0] LIMIT 0) SCORE AS near \
         RETURN p.no",
        "",
        [0, 0],
    ),
    // One search among what another found.
    (
        "MATCH (p:photo) SEARCH p IN (VECTOR INDEX face FOR [1, 0] LIMIT 3) SCORE AS near \
         SEARCH p IN (VECTOR INDEX place FOR [0, 1] LIMIT 1) SCORE AS close RETURN p.no, close",
        "3 | 2",
        [2, 0],
    ),
    // What is near and what has the words, each as far as it is the best.
    (
        "MATCH (n:note) SEARCH n IN (VECTOR INDEX said FOR 'a', TEXT INDEX texts FOR 'b' \
         LIMIT 9) SCORE AS s RETURN n.no, s ORDER BY s DESC",
        "1 | 0.7 ; 2 | 0.6 ; 3 | 0",
        [1, 0],
    ),
    // More than are wanted are put together, as the best of both may be the best of neither.
    (
        "MATCH (n:note) SEARCH n IN (VECTOR INDEX said FOR 'a', TEXT INDEX texts FOR 'b' \
         LIMIT 1) SCORE AS s RETURN n.no, s",
        "1 | 0.7",
        [1, 0],
    ),
    (
        "MATCH (n:note) SEARCH n IN (VECTOR INDEX said FOR 'a' WEIGHT 1, \
         TEXT INDEX texts FOR 'b' WEIGHT 0 LIMIT 1) SCORE AS s RETURN n.no, s",
        "2 | 1",
        [1, 0],
    ),
    (
        "MATCH (n:note) SEARCH n IN (VECTOR INDEX said FOR 'a' WEIGHT 61, \
         TEXT INDEX texts FOR 'b' WEIGHT 122 FUSE BY RANK LIMIT 2) SCORE AS s \
         RETURN n.no, s > 2.9 ORDER BY s DESC",
        "1 | t ; 2 | f",
        [1, 0],
    ),
    (
        "MATCH (n:note) WHERE n.owner = 'ada' SEARCH n IN (VECTOR INDEX said FOR 'a', \
         TEXT INDEX texts FOR 'c' FUSE BY SCORE LIMIT 9) SCORE AS s \
         RETURN n.no, s ORDER BY s DESC",
        "1 | 0.6 ; 3 | 0.4",
        [1, 0],
    ),
    (
        "MATCH (q:note) MATCH (n:note) SEARCH n IN (VECTOR INDEX said FOR 'a', \
         TEXT INDEX texts FOR q.says LIMIT 1) SCORE AS s RETURN q.no, n.no ORDER BY q.no",
        "1 | 2 ; 2 | 2 ; 3 | 2",
        [3, 1],
    ),
    // The best are ranked again by what they answer.
    (
        "MATCH (n:note) SEARCH n IN (VECTOR INDEX said FOR 'a' LIMIT 2) \
         RERANK FOR 'c' ON n.says WEIGHT 1 SCORE AS s RETURN n.no, s ORDER BY s DESC",
        "3 | 1 ; 2 | 0",
        [1, 0],
    ),
    (
        "MATCH (n:note) SEARCH n IN (VECTOR INDEX said FOR 'a', TEXT INDEX texts FOR 'b' \
         LIMIT 9) RERANK FOR 'a' ON n.says SCORE AS s RETURN n.no, s > 0.9 ORDER BY s DESC",
        "2 | t ; 1 | f ; 3 | f",
        [1, 0],
    ),
    // Those that have no text there are as near as before.
    (
        "MATCH (p:photo) SEARCH p IN (VECTOR INDEX face FOR [1, 0] LIMIT 9) \
         RERANK FOR 'x' ON p.about WEIGHT 1 SCORE AS s RETURN p.no, s ORDER BY s DESC, p.no",
        "1 | 1 ; 2 | 1 ; 3 | 0 ; 4 | 0",
        [1, 0],
    ),
    (
        "MATCH (n:note) SEARCH n IN (VECTOR INDEX said FOR 'a' LIMIT 2) \
         RERANK FOR $nothing ON n.says SCORE AS s RETURN n.no",
        "",
        [0, 0],
    ),
    (
        "MATCH (n:note) SEARCH n IN (VECTOR INDEX said FOR 'a', TEXT INDEX texts FOR $nothing \
         LIMIT 2) SCORE AS s RETURN n.no",
        "",
        [0, 0],
    ),
];

//= docs/queries.md#what-is-nearest-to-something
//# The 10 above are the nearest 10 of those with that owner.
//= docs/queries.md#by-words-as-well
//# A node is found by either.
#[test]
fn a_query_finds_what_is_nearest_to_something() {
    let asked = kept();
    let mut wrong = Vec::new();
    for (text, wanted, looks) in FOUND {
        let counts = || [asked.held().best(), asked.held().scans()];
        let before = counts();
        let found = asked.held().gql(text, &given());
        let found = found.unwrap_or_else(|error| panic!("{text}: {error}"));
        let after = counts();
        let looked = [0, 1].map(|at| after[at] - before[at]);
        let found = listed(found.rows()).join(" ; ");
        if (found.as_str(), looked) != (*wanted, *looks) {
            wrong.push(format!(
                "{text}\n  {found} {looked:?}, not {wanted} {looks:?}"
            ));
        }
        assert_eq!(told(asked.held(), text), found, "{text}");
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn what_cannot_be_searched_for_is_refused() {
    let mut asked = kept();
    let search = |index: &str, with: &str| {
        format!("MATCH (p:photo) SEARCH p IN ({index} LIMIT 1) {with} AS near RETURN p.no")
    };
    let of_notes = |more: &str, with: &str| {
        format!(
            "MATCH (n:note) SEARCH n IN (VECTOR INDEX said FOR 'a'{more} LIMIT 1) {with} \
             AS near RETURN n.no"
        )
    };
    let texts = |more: &str| of_notes(&format!(", TEXT INDEX texts FOR {more}"), "SCORE");
    let again = |more: &str| of_notes("", &format!("RERANK FOR {more} SCORE"));
    for (text, why) in [
        (
            search("VECTOR INDEX none FOR [1, 0]", "SCORE"),
            "no vector index none",
        ),
        (
            search("VECTOR INDEX words FOR 'a'", "SCORE"),
            "no vector index words",
        ),
        (
            search("VECTOR INDEX face FOR [1, 0, 0]", "SCORE"),
            "a vector of 2 numbers",
        ),
        (
            search("VECTOR INDEX face FOR [0, 0]", "SCORE"),
            "a vector of 2 numbers",
        ),
        (
            search("VECTOR INDEX face FOR 'a'", "SCORE"),
            "a vector of 2 numbers",
        ),
        (search("VECTOR INDEX said FOR 1", "SCORE"), "a text"),
        (
            search("VECTOR INDEX place FOR [1, 0]", "DISTANCE"),
            "DISTANCE",
        ),
        (
            search("VECTOR INDEX face FOR p.face", "SCORE"),
            "themselves",
        ),
        (
            search("VECTOR INDEX texts FOR 'a'", "SCORE"),
            "no vector index texts",
        ),
        (
            of_notes(", TEXT INDEX words FOR 'a'", "SCORE"),
            "no text index words",
        ),
        (
            of_notes(", TEXT INDEX said FOR 'a'", "SCORE"),
            "no text index said",
        ),
        (
            of_notes(", TEXT INDEX captions FOR 'a'", "SCORE"),
            "another label",
        ),
        (
            of_notes(", TEXT INDEX texts FOR 'a'", "DISTANCE"),
            "DISTANCE beside a TEXT INDEX",
        ),
        (texts("1"), "a text of the words"),
        (texts("n.says"), "themselves"),
        (texts("'a' WEIGHT -1"), "WEIGHT wants"),
        (texts("'a' WEIGHT 'much'"), "WEIGHT wants"),
        (again("1 ON n.says"), "a text"),
        (again("'a' ON n.says WEIGHT 1.5"), "from 0 to 1"),
        (again("'a' ON n.owner"), "RERANK ON owner"),
        (again("n.says ON n.says"), "themselves"),
        (
            of_notes("", "RERANK FOR 'a' ON n.says DISTANCE"),
            "DISTANCE beside RERANK",
        ),
    ] {
        asked.gql_fails(&text, why);
    }
    let many = "MATCH (p:photo) SEARCH p IN (VECTOR INDEX face FOR [1, 0] LIMIT -1) \
                SCORE AS near RETURN p.no";
    asked.gql_fails(many, "LIMIT must not be negative");
    asked.held_mut().unbuild("face");
    let text = search("VECTOR INDEX face FOR [1, 0]", "SCORE");
    asked.gql_fails(&text, "still being built");
    asked.held_mut().unbuild("texts");
    asked.gql_fails(&texts("'a'"), "still being built");
}

#[test]
fn what_cannot_be_gone_on_to_is_refused() {
    let mut asked = kept();
    let expand = |more: &str| {
        format!(
            "MATCH (n:note) SEARCH n IN (VECTOR INDEX said FOR 'a' LIMIT 1) \
             EXPAND TO (p:photo) {more} SCORE AS s RETURN p.no"
        )
    };
    for (text, why) in [
        (
            "MATCH (n:note) SEARCH n IN (VECTOR INDEX said FOR 'a' LIMIT 1) \
             EXPAND TO (p:photo) LIMIT 3 DISTANCE AS s RETURN p.no"
                .to_owned(),
            "DISTANCE beside EXPAND TO",
        ),
        (
            "MATCH (n:note)-[:shows]->(q) SEARCH n IN (VECTOR INDEX said FOR 'a' LIMIT 1) \
             EXPAND TO (p:photo) LIMIT 3 SCORE AS s RETURN p.no"
                .to_owned(),
            "EXPAND TO of nodes",
        ),
        (
            expand("LIMIT 3 WEIGHTS {pagerank: -1}"),
            "WEIGHTS of EXPAND TO",
        ),
        (
            expand("LIMIT 3 WEIGHTS {pagerank: 'a'}"),
            "WEIGHTS of EXPAND TO",
        ),
        (expand("LIMIT 3 WEIGHTS {rank: 1}"), "WEIGHTS of EXPAND TO"),
        (expand("LIMIT 3 WEIGHTS 1"), "WEIGHTS of EXPAND TO"),
        (expand("LIMIT -1"), "LIMIT must not be negative"),
    ] {
        asked.gql_fails(&text, why);
    }
}

#[test]
fn a_plan_says_which_index_finds_the_nearest() {
    let asked = kept();
    for (text, wanted) in [
        (
            "MATCH (p:photo) SEARCH p IN (VECTOR INDEX face FOR [1, 0] WHERE p.owner = 'ada' \
             LIMIT 2) SCORE AS near RETURN p.no, near ORDER BY near DESC",
            "Sort\n  Sort Key: similarity(photo.face, ARRAY[1, 0]) DESC\n  \
             ->  Vector Scan using face on photo\n        \
             Index Cond: (photo.owner = 'ada')\n        \
             Order By: similarity(photo.face, ARRAY[1, 0]) DESC\n        Nearest: 2",
        ),
        (
            "MATCH (n:note) SEARCH n IN (VECTOR INDEX said FOR 'a' WHERE n.no > 1 LIMIT 2) \
             DISTANCE AS far RETURN n.no",
            "Vector Scan using said\n  Order By: (1 - similarity(note.says, 'a')) ASC\n  \
             Nearest: 2\n  ->  Seq Scan on note\n        Filter: (note.no > 1)",
        ),
        (
            "MATCH (n:note)-[:shows]->(p) SEARCH p IN (VECTOR INDEX face FOR n.face LIMIT 2) \
             SCORE AS near RETURN p.no",
            "Vector Scan using face\n  Order By: similarity(shows.to.face, note.face) DESC\n  \
             Nearest: 2\n  ->  Nested Loop\n        ->  Seq Scan on note\n        \
             ->  Edge Scan on shows\n              Direction: Forward\n              \
             Beside: note",
        ),
        (
            "MATCH (q:photo) MATCH (p:photo) SEARCH p IN (VECTOR INDEX face FOR q.face LIMIT 1) \
             SCORE AS near RETURN q.no, p.no",
            "Nested Loop\n  ->  Seq Scan on photo\n  \
             ->  Vector Scan using face on photo photo_1\n        \
             Order By: similarity(photo_1.face, photo.face) DESC\n        Nearest: 1",
        ),
        (
            "MATCH (n:note) SEARCH n IN (VECTOR INDEX said FOR 'a' WEIGHT 2, \
             TEXT INDEX texts FOR 'b' WEIGHT 1 FUSE BY RANK LIMIT 2) \
             RERANK FOR 'c' ON n.says WEIGHT 0.3 SCORE AS s RETURN n.no",
            "Vector Scan using said on note\n  \
             Order By: reranked(fused(similarity(note.says, 'a'), \
             text_score(note.says, 'b')), note.says, 'c') DESC\n  Nearest: 2\n  \
             Text Index: texts\n  Fused By: RANK\n  Vector Weight: 2\n  Text Weight: 1\n  \
             Rerank Index: said\n  Rerank Weight: 0.3",
        ),
        (
            "MATCH (n:note) SEARCH n IN (VECTOR INDEX said FOR 'a' LIMIT 2) \
             EXPAND TO (p:photo) HOPS 2 LIMIT 3 WEIGHTS {adjacent: 0.5} SCORE AS s \
             RETURN p.no, s ORDER BY s DESC",
            "Sort\n  Sort Key: linked(similarity(note.says, 'a')) DESC\n  \
             ->  Link Expansion on photo\n        Limit: 3\n        Hops: 2\n        \
             Weights: ROW(0.5)\n        ->  Vector Scan using said on note\n              \
             Order By: similarity(note.says, 'a') DESC\n              Nearest: 2",
        ),
    ] {
        let told = asked.explained_as(&Text::gql(text), &BTreeMap::new());
        assert_eq!(told, wanted, "{text}");
    }
}

/// Each query for what is linked to what it finds, and what it comes to.
const LINKED: [(&str, &str); 9] = [
    // Both of the notes show 3 and 4, and one of them shows 1.
    (
        "MATCH (n:note) SEARCH n IN (VECTOR INDEX said FOR 'a' LIMIT 2) \
         EXPAND TO (p:photo) LIMIT 9 SCORE AS s RETURN p.no ORDER BY s DESC, p.no",
        "3 ; 4 ; 1",
    ),
    (
        "MATCH (n:note) SEARCH n IN (VECTOR INDEX said FOR 'a' LIMIT 1) \
         EXPAND TO (p:photo) HOPS 1 LIMIT 9 SCORE AS s RETURN p.no, s ORDER BY p.no",
        "3 | 1.3 ; 4 | 1.3",
    ),
    (
        "MATCH (n:note) SEARCH n IN (VECTOR INDEX said FOR 'a' LIMIT 1) \
         EXPAND TO (m:note) HOPS 2 LIMIT 9 SCORE AS s RETURN m.no ORDER BY s DESC, m.no",
        "2 ; 1",
    ),
    (
        "MATCH (n:note) SEARCH n IN (VECTOR INDEX said FOR 'a' LIMIT 1) \
         EXPAND TO (m:note) HOPS 1 LIMIT 9 WEIGHTS {pagerank: 0, adjacent: 0} SCORE AS s \
         RETURN m.no, s ORDER BY m.no",
        "2 | 1",
    ),
    (
        "MATCH (n:note) SEARCH n IN (VECTOR INDEX said FOR 'a' LIMIT 2) \
         EXPAND TO (p:photo) LIMIT 1 SCORE AS s RETURN p.no",
        "3",
    ),
    (
        "MATCH (n:note) SEARCH n IN (VECTOR INDEX said FOR 'a' LIMIT 2) \
         EXPAND TO (p:photo) LIMIT 0 SCORE AS s RETURN p.no",
        "",
    ),
    (
        "MATCH (n:note) SEARCH n IN (VECTOR INDEX said FOR 'a' LIMIT 2) \
         EXPAND TO (p:nothing) LIMIT 9 SCORE AS s RETURN p.no",
        "",
    ),
    // Once for each photo, whose text is looked for.
    (
        "MATCH (q:photo) MATCH (n:note) \
         SEARCH n IN (VECTOR INDEX said FOR q.about WHERE n.owner = 'ada' LIMIT 1) \
         EXPAND TO (p:photo) HOPS 1 LIMIT 9 SCORE AS s RETURN q.no, p.no ORDER BY q.no, p.no",
        "2 | 1 ; 2 | 3 ; 2 | 4 ; 3 | 1 ; 3 | 3 ; 3 | 4",
    ),
    (
        "MATCH (n:note) SEARCH n IN (VECTOR INDEX said FOR $nothing LIMIT 2) \
         EXPAND TO (p:photo) LIMIT 9 SCORE AS s RETURN p.no",
        "",
    ),
];

#[test]
fn a_search_goes_on_to_what_is_linked_to_what_it_finds() {
    let asked = kept();
    let mut wrong = Vec::new();
    for (text, wanted) in LINKED {
        let found = asked.held().gql(text, &given());
        let found = found.unwrap_or_else(|error| panic!("{text}: {error}"));
        let found = listed(found.rows()).join(" ; ");
        if found != wanted {
            wrong.push(format!("{text}\n  {found}, not {wanted}"));
        }
        assert_eq!(told(asked.held(), text), found, "{text}");
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn what_is_linked_is_by_the_edges_that_a_transaction_has() {
    let mut asked = kept();
    asked.writes("MATCH (n:note {no: 2}), (p:photo {no: 5}) INSERT (p)-[:of]->(n)");
    let linked = "MATCH (n:note) SEARCH n IN (VECTOR INDEX said FOR 'a' LIMIT 1) \
                  EXPAND TO (p:photo) HOPS 1 LIMIT 9 SCORE AS s RETURN p.no ORDER BY p.no";
    let told = asked.held_mut().edits(&[
        linked,
        "MATCH (:note {no: 2})<-[e:of]-(:photo {no: 5}) DELETE e",
        linked,
        "MATCH (n:note {no: 2}), (p:photo {no: 1}) INSERT (n)-[:shows]->(p), (p)-[:of]->(n)",
        linked,
        "MATCH (n:note {no: 2})-[e:shows]->(p:photo {no: 3}) DELETE e",
        linked,
        "MATCH (n:note {no: 2}) INSERT (n)<-[:of]-(:photo {no: 7})",
        linked,
        "MATCH (p:photo {no: 4}) DETACH DELETE p",
        linked,
        "MATCH (p:photo {no: 1}) REMOVE p:photo",
        linked,
    ]);
    let told = told.unwrap();
    let told = told.iter().map(|answer| listed(answer.rows()).join(" "));
    let told: Vec<_> = told.filter(|told| !told.is_empty()).collect();
    assert_eq!(told, ["3 4 5", "3 4", "1 3 4", "1 4", "1 4 7", "1 7", "7"]);
}

#[test]
fn links_are_read_together() {
    let asked = kept();
    let spreads = |more: &str| {
        let text = format!(
            "MATCH (n:note) SEARCH n IN (VECTOR INDEX said FOR 'a' LIMIT 3) {more} \
             SCORE AS s RETURN s"
        );
        let before = asked.held().spreads();
        let found = asked.held().gql(&text, &BTreeMap::new()).unwrap();
        assert!(!found.rows().is_empty(), "{text}");
        asked.held().spreads() - before
    };
    let [alone, near, far] = [
        "",
        "EXPAND TO (p:photo) HOPS 1 LIMIT 9",
        "EXPAND TO (p:photo) LIMIT 9",
    ]
    .map(spreads);
    // Those of all that was found at once, then of all that they lead to.
    assert_eq!([alone, near], [0, 1]);
    assert!((2..=5).contains(&far), "{far}");
}

#[test]
fn a_query_of_tables_searches_a_graph_too() {
    let asked = kept();
    let ranked = |search: &str, rest: &str| {
        format!(
            "SELECT no FROM GRAPH_TABLE (MATCH (p:photo) SEARCH p IN ({search}) SCORE AS near \
             COLUMNS (p.no AS no, p.owner AS owner, near AS near)) AS t {rest}"
        )
    };
    let face = "VECTOR INDEX face FOR [1.0, 0.0]";
    for (text, wanted) in [
        (
            ranked(&format!("{face} LIMIT 2"), "ORDER BY near DESC"),
            "1 | 2",
        ),
        (
            ranked(
                &format!("{face} WHERE p.owner = 'bob' LIMIT 2"),
                "ORDER BY near DESC",
            ),
            "3 | 4",
        ),
        (
            ranked(
                &format!("{face} LIMIT 4"),
                "WHERE owner = 'bob' ORDER BY near",
            ),
            "4 | 3",
        ),
        (
            ranked(
                "VECTOR INDEX shown FOR 'y', TEXT INDEX captions FOR 'x' WEIGHT 1 LIMIT 1",
                "",
            ),
            "2",
        ),
    ] {
        assert_eq!(listed(&asked.sql(&text)).join(" | "), wanted, "{text}");
    }
}
