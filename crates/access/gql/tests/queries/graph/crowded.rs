//! Queries that take more memory than there is for them.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use futures_util::FutureExt as _;
use oleaph_gql::{Broken, Draft, Edit, Fault, Named, Parsed, Query, Room, Text, Value};
use oleaph_shares::{Full, Hold};

use crate::graph::{Gathered, Held, Link, Node, name, named};

/// How many nodes there are, and the length of the text of each.
const MANY: usize = 256;
const LONG: usize = 4096;
/// What the texts take together.
const TEXTS: usize = MANY * LONG;
/// A quarter of that.
const QUARTER: usize = TEXTS.div_euclid(4);

/// Nodes with long texts, each with an edge to the next and the one after it.
fn pages() -> Held {
    paged(MANY, LONG)
}

/// `many` nodes with texts of the length `long`, linked so.
fn paged(many: usize, long: usize) -> Held {
    let names = [
        Named::NodeLabel(name("Page")),
        Named::EdgeLabel(name("NEXT")),
        Named::Property(name("text")),
        Named::Property(name("no")),
    ];
    let node = |no: usize| {
        let text = format!("{no:04}").repeat(long.div_euclid(4));
        let no = Value::Int64(i64::try_from(no).unwrap());
        Node {
            labels: vec!["Page"],
            properties: BTreeMap::from([("text", Value::Text(text)), ("no", no)]),
        }
    };
    let nodes: Vec<_> = (0..many).map(node).collect();
    let link = |from, far| Link {
        from,
        label: "NEXT",
        to: (from + far) % many,
    };
    let links: Vec<_> = (0..many)
        .flat_map(|from| [link(from, 1), link(from, 2)])
        .collect();
    Held::new(&names, &nodes, &links)
}

/// What a query takes, up to so many bytes at once: the last it took, and the most.
#[derive(Debug, Clone)]
struct Watched {
    last: Arc<AtomicUsize>,
    peak: Arc<AtomicUsize>,
    most: usize,
}

impl Watched {
    fn up_to(most: usize) -> Self {
        Self {
            last: Arc::default(),
            peak: Arc::default(),
            most,
        }
    }

    fn room(&self) -> Room {
        Room::sharing(self.clone())
    }

    fn last(&self) -> usize {
        self.last.load(Ordering::Relaxed)
    }

    fn peak(&self) -> usize {
        self.peak.load(Ordering::Relaxed)
    }
}

impl Hold for Watched {
    fn reserve(&mut self, many: usize) -> Result<(), Full> {
        if many > self.most {
            return Err(Full::default());
        }
        self.last.store(many, Ordering::Relaxed);
        let _before = self.peak.fetch_max(many, Ordering::Relaxed);
        Ok(())
    }

    fn beside(&self) -> Box<dyn Hold> {
        Box::new(Self::up_to(self.most))
    }
}

