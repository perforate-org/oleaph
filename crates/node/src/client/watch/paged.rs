//! What a space logged, as the console in the browser shows it.

use oleaph_logs::Entry;
use serde::Serialize;

use super::said::Gathered;

/// The calls that nodes told of, the last first, and what is missing.
#[derive(Debug, Serialize)]
pub struct Paged {
    /// The apps that have logs, whether or not they were asked for, and
    /// `@database` when it has.
    apps: Vec<String>,
    calls: Vec<Call>,
    /// What each node lacks, or why it told nothing.
    missing: Vec<String>,
}

/// A call of an app, and the nodes that it ran on.
#[derive(Debug, Serialize)]
struct Call {
    app: String,
    nodes: Vec<String>,
    #[serde(flatten)]
    entry: Entry,
}

impl From<&Gathered> for Paged {
    fn from(gathered: &Gathered) -> Self {
        let calls = gathered.each().map(|(app, entry, nodes)| Call {
            app: app.to_string(),
            nodes: nodes.iter().map(|node| node.get().to_string()).collect(),
            entry: entry.clone(),
        });
        let mut calls: Vec<Call> = calls.collect();
        calls.reverse();
        Self {
            apps: gathered.sources().map(ToString::to_string).collect(),
            calls,
            missing: gathered.missing(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use oleaph_consensus::NodeId;
    use oleaph_logs::{
        Effort, Entry, Found, Level, Lines, Moment, Outcome, RequestId, Trigger, Work,
    };
    use serde_json::json;

    use super::{Gathered, Paged};
    use crate::client::watch::asking::Untold;

    //= docs/browser.md#what-it-shows
    //# all nodes that answer, the last first
    #[test]
    fn the_last_call_comes_first_with_all_that_is_known_of_it() {
        let mut lines = Lines::NONE;
        lines.push(Level::Warn, "low");
        let work = |trigger, asked| Work::new([0xAB; 32], trigger, asked);
        let number = RequestId::hashed([1; 16]);
        let paid = Entry::new(
            Moment::from_millis(5),
            work(Trigger::Http, "/pay"),
            Outcome::Answered(500),
            lines,
        );
        let paid = paid.of(number).on(3).costing(Duration::from_micros(7), 1);
        let failed = Outcome::Failed("no stock".to_owned());
        let at = Moment::from_millis(9);
        let sold = Entry::new(at, work(Trigger::Procedure, "sell"), failed, Lines::NONE);
        let found = Found::from(vec![paid, sold.of(number)]);
        let lost = Outcome::Failed("22012 division_by_zero".to_owned());
        let sql = Entry::new(
            Moment::from_millis(10),
            Work::statement(Trigger::Sql, "SELECT ? / ?"),
            lost,
            Lines::NONE,
        );
        let read = Effort::reading(4)
            .waiting(Duration::from_micros(3))
            .by(["by_a"]);
        let database = Found::from(vec![sql.of(number).after(read).times(7)]);
        let mut gathered = Gathered::default();
        let told = vec![
            ("@database".parse().unwrap(), database),
            ("site".parse().unwrap(), Found::default()),
            ("shop".parse().unwrap(), found),
        ];
        gathered.take(NodeId::new(2), Ok(told));
        gathered.take(NodeId::new(4), Err(Untold::Silent("timed out".to_owned())));
        let request = number.to_string();
        let expected = json!({
            "apps": ["shop", "site", "@database"],
            "calls": [
                {
                    "at": 10, "app": "@database", "trigger": "sql", "asked": "SELECT ? / ?",
                    "status": null, "rows": null, "failed": "22012 division_by_zero", "level": "error",
                    "request": request, "shard": null, "version": null,
                    "took": 0,
                    "effort": {"waited": 3, "read": 4, "indexes": ["by_a"]},
                    "times": 7, "nodes": ["2"], "printed": 0, "lines": [],
                },
                {
                    "at": 9, "app": "shop", "trigger": "procedure", "asked": "sell",
                    "status": null, "rows": null, "failed": "no stock", "level": "error",
                    "request": request, "shard": "0", "version": "abababababab",
                    "took": 0, "effort": null, "times": 1, "nodes": ["2"], "printed": 0, "lines": [],
                },
                {
                    "at": 5, "app": "shop", "trigger": "http", "asked": "/pay",
                    "status": 500, "rows": null, "failed": null, "level": "error",
                    "request": request, "shard": "3", "version": "abababababab",
                    "took": 7, "effort": null, "times": 1, "nodes": ["2"], "printed": 1,
                    "lines": [{ "number": 0, "level": "warn", "text": "low" }],
                },
            ],
            "missing": ["n4 did not answer: timed out"],
        });
        assert_eq!(
            serde_json::to_value(Paged::from(&gathered)).unwrap(),
            expected
        );
    }
}
