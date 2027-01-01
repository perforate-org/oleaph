//! What is nearest to something is told of what is seen alone, whoever says which
//! that is: the index by itself, or a look at the graph.

use std::collections::BTreeMap;

use oleaph_gql::Text;
use proptest::prelude::*;
use proptest::sample::{select, subsequence};

use super::gql;
use super::provided::granted;
use crate::graph::asked::{Asked, listed};

/// Photos of which each has another vector, where their index keeps what is
/// `beside` each of these.
fn photos(beside: &str) -> Asked {
    let mut asked = Asked::default();
    asked.indexes(&format!(
        "CREATE VECTOR INDEX face FOR (p:photo) ON (p.face) {beside} \
         OPTIONS {{dimensions: 2, similarity: 'dot'}}"
    ));
    // It keeps less than the other may.
    asked.indexes("CREATE TEXT INDEX words FOR (p:photo) ON (p.says)");
    asked.indexes(&format!(
        "CREATE VECTOR INDEX said FOR (p:photo) ON (p.says) {beside}"
    ));
    for (id, labels, more) in [
        (1, "photo", "owner: 'ada', rank: 1, open: TRUE"),
        (2, "photo&pinned", "owner: 'ada', rank: 2, open: FALSE"),
        (3, "photo&pinned", "owner: 'bob', rank: 3, open: TRUE"),
        (4, "photo", "rank: 2"),
        (5, "photo", "owner: 'bob', open: FALSE"),
        (6, "photo", "owner: 'cyd', rank: 9, open: TRUE"),
    ] {
        let says = ["sea", "sea sun", "sun sun sea", "sky"][id % 4];
        let face = format!("[{}.0, {}.0]", id % 4 + id, 7 - id);
        asked.writes(&format!(
            "INSERT (:{labels} {{id: {id}, {more}, face: {face}, says: '{says}'}})"
        ));
    }
    asked.writes("MATCH (p:photo {id: 5}) SET p:pinned");
    asked.writes("MATCH (p:photo {id: 6}) SET p.owner = 'ada', p.rank = 2");
    asked
}

const ALL: &str = "MATCH ON NODES photo";
const OWN: &str = "MATCH ON NODES photo FOR (p:photo) WHERE p.owner = MSG_CALLER()";
const READ: &str = "READ ON NODES photo {id, face, owner, rank, open, says}";
const FACE_OWN: &str = "READ ON NODES photo {face} FOR (p:photo) WHERE p.owner = MSG_CALLER()";

/// Permits of which each lets one see some photos, or read some of them.
const SOME: [&str; 11] = [
    ALL,
    OWN,
    READ,
    FACE_OWN,
    "READ ON NODES photo {id, face, rank}",
    "READ ON NODES photo {owner} FOR (p:photo) WHERE p.rank >= 2",
    "READ ON NODES photo {rank, open} FOR (p:photo) WHERE p.owner = MSG_CALLER()",
    "MATCH ON NODES pinned",
    "READ ON NODES pinned {owner, face}",
    "READ ON NODES photo {says}",
    "READ ON NODES photo {says} FOR (p:photo) WHERE p.rank < 3",
];

/// What a search asks of the photos that it is among.
const WHERE: [&str; 6] = [
    "",
    "WHERE p.owner = 'ada'",
    "WHERE p.owner IN ['bob', 'cyd']",
    "WHERE p.rank >= 2",
    "WHERE p.rank < 3 AND p.open = TRUE",
    "WHERE p.owner = 'bob' OR p.rank = 1",
];

/// What a search looks for beside what is near.
const BESIDE: [(&str, &str); 4] = [
    ("", ""),
    (", TEXT INDEX words FOR '* sun'", ""),
    ("", "RERANK FOR 'sun' ON p.says"),
    (
        ", TEXT INDEX words FOR 'sea *' FUSE BY RANK",
        "RERANK FOR 'sun' ON p.says",
    ),
];

