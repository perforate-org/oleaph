//! How statements are answered, as `EXPLAIN` tells.

use super::client::{Asks, Client, over};
use super::fill;

#[test]
fn a_statement_is_explained_and_not_run() {
    over(126, async |server| {
        let mut client = Client::of(server).await;
        fill(&mut client).await;
        for (text, told) in [
            (
                "EXPLAIN SELECT v FROM t WHERE k = 2",
                "gives [QUERY PLAN:25], (Index Scan using t_pkey on t), (  Index Cond: (k = 2)), \
                 (  Filter: (t.k = 2)), EXPLAIN, idle",
            ),
            (
                "EXPLAIN (FORMAT JSON) SELECT v FROM t WHERE k = 2",
                "gives [QUERY PLAN:114], ([{\"Plan\":{\"Filter\":\"(t.k = 2)\",\
                 \"Index Cond\":\"(k = 2)\",\"Index Name\":\"t_pkey\",\
                 \"Node Type\":\"Index Scan\",\"Relation Name\":\"t\"}}]), EXPLAIN, idle",
            ),
            (
                "EXPLAIN (FORMAT JSON) SELECT v FROM t ORDER BY v",
                "gives [QUERY PLAN:114], ([{\"Plan\":{\"Node Type\":\"Sort\",\
                 \"Plans\":[{\"Node Type\":\"Seq Scan\",\"Relation Name\":\"t\"}],\
                 \"Sort Key\":[\"t.v\"]}}]), EXPLAIN, idle",
            ),
            (
                "EXPLAIN DELETE FROM t",
                "gives [QUERY PLAN:25], (Delete on t), (  ->  Seq Scan on t), EXPLAIN, idle",
            ),
            ("SELECT k FROM t", "gives [k:23], (1), (2), SELECT 2, idle"),
        ] {
            assert_eq!(client.sql(text).await, told, "{text}");
        }
    });
}

#[test]
fn a_statement_that_is_analyzed_runs() {
    over(127, async |server| {
        let mut client = Client::of(server).await;
        fill(&mut client).await;
        let text = "EXPLAIN ANALYZE DELETE FROM t WHERE k = 1 RETURNING v";
        let told = client.sql(text).await;
        let took = told.split_once("Execution Time: ").unwrap().1;
        let took = took.split_once(" ms").unwrap().0;
        assert!(took.parse::<f64>().unwrap() > 0.0, "{told}");
        let wanted = format!(
            "gives [QUERY PLAN:25], (Delete on t  (actual time={took}..{took} rows=1 loops=1)), \
             (  ->  Index Scan using t_pkey on t), (        Index Cond: (k = 1)), \
             (        Filter: (t.k = 1)), (Execution Time: {took} ms), EXPLAIN, idle"
        );
        assert_eq!(told, wanted);
        let as_json = "EXPLAIN (ANALYZE, FORMAT JSON) SELECT k FROM t";
        let answered = client.sql(as_json).await;
        assert!(
            answered.starts_with("gives [QUERY PLAN:114], ([{\"Execution Time\":"),
            "{answered}"
        );
        assert!(
            answered.contains("\"Actual Loops\":1,\"Actual Rows\":1,\"Actual Total Time\":"),
            "{answered}"
        );
    });
}

#[test]
fn what_is_explained_takes_parameters_and_its_columns_are_told() {
    over(128, async |server| {
        let mut client = Client::of(server).await;
        fill(&mut client).await;
        let asked = Asks::default().parse("", "EXPLAIN SELECT v FROM t WHERE k = $1", &[]);
        assert_eq!(
            client.told(asked.describe("S").sync()).await,
            "parsed, takes [23], gives [QUERY PLAN:25], idle"
        );
        let bound = Asks::default().bind(("", ""), &[Some("2")]).execute("", 0);
        // As `PostgreSQL` has it of a plan that is the same for any value.
        assert_eq!(
            client.told(bound.sync()).await,
            "bound, (Index Scan using t_pkey on t), (  Index Cond: (k = $1)), \
             (  Filter: (t.k = $1)), EXPLAIN, idle"
        );
        for (text, told) in [
            (
                "BEGIN; CREATE TABLE u (k INT PRIMARY KEY)",
                "BEGIN, CREATE TABLE, within",
            ),
            // What was declared before it in a transaction is known.
            (
                "EXPLAIN SELECT k FROM u WHERE k = 1",
                "gives [QUERY PLAN:25], (Index Scan using u_pkey on u), (  Index Cond: (k = 1)), \
                 (  Filter: (u.k = 1)), EXPLAIN, within",
            ),
            ("ROLLBACK", "ROLLBACK, idle"),
            (
                "EXPLAIN CREATE TABLE w (k INT PRIMARY KEY)",
                "error 42601, idle",
            ),
            ("EXPLAIN BEGIN", "error 0A000, idle"),
            ("EXPLAIN SELECT nothing FROM t", "error 42703, idle"),
        ] {
            assert_eq!(client.sql(text).await, told, "{text}");
        }
    });
}
