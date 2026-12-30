//! Shows how often the statements that a space was asked were asked of every
//! node, how long they took and how they ended.

use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::time::Duration;

use oleaph_client::Client;
use oleaph_join::resolve;
use oleaph_logs::plain;
use oleaph_meta::SpaceName;
use oleaph_net::{Quic, Wall};
use oleaph_shard::SpaceId;
use oleaph_statements::{Statement, Summary};
use tokio::io::{AsyncWriteExt as _, stderr};

use super::asking::{Asking, Silence};
use super::logs::now;
use super::question::{Counted, Counting, Inquiry, Revealing};
use crate::NodeError;
use crate::args::looking::{Asks, Counting as Looking, Order, Shown};
use crate::chores::install::Unrecorded;

/// What is over each column but the last, which is the statement.
const COLUMNS: [&str; 8] = [
    "COUNT", "FAILED", "ROWS", "TOTAL", "MEAN", "P95", "LONGEST", "IN",
];

/// The statements that `looking` asks for, as text. What is missing from it is
/// told on stderr.
///
/// # Errors
///
/// When it cannot join the cluster, the cluster has no such space, or this
/// client controls it on none of its nodes.
pub async fn show(looking: &Looking) -> Result<String, NodeError> {
    let (entry, name) = (looking.joining().entry(), looking.joining().space());
    let (endpoint, client) = entry.join().await?;
    let space = resolve(&client, name).await?;
    let asking = Asking::of(entry.introduced(&endpoint)?, &client, space);
    let (told, silence) = tell(&asking, (space, name.clone()), looking.asks()).await;
    if silence.is_barred() {
        return Err(Unrecorded::Uncontrolled(name.clone()).into());
    }
    for line in silence.lines() {
        let line = format!("oleaph: {line}\n");
        stderr().write_all(line.as_bytes()).await?;
    }
    Ok(told)
}

/// What `asks` asks for of the statements of the space `named` by its id and
/// name, as every node that `client` knows of tells of them through `quic`, a
/// node's own.
pub(crate) async fn look(
    quic: Quic,
    client: &Client<Quic, Wall>,
    named: (SpaceId, SpaceName),
    asks: Asks,
) -> String {
    let asking = Asking::of(quic, client, named.0);
    let (told, silence) = tell(&asking, named, asks).await;
    let lines = std::iter::once(told).chain(silence.lines());
    let lines: Vec<String> = lines.collect();
    lines.join("\n")
}

/// What comes of `asks`, which the nodes that `asking` asks are asked of the
/// space `named` by its id and name, and why some told nothing.
async fn tell(
    asking: &Asking,
    (space, name): (SpaceId, SpaceName),
    asks: Asks,
) -> (String, Silence) {
    let lasting = match asks {
        Asks::Shown(shown) => {
            let (summed, silence) = summed(asking, (space, name), shown).await;
            return (summed.table(shown), silence);
        }
        Asks::Values(lasting) => lasting,
    };
    let mut silence = Silence::default();
    let revealing = Inquiry::Values(Revealing::new((space, Some(name)), lasting));
    for (node, told) in asking.ask::<(Statement, Summary)>(&revealing).await {
        if let Err(untold) = told {
            silence.add(node, untold);
        }
    }
    let told = if lasting.is_zero() {
        "ok: values are not noted".to_owned()
    } else {
        format!("ok: values are noted for {}s", lasting.as_secs())
    };
    (told, silence)
}

/// What the nodes that `asking` asks counted of the space `named` by its id and
/// name, added up, and why some told nothing.
async fn summed(
    asking: &Asking,
    (space, name): (SpaceId, SpaceName),
    shown: Shown,
) -> (Summed, Silence) {
    let counting = Counting::new((space, Some(name)), shown.since(now()));
    let (mut summed, mut silence) = (Summed::default(), Silence::default());
    for (node, told) in asking.ask(&Inquiry::Statements(counting)).await {
        match told {
            Ok(counted) => summed.add(counted),
            Err(untold) => silence.add(node, untold),
        }
    }
    (summed, silence)
}

/// What the nodes counted, added up.
#[derive(Debug, Default)]
struct Summed(BTreeMap<Statement, Summary>);

impl Summed {
    /// Adds what a node counted.
    fn add(&mut self, counted: Counted) {
        for (statement, summary) in counted {
            self.0.entry(statement).or_default().add(&summary);
        }
    }

    /// Those that `shown` asks for, a line for each.
    fn table(&self, shown: Shown) -> String {
        let mut all: Vec<_> = self.0.iter().collect();
        if shown.order() == Order::Failed {
            all.retain(|(_, summary)| summary.failed() > 0);
        }
        all.sort_by_key(|(_, summary)| Reverse(rank(summary, shown.order())));
        all.truncate(shown.most());
        if all.is_empty() {
            return "ok: the space was asked nothing like that".to_owned();
        }
        let rows: Vec<_> = all
            .into_iter()
            .map(|(statement, summary)| (cells(statement, summary), plain(statement.text())))
            .collect();
        let heading = COLUMNS.map(str::to_owned);
        let mut widths = heading.each_ref().map(String::len);
        for (cells, _) in &rows {
            for (width, cell) in widths.iter_mut().zip(cells) {
                *width = cell.chars().count().max(*width);
            }
        }
        let line = |(cells, text): (&[String; 8], &str)| {
            let cells = cells.iter().zip(widths);
            let cells = cells.map(|(cell, width)| format!("{cell:>width$}  "));
            cells.collect::<String>() + text
        };
        let rows = rows.iter().map(|(cells, text)| (cells, text.as_ref()));
        let lines = std::iter::once((&heading, "STATEMENT"))
            .chain(rows)
            .map(line);
        lines.collect::<Vec<_>>().join("\n")
    }
}

