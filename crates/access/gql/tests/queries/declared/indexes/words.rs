//! How well texts go with some words, which an index of these says.

use std::collections::BTreeMap;

use oleaph_gql::Value;

use crate::graph::asked::{Asked, listed};
use crate::graph::{Failed, Held};

/// Notes, two of which are pages too, and what they are answers to.
fn notes() -> Asked {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE note (id INTEGER PRIMARY KEY, says TEXT)");
    asked.does("CREATE TABLE page (id INTEGER PRIMARY KEY, says TEXT, more TEXT)");
    asked.does("CREATE INDEX of_notes ON note USING bm25 (says)");
    for (label, id, says) in [
        ("note", 1, "'a b a'"),
        ("note", 2, "'b c'"),
        ("note", 3, "NULL"),
        ("page", 4, "'a a a a'"),
        ("note&page", 5, "'a'"),
    ] {
        asked.writes(&format!("INSERT (:{label} {{id: {id}, says: {says}}})"));
    }
    for (from, to) in [(2, 1), (3, 1), (3, 5), (1, 4)] {
        let ends = format!("MATCH (x {{id: {from}}}), (y {{id: {to}}})");
        asked.writes(&format!("{ends} INSERT (x)-[:answers]->(y)"));
    }
    asked
}

/// What `text` comes to, however the graph is kept.
fn told(asked: &Asked, text: &str) -> String {
    let none = BTreeMap::new();
    let whole = asked.held().gql(text, &none);
    let whole = whole.unwrap_or_else(|error| panic!("{text}: {error}"));
    let apart = asked.held().spread(text, &none).unwrap();
    assert_eq!(whole.rows(), apart.rows(), "{text}");
    listed(whole.rows()).join(" ; ")
}

#[test]
fn what_an_index_tells_of_words_counts_as_read() {
    let asked = notes();
    let text = "MATCH (n:note) WHERE text_score(n.says, 'a') > 0 RETURN n.id ORDER BY n.id";
    let (answer, read) = asked.held().tallied(text);
    assert_eq!(listed(answer.rows()), ["1", "5"]);
    assert_eq!(read, 2, "the texts that have the word");
}

#[test]
fn a_query_says_how_well_texts_go_with_some_words() {
    let asked = notes();
    for (text, wanted) in [
        (
            "MATCH (n:note) RETURN n.id, text_score(n.says, 'a c') ORDER BY n.id",
            "1 | 2 ; 2 | 1 ; 3 | 0 ; 5 | 1",
        ),
        (
            "MATCH (n:note) WHERE text_score(n.says, 'a') > 0 RETURN n.id ORDER BY n.id",
            "1 ; 5",
        ),
        (
            "MATCH (n:note) RETURN n.id ORDER BY text_score(n.says, 'a') DESC, n.id LIMIT 3",
            "1 ; 5 ; 2",
        ),
        // The same score is asked for once, but is there wherever it is read.
        (
            "MATCH (n:note) WHERE text_score(n.says, 'b') > 0 \
             RETURN n.id, text_score(n.says, 'b') * 2 AS twice, text_score(n.says, 'c') \
             ORDER BY text_score(n.says, 'b'), n.id",
            "1 | 2 | 0 ; 2 | 2 | 1",
        ),
        // No index is of what a page says.
        (
            "MATCH (n:page) RETURN n.id, text_score(n.says, 'a') ORDER BY n.id",
            "4 | 0 ; 5 | 1",
        ),
        // Of whom an edge leads to.
        (
            "MATCH (n:note)-[:answers]->(to) \
             RETURN n.id, to.id, text_score(to.says, n.says) ORDER BY n.id, to.id",
            "1 | 4 | 0 ; 2 | 1 | 1 ; 3 | 1 | NULL ; 3 | 5 | NULL",
        ),
        (
            "MATCH (n:note) OPTIONAL MATCH (n)<-[:answers]-(other) \
             RETURN n.id, other.id, text_score(other.says, 'c') ORDER BY n.id, other.id",
            "1 | 2 | 1 ; 1 | 3 | 0 ; 2 | NULL | NULL ; 3 | NULL | NULL ; 5 | 3 | 0",
        ),
        (
            "MATCH (n:note) RETURN text_score(n.says, 'a') > 0 AS has, count(*) AS notes \
             ORDER BY has",
            "f | 2 ; t | 2",
        ),
        (
            "MATCH (n:note) WHERE text_score(n.says, 'a') > 0 RETURN count(*)",
            "2",
        ),
        (
            "MATCH (n:note)-[:answers]->(to) WHERE text_score(n.says, 'c') > 0 \
             RETURN count(to)",
            "1",
        ),
        (
            "MATCH (n:note) RETURN max(text_score(n.says, 'a')), sum(text_score(n.says, 'b'))",
            "2 | 2",
        ),
        (
            "MATCH (n:note) WHERE text_score(n.says, 'a') > 0 \
             RETURN max(text_score(n.says, 'a')) - min(text_score(n.says, 'a')) AS wide, \
             max(text_score(n.says, 'b')) + 1 AS most ORDER BY avg(text_score(n.says, 'c'))",
            "1 | 2",
        ),
        (
            "MATCH (n:note) LET fit = text_score(n.says, 'a') FILTER fit >= 1 \
             RETURN n.id, fit ORDER BY n.id",
            "1 | 2 ; 5 | 1",
        ),
        (
            "FOR words IN ['a', 'c', NULL] MATCH (n:note {id: 1}) \
             RETURN words, text_score(n.says, words) ORDER BY words",
            "a | 2 ; c | 0 ; NULL | NULL",
        ),
    ] {
        assert_eq!(told(&asked, text), wanted, "{text}");
    }
}

