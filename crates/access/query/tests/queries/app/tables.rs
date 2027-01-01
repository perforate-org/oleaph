//! An app that asks SQL, of a graph on two shards.

use oleaph_client::{Direct, Error};
use oleaph_query::{Queries, Statement, Text, Value, frame, numbered};
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_sim::Cluster;
use oleaph_storage::{Access, Call, Interpreted};
use openraft_rt_sim::SimRuntime;

use super::{ENGINES, app, cluster, refused};
use crate::graph::HERE;

/// What each statement takes, by its parameters' order.
type Asked = (&'static str, &'static [&'static str]);

/// Statements, each of which goes on from what those before it left.
const EDITS: [Asked; 8] = [
    (
        "INSERT INTO shop (name, since) VALUES ($1, 2019), ($2, 2020), ('east', NULL)",
        &["north", "south"],
    ),
    (
        "INSERT INTO near (src, dst, metres) SELECT a._id, b._id, 5 FROM shop a, shop b \
         WHERE a.name = $1 AND b.name <> $1",
        &["north"],
    ),
    (
        "UPDATE shop SET since = since + 1 WHERE name = $1 RETURNING name, since",
        &["south"],
    ),
    (
        "UPDATE shop SET since = 1 WHERE since IS NULL AND name = $1 RETURNING since",
        &["east"],
    ),
    ("DELETE FROM near WHERE metres > 9", &[]),
    (
        "INSERT INTO shop (name, since) SELECT 'drawn', floor(random()) WHERE random() < 1 \
         RETURNING name, since",
        &[],
    ),
    ("INSERT INTO other (name) VALUES ($1)", &["undeclared"]),
    ("DELETE FROM other RETURNING name", &[]),
];

/// What tells how the tables are after [`EDITS`].
const LOOKS: [Asked; 5] = [
    ("SELECT name, since FROM shop ORDER BY name", &[]),
    ("SELECT since FROM shop WHERE name = $1", &["south"]),
    (
        "SELECT count(DISTINCT id) AS ids, max(low) AS low \
         FROM (SELECT gen_random_uuid() AS id, floor(random()) AS low FROM shop) s",
        &[],
    ),
    (
        "SELECT a.name, count(*) AS many, sum(n.metres) AS metres FROM near n \
         JOIN shop a ON a._id = n.src GROUP BY a.name",
        &[],
    ),
    (
        "SELECT at FROM GRAPH_TABLE (MATCH (a:shop)-[n:near]->(b:shop) WHERE a.name = 'north' \
         COLUMNS (b.name AS at)) t ORDER BY at",
        &[],
    ),
];

/// Declares the tables, as only a client may.
async fn declare(cluster: &Cluster) {
    let queries = Queries::new(cluster);
    for text in [
        "CREATE TABLE shop (name TEXT NOT NULL UNIQUE, since INT) STRICT",
        "CREATE EDGE TABLE near (FROM shop TO shop, metres INT NOT NULL)",
    ] {
        let _made = queries.sql(HERE, text, &[]).await.unwrap();
    }
}

fn values(given: &[&str]) -> Vec<Value> {
    given.iter().map(|&text| Value::Text(text.into())).collect()
}

/// What a call of the app's `procedure` with `args` comes to.
async fn call(
    cluster: &Cluster,
    (procedure, access): (&str, Access),
    args: Vec<Vec<u8>>,
) -> Result<Interpreted, Error> {
    let call = Call::app(app(), procedure.into(), Vec::new(), args).with_access(access);
    Direct::new(cluster).run_call(HERE, &call).await
}

/// `asked`, as the app's own procedures for SQL take it.
fn plain((text, given): Asked) -> Vec<Vec<u8>> {
    let all = std::iter::once(&text).chain(given);
    all.map(|arg| arg.as_bytes().to_vec()).collect()
}

/// The frame of `asked`.
fn framed((text, given): Asked) -> Vec<u8> {
    let mut frame = vec![14];
    frame.extend(u32::try_from(text.len()).unwrap().to_le_bytes());
    frame.extend_from_slice(text.as_bytes());
    frame.extend(Value::List(values(given)).to_binary_bytes().unwrap());
    let statement = Statement::new(Text::sql(text), numbered(values(given)));
    assert_eq!(Statement::decode(&frame), Ok(statement), "the same");
    frame
}

/// What the space itself answers to each of [`EDITS`] and [`LOOKS`].
async fn wanted(seed: u64) -> Vec<Interpreted> {
    let cluster = cluster(seed, "write-graph").await;
    declare(&cluster).await;
    let queries = Queries::new(&cluster);
    let mut answers = Vec::new();
    for (text, given) in EDITS.into_iter().chain(LOOKS) {
        let answer = queries.sql(HERE, text, &values(given)).await;
        let answer = answer.unwrap_or_else(|error| panic!("{text}: {error}"));
        answers.push(Interpreted::Replied(frame::answer(&answer).unwrap()));
    }
    answers
}

#[test]
fn an_app_answers_sql_as_the_space_does() {
    let wanted = SimRuntime::with_seed(91).block_on(wanted(91));
    let (edits, looks) = wanted.split_at(EDITS.len());
    SimRuntime::with_seed(91).block_on(async {
        for engine in ENGINES.into_iter().chain(["edit"]) {
            let cluster = cluster(91, "write-graph").await;
            declare(&cluster).await;
            let args = |asked| match engine {
                "edit" => plain(asked),
                _ => vec![framed(asked)],
            };
            for (asked, answer) in EDITS.into_iter().zip(edits) {
                let made = call(&cluster, (engine, Access::Write), args(asked)).await;
                assert_eq!(made.as_ref(), Ok(answer), "{engine}: {asked:?}");
            }
            let look = if engine == "edit" { "select" } else { engine };
            for (asked, answer) in LOOKS.into_iter().zip(looks) {
                let seen = call(&cluster, (look, Access::Read), args(asked)).await;
                assert_eq!(seen.as_ref(), Ok(answer), "{look}: {asked:?}");
            }
        }
    });
}

#[test]
fn the_statements_of_a_call_see_one_another_and_apply_together() {
    let wanted = SimRuntime::with_seed(92).block_on(wanted(92));
    SimRuntime::with_seed(92).block_on(async {
        for engine in ENGINES {
            let cluster = cluster(92, "write-graph").await;
            declare(&cluster).await;
            let all: Vec<_> = EDITS.into_iter().chain(LOOKS).map(framed).collect();
            let failing = [
                all.clone(),
                vec![framed(("INSERT INTO shop (since) VALUES (1)", &[]))],
            ];
            let said = refused(call(&cluster, (engine, Access::Write), failing.concat()).await);
            assert!(said.contains("may not be null"), "{engine}: {said}");
            let queries = Queries::new(&cluster);
            let left = queries.sql(HERE, "SELECT name FROM shop", &[]).await;
            assert!(left.unwrap().rows().is_empty(), "none applied");
            let made = call(&cluster, (engine, Access::Write), all).await;
            assert_eq!(made.as_ref().ok(), wanted.last(), "{engine}");
        }
    });
}

#[test]
fn an_app_is_told_why_a_statement_has_no_answer() {
    SimRuntime::with_seed(93).block_on(async {
        let cluster = cluster(93, "write-graph").await;
        declare(&cluster).await;
        let made = "INSERT INTO shop (name) VALUES ('north')";
        for (asked, access, why) in [
            (made, Access::Read, "may not write"),
            ("SELECT", Access::Write, "syntax error at end of input"),
            ("SELECT nothing FROM shop", Access::Read, "nothing"),
            (
                "CREATE TABLE more (name TEXT)",
                Access::Write,
                "goes by itself",
            ),
        ] {
            for engine in ENGINES {
                let args = vec![framed((asked, &[]))];
                let said = refused(call(&cluster, (engine, access), args).await);
                assert!(said.contains(why), "{engine}: {asked}: {said}");
            }
        }
        let twice = vec![framed((made, &[])); 2];
        let said = refused(call(&cluster, (ENGINES[0], Access::Write), twice).await);
        assert!(said.contains("only one may"), "{said}");
    });
}
