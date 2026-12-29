//! Texts go with words as if there were none but those that are seen: neither
//! which are found nor how well tells of another.

use std::collections::BTreeMap;

use oleaph_gql::{Permit, Text};
use proptest::prelude::*;
use proptest::sample::subsequence;

use super::provided::granted;
use super::{edges, gql, read_all};
use crate::graph::Held;
use crate::graph::asked::{Asked, listed};

/// What the index of the notes may keep besides, so that it says by itself whose
/// they are.
const INCLUDING: &str = "INCLUDE (owner)";

/// Notes of two people, and one of nobody, where their index is as `including`
/// says.
fn notes(including: &str) -> Asked {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE note (id INTEGER PRIMARY KEY, owner TEXT, says TEXT)");
    asked.does(&format!(
        "CREATE INDEX of_notes ON note USING bm25 (says) {including}"
    ));
    for (id, owner, says) in [
        (1, "'ada'", "'a b'"),
        (2, "'ada'", "'b'"),
        (3, "'bob'", "'a a a'"),
        (4, "'bob'", "NULL"),
        (5, "'bob'", "'b b c'"),
        (6, "NULL", "'a a'"),
    ] {
        asked.writes(&format!(
            "INSERT (:note {{id: {id}, owner: {owner}, says: {says}}})"
        ));
    }
    asked.writes("MATCH (x:note {id: 1}), (y:note {id: 3}) INSERT (x)-[:to]->(y)");
    asked
}

const ALL: &str = "MATCH ON NODES note";
const OWN: &str = "MATCH ON NODES note FOR (n:note) WHERE n.owner = MSG_CALLER()";
const ID: &str = "READ ON NODES note {id}";
const SAYS: &str = "READ ON NODES note {says}";
const SAYS_OWN: &str = "READ ON NODES note {says} FOR (n:note) WHERE n.owner = MSG_CALLER()";

/// What `text` comes to for whoever has `permits`.
fn told(held: &Held, permits: &[Permit], text: &str) -> String {
    listed(&gql(held, permits, text)).join(" ; ")
}

/// How many texts there are, to whom the score of each says so.
const HOW_MANY: &str = "MATCH (n:note) RETURN n.id, text_score(n.says, '*') ORDER BY n.id";
/// The best for a word.
const BEST: &str = "MATCH (n:note) RETURN n.id, text_score(n.says, 'a') AS fit \
                    ORDER BY fit DESC, n.id LIMIT 2";
/// All that have a word.
const HAVING: &str = "MATCH (n:note) WHERE text_score(n.says, 'b *') > 0 RETURN n.id ORDER BY n.id";

#[test]
fn a_text_is_scored_as_if_there_were_none_but_those_seen() {
    let [plain, including] = ["", INCLUDING].map(notes);
    for (said, who, wanted) in [
        (
            [ALL, ID, SAYS],
            "ada",
            [
                "1 | 5 ; 2 | 5 ; 3 | 5 ; 4 | 0 ; 5 | 5 ; 6 | 5",
                "3 | 3 ; 6 | 2",
                "1 ; 2 ; 3 ; 5 ; 6",
            ],
        ),
        (
            [OWN, ID, SAYS],
            "ada",
            ["1 | 2 ; 2 | 2", "1 | 1 ; 2 | 0", "1 ; 2"],
        ),
        (
            [OWN, ID, SAYS],
            "bob",
            ["3 | 2 ; 4 | 0 ; 5 | 2", "3 | 3 ; 4 | 0", "3 ; 5"],
        ),
        ([OWN, ID, SAYS], "cyd", ["", "", ""]),
        // Each is seen, but not what it says.
        (
            [ALL, ID, SAYS_OWN],
            "ada",
            [
                "1 | 2 ; 2 | 2 ; 3 | 0 ; 4 | 0 ; 5 | 0 ; 6 | 0",
                "1 | 1 ; 2 | 0",
                "1 ; 2",
            ],
        ),
    ] {
        let permits = granted(&said, Some(who));
        for (text, answer) in [HOW_MANY, BEST, HAVING].into_iter().zip(wanted) {
            for asked in [&plain, &including] {
                let told = told(asked.held(), &permits, text);
                assert_eq!(told, answer, "{who} {said:?}: {text}");
            }
        }
    }
    assert_eq!(
        plain.held().told_apart(),
        0,
        "it does not know whose they are"
    );
    let by_itself = including.held().told_apart();
    assert!(by_itself > 0, "it does");
    let _all = told(including.held(), &granted(&[ALL, ID, SAYS], None), BEST);
    let still = including.held().told_apart();
    assert_eq!(still, by_itself, "there is nothing to tell apart");
}

#[test]
fn an_index_that_heard_of_more_is_asked_again() {
    let mut newer = notes(INCLUDING);
    newer.writes("MATCH (n:note {id: 3}) SET n.owner = 'ada'");
    let ahead = notes(INCLUDING).with(|held| held.with_indexes_of(newer.held()));
    let now = notes(INCLUDING);
    let times = |asked: &Asked, said: &[&str]| {
        let before = asked.held().best();
        let permits = granted(said, Some("ada"));
        assert_eq!(told(asked.held(), &permits, BEST), "1 | 1 ; 2 | 0");
        asked.held().best() - before
    };
    // Each query is run in two ways.
    for said in [[OWN, ID, SAYS], [ALL, ID, SAYS_OWN]] {
        assert_eq!([times(&now, &said), times(&ahead, &said)], [2, 4]);
    }
}