/// Queries of the [`pages`], and how often they hold as much as all of the texts
/// at least: what they read of the graph is one of it.
const TAKEN: &[(&str, usize)] = &[
    ("MATCH (a:Page) RETURN a.text", 3),
    ("MATCH (a:Page) RETURN count(a.text) AS n", 2),
    ("MATCH (a:Page) RETURN a.no ORDER BY a.text", 3),
    ("MATCH (a:Page) RETURN DISTINCT a.text", 3),
    // The list holds them again.
    ("MATCH (a:Page) RETURN collect_list(a.text) AS n", 4),
    (
        "MATCH (a:Page) RETURN mod(a.no, 2) AS h, collect_list(a.text) AS n",
        4,
    ),
    // Two of each, in the rows and in the answer.
    ("MATCH (a:Page) RETURN a.text || a.text AS n", 5),
    // What is made of one row is gone at the next.
    (
        "MATCH (a:Page) RETURN char_length(a.text || a.text) AS n",
        1,
    ),
    ("MATCH (a:Page) FILTER a.text || a.text = 'x' RETURN a", 1),
    // Rows of short values, but many.
    ("MATCH (a:Page), (b:Page) RETURN count(*) AS n", 13),
    ("MATCH (a:Page), (b:Page) RETURN a.no, b.no", 28),
    (
        "MATCH (a:Page), (b:Page) WHERE a.text = b.text || 'x' RETURN a.no",
        3,
    ),
    // A path says what each of its nodes has, and each node is on many.
    ("MATCH p = (a:Page)-[:NEXT]->{0,2}(b) RETURN p", 21),
    (
        "MATCH p = (a:Page)-[:NEXT]->{0,6}(b) RETURN path_length(p) AS n",
        16,
    ),
    (
        "MATCH p = ANY SHORTEST (a:Page {no: 1})-[:NEXT]->*(b) RETURN path_length(p) AS n",
        1,
    ),
    (
        "MATCH p = ANY SHORTEST (a:Page)-[:NEXT]->{1,12}(b) RETURN path_length(p) AS n",
        3,
    ),
    (
        "MATCH (a:Page) RETURN a.text UNION ALL MATCH (a:Page) RETURN a.text",
        5,
    ),
    (
        "MATCH (a:Page) OPTIONAL MATCH (a)-[:NEXT]->(b) RETURN a.text, b.text",
        9,
    ),
    (
        "MATCH (a:Page) LET l = [a.text, a.text] FOR x IN l RETURN x",
        7,
    ),
    (
        "MATCH (a:Page) CALL (a) { MATCH (a)-[:NEXT]->(b) RETURN collect_list(b.text) AS n } RETURN n",
        5,
    ),
];

/// The same, in SQL.
const TAKEN_IN_SQL: &[(&str, usize)] = &[
    ("SELECT text FROM page", 3),
    ("SELECT text FROM page ORDER BY no LIMIT 1", 1),
    (
        "SELECT a.text, b.no FROM page a JOIN page b ON a.no = b.no",
        3,
    ),
    ("SELECT a.no FROM page a JOIN page b ON a.text = b.text", 3),
    (
        "SELECT no FROM page WHERE text IN (SELECT text FROM page)",
        3,
    ),
    ("SELECT no, max(text) OVER (ORDER BY no) FROM page", 4),
    ("SELECT row_number() OVER (PARTITION BY text) FROM page", 3),
    ("SELECT DISTINCT ON (text) no FROM page", 3),
    ("SELECT text, count(*) FROM page GROUP BY text", 4),
    (
        "SELECT text, count(*) FROM page GROUP BY CUBE (text, no)",
        5,
    ),
    (
        "SELECT max(text) FROM page GROUP BY GROUPING SETS ((no), ())",
        4,
    ),
    ("SELECT repeat(text, 10) FROM page", 21),
    ("SELECT count(repeat(text, 10)) FROM page", 11),
    ("SELECT count(DISTINCT repeat(text, 10)) FROM page", 21),
    (
        "SELECT first_value(repeat(text, 10)) OVER (ORDER BY no) FROM page",
        31,
    ),
    // What a window reads of each row is held beside what it makes of it.
    (
        "SELECT char_length(lead(text, 1, text) OVER (ORDER BY no)) FROM page",
        5,
    ),
    ("SELECT string_agg(text, ',') FROM page", 4),
    ("SELECT array_agg(text) FROM page", 4),
    ("SELECT text FROM page UNION SELECT text FROM page", 3),
    ("SELECT text FROM page EXCEPT SELECT 'x'", 3),
    (
        "SELECT no, (SELECT max(b.text) FROM page b WHERE b.no = a.no) FROM page a",
        3,
    ),
    ("SELECT generate_series(1, 100000)", 18),
    ("SELECT repeat('x', 10000000)", 19),
    ("VALUES (repeat('x', 1000000)), (repeat('y', 1000000))", 3),
    // Each row is twice as long as the one before.
    (
        "WITH RECURSIVE t(n, x) AS (SELECT 1, 'x' UNION ALL SELECT n + 1, x || x FROM t WHERE n < 21) SELECT count(*) FROM t",
        4,
    ),
];