/// [`search`] for what is `beside` too.
fn search_beside((text, again): (&str, &str), whose: &str, most: usize) -> String {
    format!(
        "MATCH (p:photo) SEARCH p IN (VECTOR INDEX face FOR [1, 0.5]{text} {whose} LIMIT {most}) \
         {again} SCORE AS near RETURN p.id, near ORDER BY near DESC, p.id"
    )
}

fn search(whose: &str, most: usize) -> String {
    search_beside(("", ""), whose, most)
}

//= docs/queries.md#what-is-nearest-to-something
//# Someone finds the nearest of the nodes they see, and as many as if there
//# were no others.
#[test]
fn the_nearest_are_of_those_seen() {
    let [plain, keeping] = ["", "WITH [p.owner, p.rank, p.open]"].map(photos);
    for (said, whose, wanted) in [
        (&[ALL, READ][..], "", "6 | 8.5 ; 3 | 8"),
        (&[OWN, READ], "", "6 | 8.5 ; 2 | 6.5"),
        (&[ALL, READ], "WHERE p.owner = 'bob'", "3 | 8 ; 5 | 7"),
        (&[OWN, READ], "WHERE p.owner = 'bob'", ""),
        // Nobody is told whose those are of which that is hidden.
        (
            &[ALL, "READ ON NODES photo {id, face}"],
            "WHERE p.owner = 'bob'",
            "",
        ),
    ] {
        let permits = granted(said, Some("ada"));
        for asked in [&plain, &keeping] {
            let found = listed(&gql(asked.held(), &permits, &search(whose, 2)));
            assert_eq!(found.join(" ; "), wanted, "{said:?} {whose}");
        }
    }
    assert_eq!(plain.held().told_apart(), 0, "it does not know whose");
    assert!(keeping.held().told_apart() > 0, "it does");
}

#[test]
fn what_is_linked_is_by_what_is_seen_alone() {
    let mut asked = photos("");
    for (from, to) in [(6, 5), (6, 4), (5, 2), (4, 1)] {
        asked.writes(&format!(
            "MATCH (p:photo {{id: {from}}}), (q:photo {{id: {to}}}) INSERT (p)-[:like]->(q)"
        ));
    }
    let text = "MATCH (p:photo) SEARCH p IN (VECTOR INDEX face FOR [1, 0.5] LIMIT 1) \
                EXPAND TO (q:photo) LIMIT 9 SCORE AS s RETURN q.id ORDER BY q.id";
    let likes = "MATCH ON EDGES like";
    for (said, wanted) in [
        (&[ALL, READ, likes][..], "1 2 4 5 6"),
        (&[ALL, READ], "6"),
        // Nothing is passed on by way of one that is not seen.
        (&[OWN, READ, likes], "6"),
        // 5 is seen as pinned, and not as a photo.
        (&[OWN, "MATCH ON NODES pinned", READ, likes], "2 6"),
    ] {
        let access = granted(said, Some("ada"));
        let found = listed(&gql(asked.held(), &access, text));
        assert_eq!(found.join(" "), wanted, "{said:?}");
        let seen = listed(&gql(asked.held(), &access, "MATCH (p:photo) RETURN p.id"));
        assert!(found.iter().all(|id| seen.contains(id)), "{said:?}");
    }
}

#[test]
fn an_index_finds_the_same_as_a_look_at_the_graph() {
    let [plain, keeping] = ["", "WITH [p.owner, p.rank, p.open]"].map(photos);
    let config = ProptestConfig::with_cases(128);
    let some = subsequence(SOME.to_vec(), 1..5);
    proptest!(config, |(
        some in some,
        beside in select(&BESIDE[..]),
        whose in select(&WHERE[..]),
        most in 1_usize..5,
    )| {
        let permits = granted(&some, Some("ada"));
        let allowed = permits.into_iter().collect();
        let text = search_beside(beside, whose, most);
        let [one, other] = [&plain, &keeping].map(|asked| {
            let answer = asked.held().seen(&allowed, &Text::gql(&text), &BTreeMap::new());
            let answer = answer.map(|answer| listed(answer.rows()));
            answer.map_err(|why| why.to_string())
        });
        prop_assert_eq!(one, other, "{:?}: {}", some, text);
    });
}
