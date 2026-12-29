//! What a GQL query costs whoever asks it of a running cluster, and which
//! part of that its shards take.
//!
//! ```sh
//! cargo bench -p oleaph-query --bench gql -- <client dir> <id>=<addr>,<key> \
//!     [nodes=20000] [degree=10] [seconds=3] [only=Id,TwoHops] [load=1] [text=<GQL>] \
//!     [grant='MATCH ON GRAPH CURRENT_GRAPH NODES *;...'] [part=all|<age>] [notes=0] \
//!     [keeps=owner] [also='owner, no;open, no']
//! ```
//!
//! A cluster splits a shard that is busy or large on its own, which changes
//! what is measured: have its nodes run with `--split-busier` and
//! `--split-above` out of reach.
//!
//! It adds a graph of people to the default space, which is to be empty
//! at first; `load=0` asks the one that an earlier run added. Everyone
//! follows `degree` others by edges without properties, and knows as many by
//! edges with one. One client then asks one query after another, each of
//! another person. `Set`, `Link`, `Make`, `Tie`, `Acyclic` and `Merge` change the
//! graph, and are asked where `only` names them. `Acyclic` adds an edge as `Tie`
//! does, unless it closes a cycle; `Merge` makes one of two people, of whom it
//! soon runs out. `text` is one more query to ask, of `$a` and `$name`.
//! `grant` has the client ask as anyone may, who sees what was granted to
//! everyone: nothing more when it is empty, and what it says, one permit after
//! another, otherwise. `part` has it ask in a part of the graph: the people, or
//! those of an age or more, and the edges between them. `notes` adds as many
//! texts, with an index of their words, each of one of 100 owners; `Words` and
//! `Score`, asked where `only` names them, are of these. The index of the words
//! keeps the columns that `keeps` names besides. Half of the notes are open.
//! `also` names the columns of more indexes of them.
//!
//! Beside how long the client waits for its answer, it tells of each query:
//!
//! - `plan`: how long its text takes to become a plan, by itself, once a text
//!   like it was parsed before. The client does so once for a query, and a
//!   shard again for each part of it that it is sent;
//! - `calls`: how many it makes of shards;
//! - `waits`: how long at least one of them is on its way, the network and the
//!   shard together;
//! - `rows`: how many rows the answer has.
#![expect(
    clippy::print_stdout,
    clippy::expect_used,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::as_conversions,
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::float_arithmetic,
    reason = "a benchmark: a failure should stop it, and its sums are small"
)]

use std::collections::BTreeMap;
use std::hint::black_box;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use oleaph_client::{Call, Client, Reply, Shards};
use oleaph_gql::{Comparison, Parsed, Query, Statement, SubGraph, Test, Text};
use oleaph_join::{Entry, peer};
use oleaph_meta::Assurance;
use oleaph_net::{Quic, Wall};
use oleaph_query::{Catalog, Catalogs, Name, Queries, Value};
use oleaph_sdk::{Direction, EdgeLabel, Graph, NodeId, Step};
use oleaph_shard::{Shard, ShardId, SpaceId};
use oleaph_storage::{Deadline, TxnId};

use {
    futures_util as _, lara_graph as _, oleaph_codec as _, oleaph_crypto as _, oleaph_data as _,
    oleaph_graph as _, oleaph_raft as _, oleaph_sim as _, oleaph_wasm as _, openraft_rt_sim as _,
    thiserror as _, wasm_encoder as _,
};

const HERE: SpaceId = SpaceId::DEFAULT;

/// How many nodes, or edges with properties, one query adds.
const AT_ONCE: usize = 500;