/// What a label or a property comes to that nobody ever wrote.
#[test]
fn nothing_tells_of_an_index_of_what_is_never_read() {
    let asked = notes("");
    let none = BTreeMap::new();
    for said in [&[ALL, ID][..], &[ID, SAYS]] {
        let allowed = granted(said, None).into_iter().collect();
        let answer = asked.held().seen(&allowed, &Text::gql(HOW_MANY), &none);
        let failed = answer.unwrap_err().to_string();
        assert!(failed.contains("has no index of its words"), "{failed}");
    }
    let other = [read_all(edges("to"))];
    let other = other.into_iter().collect();
    let answer = |text: &str| asked.held().seen(&other, &Text::gql(text), &none);
    let hidden = answer(HOW_MANY).unwrap_err().to_string();
    let never = answer(&HOW_MANY.replace(":note", ":never"));
    assert_eq!(hidden, never.unwrap_err().to_string());
}

/// Permits of which each lets one see some notes, or read some of them.
const SOME: [&str; 12] = [
    OWN,
    SAYS_OWN,
    SAYS,
    "MATCH ON NODES note FOR (n:note) WHERE n.rank >= 2",
    "MATCH ON NODES note FOR (n:note) WHERE n.open = TRUE AND n.rank < 3",
    "MATCH ON NODES note FOR (n:note) WHERE n.open <> TRUE",
    "MATCH ON NODES pinned",
    "READ ON NODES pinned {says}",
    "READ ON NODES pinned {says} FOR (n:pinned) WHERE n.rank = 2",
    "MATCH ON NODES note FOR (n:note) WHERE n.rank <> 2",
    "MATCH ON NODES note FOR (n:note) WHERE n.id = 3",
    "MATCH ON NODES note FOR (n:note) WHERE EXISTS { (n)-[:to]->(m:note) WHERE m.id = 3 }",
];

/// Notes that have more to tell them by.
fn ranked(including: &str) -> Asked {
    let mut asked = Asked::default();
    asked.does(
        "CREATE TABLE note (id INTEGER PRIMARY KEY, owner TEXT, rank NUMERIC, open BOOLEAN, says TEXT)",
    );
    asked.does(&format!(
        "CREATE INDEX of_notes ON note USING bm25 (says) {including}"
    ));
    for (id, labels, more) in [
        (1, "note", "owner: 'ada', rank: 1, open: TRUE"),
        (2, "note&pinned", "owner: 'ada', rank: 2, open: FALSE"),
        (3, "note&pinned", "owner: 'bob', rank: 3, open: TRUE"),
        (4, "note", "rank: 2.5"),
        (5, "note", "owner: 'bob', open: FALSE"),
        (6, "note", "owner: 'cyd', rank: 9, open: TRUE"),
    ] {
        asked.writes(&format!(
            "INSERT (:{labels} {{id: {id}, {more}, says: 'a a b'}})"
        ));
    }
    asked.writes("MATCH (x:note {id: 1}), (y:note {id: 3}) INSERT (x)-[:to]->(y)");
    // What an index keeps changes with these.
    asked.writes("MATCH (n:note {id: 5}) SET n:pinned");
    asked.writes("MATCH (n:note {id: 3}) REMOVE n:pinned");
    asked.writes("MATCH (n:note {id: 6}) SET n.owner = 'ada', n.rank = 2");
    asked.writes("MATCH (n:note {id: 4}) REMOVE n.rank");
    asked
}

#[test]
fn an_index_tells_apart_what_a_look_at_the_graph_does() {
    let plain = ranked("");
    let including = ranked("INCLUDE (owner, rank, open)");
    let both = |said: &[&str], text: &str| {
        let permits = granted(said, Some("ada"));
        [&plain, &including].map(|asked| {
            let allowed = permits.iter().cloned().collect();
            let held = asked.held();
            let before = held.best();
            let answer = held.seen(&allowed, &Text::gql(text), &BTreeMap::new());
            let answer = answer.map(|answer| listed(answer.rows()));
            // One that says too much is asked again.
            (answer.map_err(|why| why.to_string()), held.best() - before)
        })
    };
    let pinned = ["MATCH ON NODES pinned", "READ ON NODES pinned {says}"];
    for said in [
        ["MATCH ON NODES *", ID, SAYS_OWN].to_vec(),
        ["MATCH ON NODES *", ID, SAYS_OWN, pinned[1]].to_vec(),
        [ALL, ID, SAYS_OWN, pinned[0], pinned[1]].to_vec(),
    ] {
        let before = including.held().told_apart();
        for text in [HOW_MANY, BEST, HAVING] {
            let [one, other] = both(&said, text);
            assert_eq!(one, other, "{said:?}: {text}");
        }
        let by_itself = including.held().told_apart() - before;
        assert!(by_itself > 0, "{said:?}");
    }
    let config = ProptestConfig::with_cases(64);
    let some = subsequence(SOME.to_vec(), 1..4);
    proptest!(config, |(some in some)| {
        let said: Vec<_> = some.into_iter().chain([ID]).collect();
        for text in [HOW_MANY, BEST, HAVING] {
            let [one, other] = both(&said, text);
            prop_assert_eq!(one, other, "{:?}: {}", said, text);
        }
    });
    assert!(including.held().told_apart() > 0, "it does by itself");
}