#[test]
fn sql_has_the_same_scores() {
    let mut asked = notes();
    asked.agrees(&[
        (
            "SELECT id, text_score(says, 'a c') FROM note ORDER BY id",
            "1 | 2 ; 2 | 1 ; 3 | 0 ; 5 | 1",
        ),
        (
            "SELECT n.id FROM note n WHERE TEXT_SCORE(n.says, 'a') > 0 \
             ORDER BY text_score(n.says, 'a') DESC LIMIT 1",
            "1",
        ),
        (
            "SELECT id, text_score(says, 'a') AS fit FROM note ORDER BY fit DESC, id LIMIT 2",
            "1 | 2 ; 5 | 1",
        ),
        (
            "SELECT text_score(says, 'b') AS fit, count(*) FROM note GROUP BY fit ORDER BY 1",
            "0 | 2 ; 1 | 2",
        ),
        (
            "SELECT text_score(says, 'a') AS fit, sum(id), max(text_score(says, 'b')) FROM note \
             GROUP BY text_score(says, 'a') HAVING sum(id) > 2 ORDER BY text_score(says, 'a')",
            "0 | 5 | 1 ; 1 | 5 | 0",
        ),
        (
            "SELECT max(text_score(says, 'a')) FROM note HAVING min(text_score(says, 'a')) = 0",
            "2",
        ),
        (
            "SELECT id, rank() OVER (ORDER BY text_score(says, 'a') DESC) FROM note ORDER BY id",
            "1 | 1 ; 2 | 3 ; 3 | 3 ; 5 | 2",
        ),
        (
            "SELECT id, sum(text_score(says, 'a')) OVER (ORDER BY id) FROM note ORDER BY id",
            "1 | 2 ; 2 | 2 ; 3 | 2 ; 5 | 3",
        ),
        (
            "SELECT id FROM (SELECT id, text_score(says, 'a') AS fit FROM note) f \
             WHERE fit > 0 ORDER BY id",
            "1 ; 5",
        ),
        (
            "SELECT n.id, p.id FROM note n LEFT JOIN page p \
             ON text_score(p.says, n.says) > 0 ORDER BY 1, 2",
            "1 | 5 ; 2 | NULL ; 3 | NULL ; 5 | 5",
        ),
        (
            "SELECT id FROM page p WHERE EXISTS (SELECT 1 FROM note n \
             WHERE n.id = p.id AND text_score(n.says, 'a') > 0)",
            "5",
        ),
        (
            "SELECT id, (SELECT text_score(n.says, 'a') FROM note n WHERE n.id = p.id) \
             FROM page p ORDER BY id",
            "4 | NULL ; 5 | 1",
        ),
        (
            "SELECT id FROM note WHERE text_score(says, 'b') > 0 \
             UNION SELECT id FROM page WHERE text_score(says, 'a') > 0 ORDER BY 1",
            "1 ; 2 ; 5",
        ),
        (
            "SELECT id, CASE WHEN id > 2 THEN text_score(says, 'a') END FROM note ORDER BY id",
            "1 | NULL ; 2 | NULL ; 3 | 0 ; 5 | 1",
        ),
    ]);
    // What is written is found by the words that were there before.
    let changed = "UPDATE note SET says = 'z' WHERE text_score(says, 'c') > 0 RETURNING id";
    assert_eq!(listed(&asked.returned(changed)), ["2"]);
    asked.changes("INSERT INTO note VALUES (6, 'y')");
    asked.changes("DELETE FROM note WHERE text_score(says, 'y') > 0");
    asked.agrees(&[("SELECT id FROM note ORDER BY id", "1 ; 2 ; 3 ; 5")]);
    asked.change_fails(
        "UPDATE note SET id = text_score(says, 'a') WHERE id = 1",
        "a score within a change",
    );
}

