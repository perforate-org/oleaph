//! Queries that are stopped on their way.

use std::collections::BTreeMap;
use std::time::Duration;

use oleaph_client::Shards as _;
use oleaph_query::{Queries, Stop, Text, Unanswered, Value};

use super::super::{Asked, over};
use crate::graph::HERE;

/// What is stopped is not made, wherever it was, and what is made is answered.
//= docs/postgresql.md#settings
//# nothing of it is changed
#[test]
fn a_change_that_is_stopped_is_made_whole_or_not_at_all() {
    over(805, async |cluster| {
        let asked = Asked(cluster);
        asked
            .does("CREATE TABLE kept (id INT PRIMARY KEY, n INT)")
            .await;
        asked.does("INSERT INTO kept VALUES (1, 0)").await;
        let (mut made, mut stopped) = (0_i64, 0);
        let (known, given) = (Queries::new(cluster), BTreeMap::new());
        for micros in (0..60).map(|step| step * 100) {
            // One that knows the tables, and one that reads them first.
            for queries in [&known, &Queries::new(cluster)] {
                let text = Text::sql("UPDATE kept SET n = n + 1");
                let stop = Stop::once(cluster.pause(Duration::from_micros(micros)));
                match queries.ask_until(HERE, text, &given, stop).await {
                    Ok(_) => made += 1,
                    Err(Unanswered::Stopped) => stopped += 1,
                    Err(other) => panic!("after {micros} us: {other}"),
                }
                let rows = asked.sql("SELECT n FROM kept").await;
                assert_eq!(rows, [[Value::Int32(i32::try_from(made).unwrap())]]);
            }
        }
        assert!(made > 0 && stopped > 0, "{made} made, {stopped} stopped");
    });
}