/// How many edges lead from the [`hub`], and how many back.
const LINKS: usize = 1 << 14;
/// What the vertices take that so many edges lead to, a quarter of what the edges
/// do themselves.
const ENDS: usize = LINKS * 8;

/// How many nodes there are that no edge leads back from.
const FEW: usize = LINKS.div_euclid(8);

/// A node with an edge to each of [`LINKS`] others and one back, of another label
/// as many to one node alone, and of one more label to [`FEW`] other nodes.
fn hub() -> Held {
    let names = [
        Named::NodeLabel(name("Hub")),
        Named::NodeLabel(name("Leaf")),
        Named::NodeLabel(name("First")),
        Named::EdgeLabel(name("TO")),
        Named::EdgeLabel(name("BACK")),
        Named::EdgeLabel(name("TWICE")),
        Named::EdgeLabel(name("FEW")),
        Named::Property(name("no")),
    ];
    let node = |no: usize| Node {
        labels: match no {
            0 => vec!["Hub"],
            1 => vec!["Leaf", "First"],
            _ => vec!["Leaf"],
        },
        properties: BTreeMap::from([("no", Value::Int64(i64::try_from(no).unwrap()))]),
    };
    let nodes: Vec<_> = (0..=LINKS + FEW).map(node).collect();
    let link = |from, label, to| Link { from, label, to };
    let links = (1..=LINKS).flat_map(|leaf| {
        [
            link(0, "TO", leaf),
            link(leaf, "BACK", 0),
            link(0, "TWICE", 1),
        ]
    });
    let few = (LINKS + 1..nodes.len()).map(|leaf| link(0, "FEW", leaf));
    Held::new(&names, &nodes, &links.chain(few).collect::<Vec<_>>())
}

/// Queries of the [`hub`], and how often they hold as much as the ends of all edges of a
/// label: more than their rows do.
const LED: &[(&str, usize)] = &[
    (
        "MATCH (a:Hub), (b:First) MATCH (a)-[:TO]-(b) RETURN count(*) AS n",
        9,
    ),
    (
        "MATCH (a:Hub), (b:First) OPTIONAL MATCH (a)-[e:TO]-(b) RETURN count(e) AS n",
        9,
    ),
    (
        "MATCH (a:Hub), (b:First) MATCH (a)-[e:TWICE]->(b) FILTER e IS NULL RETURN count(e) AS n",
        37,
    ),
    (
        "MATCH (a:Hub), (b:First) OPTIONAL MATCH (a)-[e:TWICE]->(b) FILTER e IS NULL RETURN count(e) AS n",
        43,
    ),
    (
        "MATCH (a:Hub)-[:FEW]->(b)-[:BACK]->(a) RETURN count(*) AS n",
        2,
    ),
    (
        "MATCH (a:Hub) OPTIONAL MATCH (a)-[:FEW]->(b)-[:BACK]->(a) RETURN count(b) AS n",
        3,
    ),
    (
        "MATCH p = ANY SHORTEST (a:Hub)-[:TO|BACK]->{1,9}(a) RETURN path_length(p) AS n",
        59,
    ),
    (
        "MATCH p = ANY SHORTEST (a:Hub)-[:TWICE]->*(b:First) RETURN count(p) AS n",
        9,
    ),
    (
        "MATCH (a:Hub)-[e:TO WHERE a.no < 0]->{1,2}(b) RETURN count(*) AS n",
        40,
    ),
    (
        "MATCH (a:Hub) ((x)-[e:TO]->(y) WHERE y.no < 0){1,2} (b) RETURN count(*) AS n",
        117,
    ),
    (
        "MATCH p = ANY SHORTEST (a:Hub) ((x)-[:TO|BACK]->(y) WHERE x.no >= 0){1,4} (b) RETURN count(b) AS n",
        284,
    ),
    (
        "MATCH p = SHORTEST 2 (a:Hub)-[:TO|BACK]-{1,2}(b) RETURN count(b) AS n",
        140,
    ),
    (
        "MATCH p = ANY CHEAPEST (a:Hub)-[e:TO COST 2]->+(b) RETURN count(b) AS n",
        65,
    ),
    (
        "MATCH p = CHEAPEST 2 (a:Hub)-[e:TO COST 2]->+(b) RETURN count(b) AS n",
        228,
    ),
];