/// What `summary` is sorted by in `order`.
fn rank(summary: &Summary, order: Order) -> u128 {
    match order {
        Order::Total => summary.total().as_micros(),
        Order::Count => summary.count().into(),
        Order::Mean => summary.mean().as_micros(),
        Order::Longest => summary.longest().as_micros(),
        Order::Failed => summary.failed().into(),
    }
}

/// What is under [`COLUMNS`] for `statement`.
fn cells(statement: &Statement, summary: &Summary) -> [String; 8] {
    [
        summary.count().to_string(),
        summary.failed().to_string(),
        summary.rows().to_string(),
        time(summary.total()),
        time(summary.mean()),
        time(summary.within(95)),
        time(summary.longest()),
        statement.language().name().to_owned(),
    ]
}

/// `took`, to three digits.
fn time(took: Duration) -> String {
    let micros = took.as_micros();
    // A second of these is a millisecond of that.
    let millis = took.saturating_mul(1_000).as_secs_f64();
    let seconds = took.as_secs_f64();
    match micros {
        0..1_000 => format!("{micros}µs"),
        1_000..10_000 => format!("{millis:.2}ms"),
        10_000..100_000 => format!("{millis:.1}ms"),
        100_000..1_000_000 => format!("{millis:.0}ms"),
        1_000_000..10_000_000 => format!("{seconds:.2}s"),
        10_000_000..100_000_000 => format!("{seconds:.1}s"),
        _ => format!("{seconds:.0}s"),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::{Duration, SystemTime};

    use oleaph_logs::{Limits, Logs};
    use oleaph_statements::{Ended, Language, Statements};

    use super::{Counted, Summed, time};
    use crate::args::looking::{Asks, Shown};

    /// What a node counted that was asked `asked`, each with how it ended.
    fn counted(asked: &[(&str, Ended)]) -> Counted {
        let dir = tempfile::tempdir().unwrap();
        let logs = Logs::open(dir.path().join("logs"), Limits::default()).unwrap();
        let statements = Statements::open(dir.path(), &Arc::new(logs)).unwrap();
        for (text, ended) in asked {
            statements
                .begin(1, (Language::Sql, text))
                .end(ended.clone());
        }
        // Far from now.
        let until = SystemTime::UNIX_EPOCH
            .checked_add(Duration::from_secs(1 << 40))
            .unwrap();
        statements.asked(1, SystemTime::UNIX_EPOCH..=until).unwrap()
    }

    fn shown(line: &str) -> Shown {
        let words: Vec<_> = line.split_whitespace().collect();
        let Some(Asks::Shown(shown)) = Asks::parse(&words) else {
            panic!("nothing is shown: {line}");
        };
        shown
    }

    //= docs/queries.md#see-what-costs-time
    //# how often each statement was asked on all nodes together
    #[test]
    fn what_all_nodes_counted_is_one_line_for_each_statement() {
        let mut summed = Summed::default();
        let (one, none) = (Ended::Answered(1), Ended::Failed("57014".into()));
        let here = counted(&[
            ("SELECT 1", one.clone()),
            ("DELETE a", none),
            ("SELECT 2", one.clone()),
        ]);
        summed.add(here);
        summed.add(counted(&[("SELECT 3", one)]));
        let table = summed.table(shown("--by count"));
        let lines: Vec<Vec<&str>> = table
            .lines()
            .map(|line| line.split_whitespace().collect())
            .collect();
        assert_eq!(lines.len(), 3, "{table}");
        assert_eq!(lines[0][..3], ["COUNT", "FAILED", "ROWS"]);
        assert_eq!(lines[1][..3], ["3", "0", "3"]);
        assert_eq!(lines[1][7..], ["sql", "SELECT", "?"]);
        assert_eq!(lines[2][..3], ["1", "1", "0"]);
        assert_eq!(lines[2][7..], ["sql", "DELETE", "a"]);
        let ends = |line: &str| line.find("ql").or_else(|| line.find("IN "));
        assert_eq!(
            ends(table.lines().nth(1).unwrap()),
            ends(table.lines().nth(2).unwrap())
        );
        assert_eq!(
            summed.table(shown("--by count --most 1")).lines().count(),
            2
        );
        let failed = summed.table(shown("--by failed"));
        assert_eq!(failed.lines().count(), 2, "{failed}");
        assert!(failed.ends_with("DELETE a"), "{failed}");
        let empty = Summed::default().table(shown(""));
        assert_eq!(empty, "ok: the space was asked nothing like that");
    }

    #[test]
    fn a_time_has_three_digits() {
        for (micros, told) in [
            (0, "0µs"),
            (999, "999µs"),
            (1_234, "1.23ms"),
            (12_340, "12.3ms"),
            (123_400, "123ms"),
            (1_234_000, "1.23s"),
            (12_340_000, "12.3s"),
            (123_400_000, "123s"),
        ] {
            assert_eq!(time(Duration::from_micros(micros)), told);
        }
    }
}