#[test]
fn a_query_shows_where_a_text_has_the_words() {
    let asked = notes();
    for (text, wanted) in [
        // No index is of what a page says, and none is asked.
        (
            "MATCH (n:page) LET s = text_snippet(n.says, 'a', 3) \
             RETURN n.id, s.text, s.highlights ORDER BY n.id",
            "4 | a a… | {{0,1},{2,3}} ; 5 | a | {{0,1}}",
        ),
        (
            "MATCH (n:note) RETURN text_highlights(n.says, '\"b a\" c') ORDER BY n.id",
            "{{2,5}} ; {{2,3}} ; NULL ; {}",
        ),
        (
            "RETURN text_highlights('Teas, 東京都', NULL) AS a, \
             text_highlights('Teas, 東京都', 'tea 京都') AS b",
            "NULL | {{0,4},{7,9}}",
        ),
    ] {
        assert_eq!(told(&asked, text), wanted, "{text}");
    }
    let sql = "SELECT id, text_snippet(says, 'b')->'highlights', text_highlights(says, 'c') \
               FROM note ORDER BY id LIMIT 3";
    let rows = listed(&asked.sql(sql));
    assert_eq!(
        rows,
        [
            "1 | [[2, 3]] | []",
            "2 | [[0, 1]] | [[2, 3]]",
            "3 | NULL | NULL"
        ]
    );
    for (text, wanted) in [
        ("RETURN text_snippet('a', 1)", "want a text and a text"),
        ("RETURN text_snippet('a')", "want a text and a text"),
        (
            "RETURN text_highlights('a', 'a', 1)",
            "want a text and a text",
        ),
        ("RETURN text_snippet('a', 'a', 0)", "from 1 to 1000"),
        ("RETURN text_snippet('a', 'a', 1001)", "from 1 to 1000"),
    ] {
        let why = why(asked.held(), text);
        assert!(why.contains(wanted), "{text}: {why}");
    }
    let most = format!(
        "LET s = text_snippet('{}', 'b', 1000) RETURN CHAR_LENGTH(s.text)",
        "a ".repeat(900)
    );
    let most: u32 = told(&asked, &most).parse().unwrap();
    assert!((950..=1000).contains(&most), "{most}");
}

/// Why `held` has no answer to `text`.
fn why(held: &Held, text: &str) -> String {
    let failed: Option<Failed> = held.gql(text, &BTreeMap::new()).err();
    let failed = failed.unwrap_or_else(|| panic!("{text} is answered"));
    failed.to_string()
}