/// The queries that change the graph, which are only asked by name.
const EDITS: [(&str, &str); 6] = [
    ("Set", "MATCH (a) WHERE ELEMENT_ID(a) = $a SET a.seen = 1"),
    (
        "Link",
        "MATCH (a) WHERE ELEMENT_ID(a) = $a INSERT (a)-[:LIKES]->(a)",
    ),
    ("Make", "INSERT (:Note {of: $name})"),
    (
        "Tie",
        "MATCH (a) WHERE ELEMENT_ID(a) = $a MATCH (b) WHERE ELEMENT_ID(b) = $b \
         INSERT (a)-[:TIED]->(b)",
    ),
    (
        "Acyclic",
        "MATCH (a) WHERE ELEMENT_ID(a) = $a MATCH (b) WHERE ELEMENT_ID(b) = $b \
         OPTIONAL MATCH back = ANY SHORTEST (b)-[:HOLDS]->*(a) FILTER back IS NULL \
         INSERT (a)-[:HOLDS]->(b)",
    ),
    (
        "Merge",
        "MATCH (a) WHERE ELEMENT_ID(a) = $a MATCH (b) WHERE ELEMENT_ID(b) = $b \
         CALL merge_nodes(a, b)",
    ),
];

/// The queries of how well notes go with `$words`, only asked by name.
const NOTED: [(&str, &str); 2] = [
    (
        "Words",
        "MATCH (n:note) WHERE text_score(n.says, $words) > 0 \
         RETURN n.no ORDER BY text_score(n.says, $words) DESC LIMIT 10",
    ),
    (
        "Score",
        "MATCH (n:note {no: $name}) RETURN text_score(n.says, $words)",
    ),
];

/// How often a query is parsed and planned to tell how long that takes.
const PLANS: u32 = 200;

/// The queries, of the person `$a` or of the one called `$name`, and of
/// another, `$b`.
const QUERIES: [(&str, &str); 13] = [
    (
        "Id",
        "MATCH (a) WHERE ELEMENT_ID(a) = $a RETURN ELEMENT_ID(a) AS id",
    ),
    (
        "Property",
        "MATCH (a) WHERE ELEMENT_ID(a) = $a RETURN a.name",
    ),
    ("Indexed", "MATCH (a:Person {name: $name}) RETURN a.age"),
    (
        "OneHop",
        "MATCH (a)-[:FOLLOWS]->(b) WHERE ELEMENT_ID(a) = $a RETURN ELEMENT_ID(b) AS id",
    ),
    (
        "OneHopNames",
        "MATCH (a)-[:FOLLOWS]->(b) WHERE ELEMENT_ID(a) = $a RETURN b.name, b.age",
    ),
    (
        "OneHopEdges",
        "MATCH (a)-[k:KNOWS]->(b) WHERE ELEMENT_ID(a) = $a RETURN ELEMENT_ID(b) AS id, k.since",
    ),
    (
        "TwoHops",
        "MATCH (a)-[:FOLLOWS]->()-[:FOLLOWS]->(c) WHERE ELEMENT_ID(a) = $a \
         RETURN ELEMENT_ID(c) AS id",
    ),
    (
        "TwoHopsAny",
        "MATCH (a)-[:FOLLOWS]->{2}(c) WHERE ELEMENT_ID(a) = $a RETURN ELEMENT_ID(c) AS id",
    ),
    (
        "TwoHopsOlder",
        "MATCH (a)-[:FOLLOWS]->()-[:FOLLOWS]->(c) WHERE ELEMENT_ID(a) = $a AND c.age > 40 \
         RETURN c.name, c.age ORDER BY c.age DESC LIMIT 10",
    ),
    (
        "TwoHopsEdges",
        "MATCH (a)-[j:KNOWS]->()-[k:KNOWS]->(c) WHERE ELEMENT_ID(a) = $a AND k.since > 2010 \
         RETURN count(*) AS n",
    ),
    (
        "ThreeHops",
        "MATCH (a)-[:FOLLOWS]->()-[:FOLLOWS]->()-[:FOLLOWS]->(d) WHERE ELEMENT_ID(a) = $a \
         RETURN count(*) AS n",
    ),
    (
        "ThreeHopsAny",
        "MATCH (a)-[:FOLLOWS]->{3}(d) WHERE ELEMENT_ID(a) = $a RETURN count(*) AS n",
    ),
    (
        "Shortest",
        "MATCH p = ANY SHORTEST (a)-[:FOLLOWS]->*(b) \
         WHERE ELEMENT_ID(a) = $a AND ELEMENT_ID(b) = $b RETURN path_length(p) AS n",
    ),
];