//= docs/protection.md#memory-for-requests
//# The edges that a query goes along count as well, and it reads at most
//# 256 MiB of them at a time.
#[test]
fn edges_that_are_read_count() {
    let held = hub();
    let told = LED.iter().filter_map(|(text, times)| {
        let wrong = wrong(&held, &Text::gql(*text), (*times, ENDS))?;
        Some(format!("{text:?}: {wrong}, not {times} times the ends"))
    });
    assert_eq!(told.collect::<Vec<_>>().join("\n"), "");
}

/// What is wrong with how `text` takes the memory for all of what takes `all`
/// bytes `times` over, and more; `None` if nothing is.
fn wrong(held: &Held, text: &Text, (times, all): (usize, usize)) -> Option<String> {
    let answered = |watched: &Watched| {
        let parsed = Parsed::of(text).unwrap();
        let query = Query::new(&parsed, held.catalog(), &BTreeMap::new()).unwrap();
        let answered = held.shown_by(held.catalog(), &query.in_room(watched.room()));
        assert_eq!(watched.last(), 0, "all is left");
        answered
    };
    let ample = Watched::up_to(usize::MAX);
    if let Err(broken) = answered(&ample) {
        return Some(broken.to_string());
    }
    let peak = ample.peak();
    if peak.div_euclid(all) != times {
        return Some(format!("{} KiB", peak.div_euclid(1024)));
    }
    if let Err(broken) = answered(&Watched::up_to(peak)) {
        return Some(format!("{broken}, of just as much"));
    }
    match answered(&Watched::up_to(all.div_euclid(2))) {
        Err(Broken::Fault(Fault::Crowded)) => None,
        other => Some(format!("{other:?} of too little")),
    }
}

#[test]
fn what_a_query_holds_is_counted_and_has_a_bound() {
    let held = pages();
    let gql = TAKEN.iter().map(|(text, times)| (Text::gql(*text), times));
    let sql = TAKEN_IN_SQL
        .iter()
        .map(|(text, times)| (Text::sql(*text), times));
    let told = gql.chain(sql).filter_map(|(text, times)| {
        let wrong = wrong(&held, &text, (*times, TEXTS))?;
        Some(format!("{text:?}: {wrong}, not {times} times the texts"))
    });
    assert_eq!(told.collect::<Vec<_>>().join("\n"), "");
}

#[test]
fn what_is_read_in_parts_is_all_read() {
    // More than are read first.
    let held = paged(3000, 4 * LONG);
    let text = "MATCH (a:Page) RETURN count(DISTINCT a.text) AS n";
    let answer = held.gql(text, &BTreeMap::new()).unwrap();
    assert_eq!(answer.rows(), [[Value::Int64(3000)]]);
}

#[test]
fn a_query_that_shards_answer_together_has_a_bound() {
    let held = pages();
    for (text, times) in TAKEN {
        let query = Query::new(
            &Parsed::gql(text).unwrap(),
            held.catalog(),
            &BTreeMap::new(),
        );
        let watched = Watched::up_to(TEXTS.div_euclid(8));
        let query = query.unwrap().in_room(watched.room());
        let answered = async { query.spread(&held).await?.answer(held.catalog()).await };
        let answered = answered.now_or_never().unwrap();
        drop(query);
        let is_short = matches!(answered, Err(Broken::Fault(Fault::Crowded)));
        assert!(is_short || answered.is_ok(), "{text}: {answered:?}");
        // What each shard makes of its rows alone it does not hold.
        assert!(is_short || *times == 1, "{text}");
        assert_eq!(watched.last(), 0, "{text}");
    }
}