#[test]
fn there_is_no_score_without_an_index_of_the_words() {
    let mut asked = notes();
    for (text, wanted) in [
        (
            "MATCH (n:page) RETURN text_score(n.more, 'a')",
            "has no index of its words",
        ),
        (
            "MATCH (n:page) RETURN text_score(n.nothing, 'a')",
            "has no index of its words",
        ),
        ("MATCH (n:note) RETURN text_score('a', 'a')", "no property"),
        ("MATCH (n:note) RETURN text_score(n.says)", "two values"),
        ("MATCH (n:note) RETURN text_score(n.says, 1)", "a text"),
        (
            "MATCH (n:note)-[e:answers]->() RETURN text_score(e.says, 'a')",
            "of a node",
        ),
        ("MATCH (n:note) RETURN text_phrase_score(n.says, 'a b')", ""),
        (
            "MATCH (n:note) LET all = [n.says] \
             RETURN [x IN all WHERE text_score(n.says, x) > 0]",
            "",
        ),
        (
            "MATCH (n:note) RETURN any(x IN ['a'] WHERE text_score(n.says, x) > 0)",
            "a score within a test of each entry of a list",
        ),
        (
            "MATCH (n:note) RETURN LET x = 'a' IN text_score(n.says, x) END",
            "a score within LET",
        ),
    ] {
        let told = why(asked.held(), text);
        assert!(told.contains(wanted), "{text}: {told}");
    }
    asked.held_mut().unbuild("of_notes");
    let text = "MATCH (n:note) RETURN text_score(n.says, 'a')";
    assert!(why(asked.held(), text).contains("still being built"));
    let of_none = "MATCH (n:note {id: 9}) RETURN text_score(n.says, 'a')";
    assert_eq!(asked.gql(of_none), Vec::<Vec<Value>>::new());
}

/// What a query comes to that a fast way answers: how often it asks for the best
/// texts, and how often it looks at all vertices.
const BEST: &[(&str, &str, [usize; 2])] = &[
    (
        "MATCH (n:note) WHERE text_score(n.says, 'a') > 0 RETURN n.id ORDER BY n.id",
        "1 ; 5",
        [1, 0],
    ),
    (
        "MATCH (n:note) WHERE 0.5 <= text_score(n.says, 'a') AND n.id > 1 RETURN n.id",
        "5",
        [1, 0],
    ),
    // All that has none of the words may be meant.
    (
        "MATCH (n:note) WHERE text_score(n.says, 'a') >= 0 RETURN n.id ORDER BY n.id",
        "1 ; 2 ; 3 ; 5",
        [0, 1],
    ),
    (
        "MATCH (n:note) WHERE text_score(n.says, 'a') < 1 RETURN n.id ORDER BY n.id",
        "2 ; 3",
        [0, 1],
    ),
    // Nothing has a label that nothing ever had.
    (
        "MATCH (n:none) RETURN n.id ORDER BY text_score(n.says, 'a') DESC LIMIT 1",
        "",
        [0, 0],
    ),
    (
        "MATCH (n:none) WHERE text_score(n.says, 'a') > 0 RETURN n.id",
        "",
        [0, 0],
    ),
    // From the end that the words are in.
    (
        "MATCH (n:note)-[:answers]->(to:note) WHERE text_score(to.says, 'a') > 1 \
         RETURN n.id ORDER BY n.id",
        "2 ; 3",
        [1, 0],
    ),
    (
        "FOR words IN ['a', 'c', 'x', NULL] MATCH (n:note) WHERE text_score(n.says, words) > 0 \
         RETURN words, n.id ORDER BY words, n.id",
        "a | 1 ; a | 5 ; c | 2",
        [3, 0],
    ),
    (
        "MATCH (n:note) WHERE text_score(n.says, 'a') > 0 \
         RETURN n.id, text_score(n.says, 'a') AS fit ORDER BY fit DESC LIMIT 1",
        "1 | 2",
        [1, 0],
    ),
    (
        "MATCH (n:note) RETURN n.id ORDER BY text_score(n.says, 'a') DESC LIMIT 1",
        "1",
        [1, 0],
    ),
    (
        "MATCH (n:note) RETURN n.id ORDER BY text_score(n.says, 'b') DESC, n.id DESC LIMIT 1",
        "2",
        [2, 0],
    ),
    // The others come after the ones that have some of the words.
    (
        "MATCH (n:note) RETURN n.id, text_score(n.says, 'c') AS fit \
         ORDER BY fit DESC, n.id LIMIT 3",
        "2 | 1 ; 1 | 0 ; 3 | 0",
        [1, 1],
    ),
    (
        "MATCH (n) RETURN n.id ORDER BY text_score(n.says, 'a') DESC, n.id LIMIT 4",
        "1 ; 5 ; 2 ; 3",
        [1, 1],
    ),
    (
        "MATCH (n:note) RETURN n.id, text_score(n.says, NULL) AS fit \
         ORDER BY fit DESC, n.id LIMIT 2",
        "1 | NULL ; 2 | NULL",
        [0, 1],
    ),
    // A condition leaves out the best, so more are asked for.
    (
        "MATCH (n:note) WHERE text_score(n.says, 'a') > 0 AND n.id <> 1 \
         RETURN n.id ORDER BY text_score(n.says, 'a') DESC LIMIT 1",
        "5",
        [2, 0],
    ),
    (
        "MATCH (n:note)<-[:answers]-(other) \
         RETURN n.id, other.id ORDER BY text_score(n.says, 'a') DESC, other.id LIMIT 2",
        "1 | 2 ; 1 | 3",
        [1, 0],
    ),
    (
        "MATCH (n:note) RETURN n.id ORDER BY text_score(n.says, 'a'), n.id LIMIT 1",
        "2",
        [0, 1],
    ),
];

