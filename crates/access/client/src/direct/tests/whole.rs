//! Queries that a shard answers by itself, for it holds all of the graph.

use futures_util::FutureExt as _;
use oleaph_gql::Value;
use oleaph_storage::Deadline;
use oleaph_storage::group::Slot;

use super::rows::Halves;
use crate::remote::{AsOf, Call, Look, Reply};

const SUM: &str = "MATCH (a:N)-[:R]->(b) RETURN sum(a.x + 2 * b.x) AS all";

/// A graph that the second shard holds all of: a hub, whose `x` is 1, and so
/// many nodes with an edge from it and one back.
fn star(spokes: usize) -> Halves {
    let halves = Halves::cut(Slot::new(0).unwrap().start().to_vec());
    let hub = halves.node(1, 1);
    let spokes: Vec<_> = (0..spokes).map(|_| halves.node(9, 2)).collect();
    for spoke in spokes {
        halves.edge(hub, spoke);
        halves.edge(spoke, hub);
    }
    halves.pass();
    halves
}

#[test]
fn a_shard_that_holds_all_of_the_graph_answers_in_one_call() {
    let halves = star(3);
    assert_eq!(halves.value(SUM), Value::Int64(3 * 5 + 3 * 4));
    assert_eq!(halves.trips(), [2]);
}

#[test]
fn a_query_that_takes_long_is_answered_apart_from_the_others() {
    let walks = "MATCH (a:N)-[:R]->(b)-[:R]->(c)-[:R]->(d) WHERE a.x = 1 \
                 RETURN count(ELEMENT_ID(b) = ELEMENT_ID(d)) AS all";
    let copied = [(100, 1..2), (300, 1..2)].map(|(spokes, trips)| (star(spokes), spokes, trips));
    // Whoever keeps the shard's writes waiting takes no more than so many rows.
    let kept = [(100, 1..2), (300, 2..100)]
        .map(|(spokes, trips)| (star(spokes).without_copies(), spokes, trips));
    for (halves, spokes, trips) in copied.into_iter().chain(kept) {
        let all = i64::try_from(spokes * spokes).unwrap();
        assert_eq!(halves.value(walks), Value::Int64(all));
        let made = halves.trips().len();
        assert!(trips.contains(&made), "{made} trips for {spokes}");
    }
}

#[test]
fn a_shard_that_was_split_says_so_and_each_answers_for_its_part() {
    let halves = Halves::new();
    let [a, b] = [(1, 1), (9, 10)].map(|(vgp, held)| halves.node(vgp, held));
    halves.edge(a, b);
    halves.pass();
    halves.forget();
    assert_eq!(halves.value(SUM), Value::Int64(21));
    let trips = halves.trips();
    assert_eq!(trips.first(), Some(&1), "it was thought to hold all");
    assert!(trips.contains(&2), "{trips:?}");
}

#[test]
fn bytes_that_are_no_question_fail() {
    let halves = star(1);
    for bytes in [vec![], vec![0xFF; 9]] {
        let looks = vec![Look::Query(bytes)];
        let call = Call::AsOf(AsOf::new(Deadline::from_millis(100), looks));
        let reply = halves.first(call);
        assert!(matches!(reply, Reply::Failed(_)), "{reply:?}");
    }
    let graph = crate::direct::Moment::now(&halves, oleaph_shard::SpaceId::DEFAULT);
    let sum = halves.query(SUM);
    assert!(sum.spread(&graph).now_or_never().unwrap().is_ok());
}