#[test]
fn a_question_that_finds_no_room_is_left_to_whoever_asked() {
    let held = pages();
    let parsed = Parsed::gql("MATCH (a:Page) RETURN count(a.text) AS n").unwrap();
    let query = Query::new(&parsed, held.catalog(), &BTreeMap::new()).unwrap();
    // Rows go from part to part when the question is not answered.
    let trips = [usize::MAX, TEXTS.div_euclid(2)].map(|most| {
        let before = held.trips();
        let all = Gathered::within(&held, Watched::up_to(most).room());
        let answered = async { query.spread(&all).await?.answer(held.catalog()).await };
        let answer = named(answered.now_or_never().unwrap().unwrap()).unwrap();
        assert_eq!(answer.rows(), [[Value::Int64(256)]]);
        held.trips() > before
    });
    assert_eq!(trips, [false, true]);
}

#[test]
fn what_edits_change_is_counted_until_they_are_done() {
    let held = pages();
    let text = "INSERT (:Page {text: $long})";
    let long = BTreeMap::from([("long".to_owned(), Value::Text("x".repeat(QUARTER)))]);
    let edit = Edit::new(&Parsed::gql(text).unwrap(), held.catalog(), &long).unwrap();
    let run = |most: usize| {
        let watched = Watched::up_to(most);
        let mut draft = Draft::of(&held, held.catalog()).in_room(&watched.room());
        for made in 0..16 {
            match draft.run(&edit).now_or_never().unwrap() {
                Ok(edited) => draft = edited.into_draft(),
                Err(broken) => {
                    assert!(matches!(broken, Broken::Fault(Fault::Crowded)), "{broken}");
                    assert_eq!(watched.last(), 0);
                    return made;
                }
            }
            let kept = watched.last().div_euclid(QUARTER);
            assert_eq!(kept, made + 1, "what was written stays");
        }
        // It is still there for those that go on with it.
        let written = draft.into_written();
        assert!(watched.last() >= 4 * TEXTS);
        assert!(written.room().taken() >= 4 * TEXTS, "of the same room");
        let mut resumed = Draft::resumed(&held, written);
        let staying = resumed.staying();
        drop(resumed);
        assert!(watched.last() >= 4 * TEXTS, "it is being written");
        drop(staying);
        assert_eq!(watched.last(), 0);
        16
    };
    assert_eq!(run(5 * TEXTS), 16);
    assert_eq!(run(2 * TEXTS), 7);
}

#[test]
fn what_edits_added_and_took_away_leaves_room_for_more() {
    let held = pages();
    let long = BTreeMap::from([("long".to_owned(), Value::Text("x".repeat(QUARTER)))]);
    let run = |times: usize, texts: &[&str]| {
        let watched = Watched::up_to(4 * TEXTS);
        let first = Draft::of(&held, held.catalog()).in_room(&watched.room());
        let mut written = first.into_written();
        for _ in 0..times {
            for text in texts {
                let parsed = Parsed::gql(text).unwrap();
                let edit = Edit::new(&parsed, held.catalog(), &long).unwrap();
                let draft = Draft::resumed(&held, written);
                let edited = draft.run(&edit).now_or_never().unwrap();
                written = edited.expect(text).into_draft().into_written();
            }
        }
        watched.last()
    };
    let add = "INSERT (:Page {no: 999, text: $long})-[:NEXT {text: $long}]->(:Page {no: 999})";
    let rewrite = "MATCH (a:Page {no: 999})-[e:NEXT]->() SET a.text = $long, e.text = $long";
    let remove = "MATCH (a:Page {no: 999}) DETACH DELETE a";
    // What was read of the pages stays.
    let read = run(1, &[remove]);
    assert_eq!(run(32, &[add, remove]), read);
    assert_eq!(run(32, &[add, rewrite, rewrite, remove]), read);
    assert_eq!(
        run(3, &[add]).div_euclid(QUARTER),
        6,
        "what is there still is kept"
    );
}