/// Numbers at random, the same from the same seed (splitmix64).
#[derive(Debug, Clone)]
struct Dice(u64);

impl Dice {
    const fn below(&mut self, end: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        (z ^ (z >> 31)) % end
    }
}

/// The calls that were made, and how long one or more were on their way.
#[derive(Debug, Default, Clone, Copy)]
struct Calls {
    made: u64,
    away: u64,
    since: Option<Instant>,
    waited: Duration,
}

/// Shards that note the calls made of them.
struct Noted {
    shards: Client<Quic, Wall>,
    calls: Mutex<Calls>,
}

impl Noted {
    fn note<T>(&self, change: impl FnOnce(&mut Calls) -> T) -> T {
        change(&mut self.calls.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl Shards for Noted {
    fn locate(&self, space: SpaceId, key: &[u8]) -> Option<ShardId> {
        self.shards.locate(space, key)
    }

    fn located(&self, space: SpaceId, key: &[u8]) -> Option<Shard> {
        self.shards.located(space, key)
    }

    fn assurance(&self, space: SpaceId) -> Option<Assurance> {
        self.shards.assurance(space)
    }

    async fn refresh(&self) -> Vec<Shard> {
        self.shards.refresh().await
    }

    async fn call(&self, shard: ShardId, call: Call) -> Option<Reply> {
        self.note(|calls| {
            calls.made += 1;
            calls.away += 1;
            let _: &mut Instant = calls.since.get_or_insert_with(Instant::now);
        });
        let reply = self.shards.call(shard, call).await;
        self.note(|calls| {
            calls.away -= 1;
            if calls.away == 0 {
                let since = calls.since.take();
                calls.waited += since.map_or(Duration::ZERO, |since| since.elapsed());
            }
        });
        reply
    }

    fn now(&self) -> Deadline {
        self.shards.now()
    }

    async fn pause(&self, length: Duration) {
        self.shards.pause(length).await;
    }

    fn next_txn(&self) -> TxnId {
        self.shards.next_txn()
    }
}

/// The id of the node that `value` says.
fn id(value: &Value) -> u64 {
    let id = value.as_u128().expect("an id");
    u64::try_from(id).expect("an id")
}

const fn node(id: u64) -> NodeId {
    NodeId::new((id >> 32) as u16, id as u32)
}

/// Parameters by name.
fn parameters<const N: usize>(named: [(&str, Value); N]) -> BTreeMap<String, Value> {
    named.map(|(name, value)| (name.to_owned(), value)).into()
}

fn list(values: impl Iterator<Item = u64>) -> Value {
    Value::List(values.map(Value::Uint64).collect())
}

/// Adds `nodes` people, who each follow and know `degree` others.
async fn load(queries: &Queries<'_, Noted>, nodes: u64, degree: u64) {
    let started = Instant::now();
    let ask = async |text, given: BTreeMap<String, Value>| {
        queries.gql(HERE, text, &given).await.expect("a change")
    };
    let mut ids = Vec::new();
    for first in (0..nodes).step_by(AT_ONCE) {
        let some = list(first..nodes.min(first + AT_ONCE as u64));
        let text = "FOR i IN $some INSERT (p:Person {name: i, age: MOD(i, 80)}) \
                    RETURN ELEMENT_ID(p) AS id";
        let added = ask(text, parameters([("some", some)])).await;
        ids.extend(added.rows().iter().map(|row| id(&row[0])));
    }
    let index = "CREATE INDEX named FOR (p:Person) ON (p.name)";
    let _made = ask(index, BTreeMap::new()).await;
    println!("{} nodes in {:.1?}", ids.len(), started.elapsed());

    let mut dice = Dice(1);
    let mut any = || ids[dice.below(nodes) as usize];
    let ends = |id: &u64| (0..degree).map(|_| (*id, any())).collect::<Vec<_>>();
    let edges: Vec<_> = ids.iter().flat_map(ends).collect();
    let link = "FOR e IN $edges MATCH (a) WHERE ELEMENT_ID(a) = e.source \
                 MATCH (b) WHERE ELEMENT_ID(b) = e.target \
                 INSERT (a)-[:FOLLOWS]->(b), (a)-[:KNOWS {since: e.since}]->(b)";
    for some in edges.chunks(AT_ONCE) {
        let edge = |(at, (a, b)): (u64, &(u64, u64))| {
            let fields = [("source", *a), ("target", *b), ("since", 2_000 + at % 25)];
            let fields = fields.map(|(name, value)| (name.to_owned(), Value::Uint64(value)));
            Value::Record(fields.into())
        };
        let linked = Value::List((0..).zip(some).map(edge).collect());
        let _added = ask(link, parameters([("edges", linked)])).await;
    }
    println!(
        "{} edges of each kind in {:.1?}",
        edges.len(),
        started.elapsed()
    );
}

/// A word at random, of which few are in many texts and many in few.
fn word(dice: &mut Dice) -> String {
    let below = 1 + dice.below(20_000);
    format!("w{}", dice.below(below))
}

/// Adds `notes` texts of 50 words, and an index of these.
async fn write(queries: &Queries<'_, Noted>, notes: u64) {
    let started = Instant::now();
    let mut dice = Dice(3);
    let ask = async |text, given: BTreeMap<String, Value>| {
        queries.gql(HERE, text, &given).await.expect("a change")
    };
    let table = "CREATE TABLE note (no BIGINT, owner BIGINT, open BOOLEAN, says TEXT)";
    let _made = queries.sql(HERE, table, &[]).await.expect("a table");
    for first in (0..notes).step_by(AT_ONCE) {
        let mut says = || {
            let words: Vec<_> = (0..50).map(|_| word(&mut dice)).collect();
            Value::Text(words.join(" "))
        };
        let note = |no: u64| {
            let fields = [("no", Value::Int64(no.cast_signed())), ("says", says())];
            let fields = fields.map(|(name, value)| (name.to_owned(), value));
            Value::Record(fields.into())
        };
        let some = (first..notes.min(first + AT_ONCE as u64)).map(note);
        let some = Value::List(some.collect());
        let text = "FOR n IN $some INSERT (:note {no: n.no, owner: MOD(n.no, 100), \
                    open: MOD(n.no, 2) = 0, says: n.says})";
        let _added = ask(text, parameters([("some", some)])).await;
    }
    let mut words = "CREATE INDEX said ON note USING bm25 (says)".to_owned();
    if let Some(kept) = set("keeps") {
        words.extend([" INCLUDE (", &kept, ")"]);
    }
    for index in [
        "CREATE INDEX numbered ON note (no)",
        "CREATE INDEX owned ON note (owner)",
        &words,
    ] {
        let _built = queries.sql(HERE, index, &[]).await.expect("an index");
    }
    let also = set("also").unwrap_or_default();
    for (at, by) in also.split(';').filter(|by| !by.is_empty()).enumerate() {
        let index = format!("CREATE INDEX also{at} ON note ({by})");
        let _built = queries.sql(HERE, &index, &[]).await.expect("an index");
    }
    println!("{notes} notes in {:.1?}", started.elapsed());
}

fn follows(catalog: &Catalog) -> EdgeLabel {
    let name = Name::new("FOLLOWS").expect("a name");
    catalog.edge_label(&name).expect("a label")
}

/// The ids and names of some people.
async fn people(queries: &Queries<'_, Noted>, nodes: u64) -> Vec<(u64, Value)> {
    let text = "FOR i IN $some MATCH (p:Person {name: i}) RETURN ELEMENT_ID(p) AS id, p.name";
    let mut dice = Dice(7);
    let some = list((0..1_000).map(|_| dice.below(nodes)));
    let given = parameters([("some", some)]);
    let answer = queries.gql(HERE, text, &given).await.expect("people");
    let rows = answer.rows().iter();
    rows.map(|row| (id(&row[0]), row[1].clone())).collect()
}

/// How long `work` takes, in microseconds, on average.
fn each<T>(work: impl Fn() -> T) -> f64 {
    let started = Instant::now();
    for _ in 0..PLANS {
        let _done = black_box(work());
    }
    started.elapsed().as_secs_f64() * 1e6 / f64::from(PLANS)
}

/// What was seen of many queries of one kind.
#[derive(Default)]
struct Seen {
    took: Vec<f64>,
    rows: usize,
}

impl Seen {
    /// Its line, for `calls` made meanwhile.
    fn print(mut self, name: &str, calls: Calls, plan: f64) {
        self.took.sort_unstable_by(f64::total_cmp);
        let count = self.took.len() as f64;
        let at = |share: f64| self.took[((count - 1.0) * share) as usize];
        println!(
            "{name:<14}{:>9.0}{:>9.0}{:>9.0}{plan:>8.0}{:>7.1}{:>9.0}{:>8.1}",
            at(0.5),
            at(0.99),
            self.took.iter().sum::<f64>() / count,
            calls.made as f64 / count,
            calls.waited.as_secs_f64() * 1e6 / count,
            self.rows as f64 / count,
        );
    }
}

/// Has `ask` ask of one person after another for `lasting`; it says how many
/// rows it was told.
async fn asked(
    shards: &Noted,
    people: &[(u64, Value)],
    lasting: Duration,
    ask: impl AsyncFn(&(u64, Value)) -> usize,
) -> (Seen, Calls) {
    // Names are learned, and connections made, before it counts.
    for person in people.iter().take(50) {
        let _rows = ask(person).await;
    }
    shards.note(|calls| *calls = Calls::default());
    let mut seen = Seen::default();
    let until = Instant::now() + lasting;
    for person in people.iter().cycle() {
        let started = Instant::now();
        if started > until {
            break;
        }
        seen.rows += ask(person).await;
        seen.took.push(started.elapsed().as_secs_f64() * 1e6);
    }
    (seen, shards.note(|calls| *calls))
}

/// What the command line sets as `name=<what>`.
fn set(name: &str) -> Option<String> {
    std::env::args().find_map(|arg| Some(arg.strip_prefix(name)?.strip_prefix('=')?.to_owned()))
}

fn setting(name: &str, otherwise: u64) -> u64 {
    set(name).map_or(otherwise, |number| number.parse().expect("a number"))
}

/// Whether the command line wants `name` measured.
fn is_wanted(name: &str) -> bool {
    set("only").is_none_or(|only| only.split(',').any(|one| one == name))
}

/// The part of the graph that the command line has queries ask in, if any.
fn part() -> Option<SubGraph> {
    let least = set("part")?;
    let name = |name| Name::new(name).expect("a name");
    let least = (least != "all").then(|| {
        let age = Value::Int64(least.parse().expect("an age"));
        Test::new(name("age"), Comparison::AtLeast, &age).expect("a test")
    });
    let edges = ["FOLLOWS", "KNOWS"].map(|label| (name(label), Vec::new()));
    let people = [(name("Person"), least.into_iter().collect())];
    Some(SubGraph::default().of_nodes(people).of_edges(edges))
}

/// Asks the queries, and prints what was seen of each.
async fn ask_queries(
    queries: &Queries<'_, Noted>,
    (shards, catalog): (&Noted, &Catalog),
    people: &[(u64, Value)],
    lasting: Duration,
) {
    let more = set("text");
    let more = more.as_deref().map(|text| ("text", text));
    let wanted = QUERIES.into_iter().filter(|(name, _)| is_wanted(name));
    let ids = people.iter().map(|(id, _)| *id);
    let others: BTreeMap<_, _> = ids.clone().zip(ids.rev()).collect();
    let given = |(id, called): &(u64, Value)| {
        let mut dice = Dice(*id);
        let words = [word(&mut dice), word(&mut dice)].join(" ");
        parameters([
            ("a", Value::Uint64(*id)),
            ("b", Value::Uint64(others[id])),
            ("name", called.clone()),
            ("words", Value::Text(words)),
        ])
    };
    let grants = set("grant");
    let permits = grants.iter().flat_map(|grants| grants.split(';'));
    for permit in permits.filter(|permit| !permit.is_empty()) {
        let grant = format!("GRANT {permit} TO PUBLIC");
        let granted = queries.gql(HERE, &grant, &BTreeMap::new()).await;
        let _nothing = granted.expect("a grant");
    }
    let part = part();
    let only = set("only").unwrap_or_default();
    let edits = EDITS.into_iter().chain(NOTED);
    let edits = edits.filter(|(name, _)| only.split(',').any(|one| one == *name));
    for (name, text) in wanted.chain(edits).chain(more) {
        let ask = async |person: &(u64, Value)| {
            let given = given(person);
            let answer = if let Some(part) = &part {
                let statement = Statement::new(Text::gql(text), given);
                queries.answer(HERE, &statement.within(part.clone())).await
            } else if grants.is_some() {
                queries.by(None).ask(HERE, Text::gql(text), &given).await
            } else {
                queries.gql(HERE, text, &given).await
            };
            answer.expect("an answer").rows().len()
        };
        let (seen, calls) = asked(shards, people, lasting, ask).await;
        let first = given(&people[0]);
        let planned = || {
            let parsed = Parsed::of(&Text::gql(text)).expect("a query");
            Query::new(&parsed, catalog, &first)
        };
        seen.print(name, calls, each(planned));
    }
}

/// Walks along the edges that some of the queries take, without a query:
/// shards go on from many vertices at once.
async fn walk((shards, catalog): (&Noted, &Catalog), people: &[(u64, Value)], lasting: Duration) {
    let hop = Step::new(follows(catalog), Direction::Outgoing);
    let graph = Graph::new(shards, HERE);
    let walks = [("Walk1", 1), ("Walk2", 2), ("Walk3", 3)];
    for (name, hops) in walks.into_iter().filter(|(name, _)| is_wanted(name)) {
        let ask = async |(id, _): &(u64, Value)| {
            let found = graph
                .snapshot()
                .follow(&[node(*id)], &vec![hop; hops])
                .await;
            found.expect("a walk").len()
        };
        let (seen, calls) = asked(shards, people, lasting, ask).await;
        seen.print(name, calls, 0.0);
    }
}

#[tokio::main]
async fn main() {
    let mut words = std::env::args().skip(1).filter(|arg| arg != "--bench");
    let (Some(dir), Some(at)) = (words.next(), words.next()) else {
        return println!("skipped: it needs a cluster, <client dir> <id>=<addr>,<key>");
    };
    let entry = Entry::new(dir, vec![peer(&at).expect("a node")], Vec::new());
    let (_endpoint, client) = entry.join().await.expect("a cluster");
    let shards = Noted {
        shards: client,
        calls: Mutex::default(),
    };
    let queries = Queries::new(&shards);
    let nodes = setting("nodes", 20_000);
    if setting("load", 1) == 1 {
        load(&queries, nodes, setting("degree", 10)).await;
    }
    if let notes @ 1.. = setting("notes", 0) {
        write(&queries, notes).await;
    }
    let people = people(&queries, nodes).await;
    let catalog = Catalogs::new(&shards).read(HERE).await.expect("a catalog");
    let lasting = Duration::from_secs(setting("seconds", 3));
    println!(
        "{:<14}{:>9}{:>9}{:>9}{:>8}{:>7}{:>9}{:>8}",
        "µs", "p50", "p99", "mean", "plan", "calls", "waits", "rows"
    );
    ask_queries(&queries, (&shards, &catalog), &people, lasting).await;
    walk((&shards, &catalog), &people, lasting).await;
}