#[test]
fn the_best_texts_are_found_without_a_look_at_the_others() {
    let asked = notes();
    let mut wrong = Vec::new();
    for (text, wanted, looks) in BEST {
        let counts = || [asked.held().best(), asked.held().scans()];
        let before = counts();
        let found = asked.gql(text);
        let after = counts();
        let looked = [0, 1].map(|at| after[at] - before[at]);
        let found = listed(&found).join(" ; ");
        if (found.as_str(), looked) != (*wanted, *looks) {
            wrong.push(format!(
                "{text}\n  {found} {looked:?}, not {wanted} {looks:?}"
            ));
        }
        assert_eq!(told(&asked, text), found, "{text}");
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn the_best_of_several_indexes_come_as_if_all_were_looked_at() {
    let mut asked = notes();
    asked.does("CREATE INDEX of_pages ON page USING bm25 (says)");
    for id in 10..40 {
        let label = ["note", "page", "note&page"][id % 3];
        let says = ["a ", "b ", "c "].map(|word| word.repeat(id * word.len() % 7 % 4));
        let says = says.concat();
        let id = id * 7 % 30 + 10;
        asked.writes(&format!("INSERT (:{label} {{id: {id}, says: '{says}'}})"));
    }
    asked.writes("MATCH (n {id: 1}) DETACH DELETE n");
    for of in ["n", "n:note", "n:page", "n:note&page", "n:note|page"] {
        for words in ["a", "b c", "x", "a b c"] {
            let ranked = |most: usize, fit: &str| {
                let score = format!("text_score(n.says, '{words}')");
                let fit = fit.replace("fit", &score);
                let text = format!(
                    "MATCH ({of}) WHERE MOD(n.id, 4) <> 1 RETURN n.id, {score} \
                     ORDER BY {fit}, n.id DESC LIMIT {most}"
                );
                told(&asked, &text)
            };
            for most in [1, 2, 5, 9, 33, 60] {
                let before = asked.held().best();
                let best = ranked(most, "fit DESC");
                assert!(asked.held().best() > before, "{of} {words} {most}");
                assert_eq!(best, ranked(most, "0 - fit"), "{of} {words} {most}");
            }
        }
    }
}

#[test]
fn an_index_is_asked_no_more_than_it_may_tell() {
    let mut asked = notes();
    let looks = |held: &Asked, text: &str| {
        let counts = || [held.held().best(), held.held().these()];
        let before = counts();
        let found = listed(&held.gql(text)).join(" ; ");
        let after = counts();
        (found, [0, 1].map(|at| after[at] - before[at]))
    };
    let with = "MATCH (n:note) WHERE text_score(n.says, 'a') > 0 \
                RETURN sum(text_score(n.says, 'a'))";
    let first = "MATCH (n:note) RETURN n.id, text_score(n.says, 'a') AS fit \
                 ORDER BY fit DESC LIMIT 1";
    // Whoever has the words comes with the score.
    assert_eq!(looks(&asked, with), ("3".to_owned(), [1, 0]));
    assert_eq!(looks(&asked, first), ("1 | 2".to_owned(), [1, 0]));
    asked.does("CREATE INDEX of_pages ON page USING bm25 (says)");
    // All notes are in the first index, whatever the other has.
    assert_eq!(looks(&asked, with), ("3".to_owned(), [1, 0]));
    assert_eq!(looks(&asked, first), ("1 | 2".to_owned(), [1, 0]));
    // A page that is a note too is only there.
    let pages = with.replace("n:note", "n:page");
    assert_eq!(looks(&asked, &pages), ("5".to_owned(), [2, 0]));
}
