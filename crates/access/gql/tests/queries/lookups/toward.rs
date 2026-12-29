//! Nodes at both ends of a pattern, each found in an index.

use std::collections::BTreeMap;

use oleaph_gql::{Mark, Sharing, Value};

use super::ASKS;
use crate::graph::Held;
use crate::written::people;

/// Patterns between the people `$one` and `$other`, and how many values are
/// looked for in the index for each; none is told where that is for the rows
/// to say.
const BETWEEN: &[(&str, Option<usize>)] = &[
    (
        "MATCH (a:Person {name: $one})-[:KNOWS]->(b:Person {name: $other}) RETURN b.age AS x",
        Some(2),
    ),
    (
        "MATCH (a:Person {name: $one})<-[e:KNOWS]-(b:Person {name: $other}) \
         RETURN COUNT(e) AS x",
        Some(2),
    ),
    (
        "MATCH (a:Person {name: $one})-[:KNOWS]->(m)<-[:KNOWS]-(b:Person {name: $other}) \
         RETURN m.name AS x ORDER BY x",
        Some(2),
    ),
    (
        "MATCH (a:Person {name: $one})-[:KNOWS]->(m:Person)-[:KNOWS]->(b:Person {name: $other}) \
         RETURN COUNT(m) AS x",
        Some(2),
    ),
    (
        "MATCH (a:Person {name: $one})-[e:KNOWS]->(m)-[f:KNOWS]->(b) \
         WHERE b.name = $other AND b:Person AND m.age > 20 RETURN m.name AS x ORDER BY x",
        Some(2),
    ),
    // The second is known only once the first is.
    (
        "MATCH (a:Person {name: $one})-[:KNOWS]->(m:Person) \
         MATCH (m)-[:KNOWS]->(b:Person) WHERE b.name = m.name AND $other = $other \
         RETURN b.name AS x ORDER BY x",
        None,
    ),
    // An edge that goes either way is taken from one end.
    (
        "MATCH (a:Person {name: $one})~[:KNOWS]~(b:Person {name: $other}) RETURN b.name AS x",
        Some(1),
    ),
    // It says who is there also where nobody else is.
    (
        "MATCH (a:Person {name: $one}) \
         OPTIONAL MATCH (a)-[:KNOWS]->(b:Person {name: $other}) RETURN a.name, b.name",
        Some(2),
    ),
];

const WHO: [&str; 4] = ["Ada", "Bob", "Cyd", "Dan"];

/// People, some of whom know one another twice, and one himself.
fn tied() -> Held {
    let (mut held, _) = people();
    let text = "MATCH (a:Person {name: 'Ada'}), (b:Person {name: 'Bob'}), (c:Person {name: 'Cyd'}) \
                INSERT (a)-[:KNOWS]->(b), (b)-[:KNOWS]->(b), (c)-[:KNOWS]->(b), (a)-[:KNOWS]->(a)";
    let _edited = held.edit(text, &BTreeMap::new()).unwrap();
    held
}

/// As [`tied`], with an index of the people by their names.
fn indexed() -> Held {
    tied().indexed(["Person", "name"], Sharing::One)
}

/// Each two of the people, as parameters.
fn pairs() -> impl Iterator<Item = BTreeMap<String, Value>> {
    let both = |one| WHO.map(|other| [("one", one), ("other", other)]);
    let named = |(name, who): (&str, &str)| (name.to_owned(), Value::Text(who.to_owned()));
    let pairs = WHO.into_iter().flat_map(both);
    pairs.map(move |pair| pair.map(named).into())
}

#[test]
fn a_hop_goes_to_the_node_that_an_index_tells_of() {
    for (text, looks) in BETWEEN {
        for pair in pairs() {
            let wanted = tied().gql(text, &pair).unwrap().rows().to_vec();
            for ask in ASKS {
                let held = indexed().ready();
                let before = held.scans();
                let answer = ask(&held, text, &pair).unwrap();
                let found = (answer.rows(), held.scans() - before);
                assert_eq!(found, (wanted.as_slice(), 0), "{text} {pair:?}");
                assert_eq!(looks.unwrap_or(held.looks()), held.looks(), "{text}");
            }
        }
    }
}

#[test]
fn a_hop_goes_anywhere_where_no_index_tells() {
    for (text, _) in BETWEEN {
        for pair in pairs() {
            let wanted = tied().gql(text, &pair).unwrap().rows().to_vec();
            for ask in ASKS {
                // The index is being built, as far as the graph says.
                let held = indexed().ready().marked(Mark::default());
                let before = held.scans();
                let answer = ask(&held, text, &pair).unwrap();
                assert_eq!(answer.rows(), wanted, "{text} {pair:?}");
                assert_eq!(
                    held.scans() - before,
                    1,
                    "the first of them alone is looked for"
                );
            }
        }
    }
}

#[test]
fn a_hop_goes_anywhere_among_what_was_just_written() {
    for (text, _) in BETWEEN {
        for pair in pairs() {
            let wanted = tied().gql(text, &pair).unwrap().rows().to_vec();
            let mut held = indexed().ready();
            let touched = "MATCH (p:Person) SET p.age = p.age + 0 RETURN COUNT(*) AS n NEXT";
            let (answer, _) = held.edit(&format!("{touched} {text}"), &pair).unwrap();
            assert_eq!(answer.rows(), wanted, "{text} {pair:?}");
        }
    }
}

#[test]
fn what_several_may_have_is_not_looked_for_before_a_hop() {
    let text = "MATCH (a:Person {name: $one})-[:KNOWS]->(b:Person {name: $other}) RETURN b.age";
    for ask in ASKS {
        let held = tied().indexed(["Person", "name"], Sharing::Many).ready();
        let _answer = ask(&held, text, &pairs().next().unwrap()).unwrap();
        assert_eq!(held.looks(), 1, "for where it begins alone");
    }
}

#[test]
fn a_hop_to_the_node_that_an_index_tells_of_lists_no_others() {
    let text = "MATCH (a:Person {name: $one})-[:KNOWS]->(b:Person {name: $other}) RETURN b.age";
    for pair in pairs() {
        for ask in ASKS {
            let held = indexed().ready();
            let before = held.sides();
            let _answer = ask(&held, text, &pair).unwrap();
            assert_eq!(held.sides() - before, 0, "{pair:?}");
        }
    }
}
