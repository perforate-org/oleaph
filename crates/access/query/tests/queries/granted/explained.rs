//! What an owner is told of what someone else sees, and why.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};

use oleaph_client::{Call, Reply, Shards};
use oleaph_crypto::Principal;
use oleaph_meta::Assurance;
use oleaph_query::{
    Answer, Broken, Denial, Mistaken, Queries, ResultColumn, Text, Transaction, Unanswered, Unfit,
    Ungranted, Value,
};
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_shard::{Shard, ShardId, SpaceId};
use oleaph_sim::Cluster;
use oleaph_storage::{Deadline, TxnId, Unsettled};
use openraft_rt_sim::SimRuntime;

use super::someone;
use crate::graph::{HERE, cluster};

/// What each permit is of.
const GRAPH: &str = "ON GRAPH CURRENT_GRAPH";

async fn gql<S: Shards>(queries: &Queries<'_, S>, text: &str) -> Answer {
    let told = queries.gql(HERE, text, &BTreeMap::new()).await;
    told.unwrap_or_else(|error| panic!("{text}: {error}"))
}

async fn fails(queries: &Queries<'_, Cluster>, text: &str) -> Unanswered {
    let told = queries.gql(HERE, text, &BTreeMap::new()).await;
    match told {
        Err(error) => error,
        Ok(answer) => panic!("{text}: {answer:?}"),
    }
}

/// The shop, a purchase of each person, one that nobody owns, and a gift that is a
/// purchase too.
async fn shop(queries: &Queries<'_, Cluster>) {
    let [ada, bob] = [1, 2].map(someone);
    let text = format!(
        "INSERT (s:Shop {{name: 's'}}), \
         (:Purchase {{no: 1, buyer: '{ada}', note: 'a'}})-[:SOLD {{till: 1, how: 'card'}}]->(s), \
         (:Purchase {{no: 2, buyer: '{bob}'}})-[:SOLD {{till: 2, how: 'cash'}}]->(s), \
         (:Purchase {{no: 3}})-[:SOLD {{till: 1}}]->(s), \
         (:Purchase&Gift {{no: 4, buyer: '{bob}', note: 'b'}})"
    );
    let _done = gql(queries, &text).await;
}

fn text(value: &Value) -> &str {
    if let Value::Text(text) = value {
        text
    } else {
        assert_eq!(*value, Value::Null, "a text");
        ""
    }
}

/// The rows of an explanation, each `row element permission property: allowed`, and
/// why.
fn told(answer: &Answer) -> Vec<(String, Vec<String>)> {
    let names: Vec<_> = answer.columns().iter().map(ResultColumn::name).collect();
    let columns = "row element permission property allowed because";
    assert_eq!(names.join(" "), columns, "its columns");
    let told = answer.rows().iter().map(|row| {
        let [
            Value::Uint64(nth),
            element,
            permission,
            property,
            Value::Bool(allowed),
            Value::List(because),
        ] = &row[..]
        else {
            panic!("a row: {row:?}");
        };
        let what = [element, permission, property].map(text).join(" ");
        let because = because.iter().map(|why| text(why).to_owned());
        (
            format!("{nth} {}: {allowed}", what.trim_end()),
            because.collect(),
        )
    });
    told.collect()
}

fn is(told: &[(String, Vec<String>)], expected: &[(&str, &[&str])]) {
    let told: Vec<_> = told
        .iter()
        .map(|(what, why)| (what.as_str(), why.iter().map(String::as_str).collect()))
        .collect::<Vec<(&str, Vec<&str>)>>();
    let expected: Vec<_> = expected
        .iter()
        .map(|(what, why)| (*what, why.to_vec()))
        .collect();
    assert_eq!(told, expected, "what is told");
}

//= docs/queries.md#why-someone-sees-something-or-not
//# `because` names each `GRANT` that shows it, or, for what they do not see, what each one lacks
#[test]
fn an_owner_is_told_why_a_node_is_hidden() {
    SimRuntime::with_seed(191).block_on(async {
        let cluster = cluster(191).await;
        let owner = Queries::new(&cluster);
        shop(&owner).await;
        let [ada, bob] = [1, 2].map(someone);
        let explain = |what: &str| format!("EXPLAIN ACCESS FOR PRINCIPAL '{ada}' {what}");
        let all = gql(&owner, &explain("MATCH (o:Purchase {no: 3}) RETURN o")).await;
        let open: &[&str] = &["nobody granted anything in this space yet, so all of it is seen"];
        is(
            &told(&all),
            &[("1 o MATCH: true", open), ("1 o READ no: true", open)],
        );

        let see = "GRANT MATCH ON GRAPH CURRENT_GRAPH NODES Purchase FOR (x:Purchase) \
                   WHERE x.buyer = MSG_CALLER() AND x.no < 3 TO PUBLIC";
        let read =
            format!("GRANT READ ON GRAPH CURRENT_GRAPH NODES Purchase {{no}} TO PRINCIPAL '{ada}'");
        let other = format!("GRANT MATCH ON GRAPH CURRENT_GRAPH NODES * TO PRINCIPAL '{bob}'");
        for grant in [see, &read, &other] {
            let _done = gql(&owner, grant).await;
        }
        let text = "MATCH (o:Purchase) RETURN o AS bought ORDER BY o.no";
        let own = format!("x.buyer = MSG_CALLER() is not so, as x.buyer is '{bob}'");
        let nobody = "x.buyer = MSG_CALLER() is not so, as x.buyer is missing";
        let much = "x.no < 3 is not so, as x.no is";
        is(
            &told(&gql(&owner, &explain(text)).await),
            &[
                ("1 bought MATCH: true", &[see]),
                (
                    "1 bought READ buyer: false",
                    &["no GRANT lets them read buyer of a node of Purchase"],
                ),
                ("1 bought READ no: true", &[&read]),
                (
                    "1 bought READ note: false",
                    &["no GRANT lets them read note of a node of Purchase"],
                ),
                ("2 bought MATCH: false", &[&format!("{see}: {own}")]),
                (
                    "3 bought MATCH: false",
                    &[&format!("{see}: {nobody}, {much} 3")],
                ),
                (
                    "4 bought MATCH: false",
                    &[&format!("{see}: {own}, {much} 4")],
                ),
            ],
        );
        let shop = gql(&owner, &explain("MATCH (s:Shop) RETURN s, [s, 1] AS more")).await;
        is(
            &told(&shop),
            &[("1 s MATCH: false", &["no GRANT shows them a node of Shop"])],
        );
        let public = "EXPLAIN ACCESS FOR PUBLIC MATCH (o {no: 1}) RETURN {a: [o]} AS r";
        let mine = format!("x.buyer = MSG_CALLER() is not so, as x.buyer is '{ada}'");
        is(
            &told(&gql(&owner, public).await),
            &[("1 r.a[0] MATCH: false", &[&format!("{see}: {mine}")])],
        );
    });
}

#[test]
fn an_owner_is_told_why_an_edge_is_hidden() {
    SimRuntime::with_seed(192).block_on(async {
        let cluster = cluster(192).await;
        let owner = Queries::new(&cluster);
        shop(&owner).await;
        let ada = someone(1);
        let bought = "GRANT MATCH ON GRAPH CURRENT_GRAPH NODES Purchase TO PUBLIC";
        let at = "GRANT TRAVERSE ON GRAPH CURRENT_GRAPH EDGES SOLD FOR ()-[x:SOLD]->() \
                  WHERE x.till = 1 TO PUBLIC";
        let how = &*format!("GRANT READ {GRAPH} EDGES SOLD {{how}} TO PUBLIC");
        for grant in [bought, at, how] {
            let _done = gql(&owner, grant).await;
        }
        let text = format!(
            "EXPLAIN ACCESS FOR PRINCIPAL '{ada}' MATCH (o)-[a:SOLD]->(s) RETURN a ORDER BY o.no"
        );
        let shop = gql(&owner, "MATCH (s:Shop) RETURN ELEMENT_ID(s) AS id").await;
        let Value::Uint64(shop) = shop.rows()[0][0] else {
            panic!("an id: {shop:?}");
        };
        let far = format!("they do not see the node {shop} that it leads to");
        let till = format!("{at}: x.till = 1 is not so, as x.till is 2");
        is(
            &told(&gql(&owner, &text).await),
            &[
                ("1 a TRAVERSE: false", &[&far]),
                ("2 a TRAVERSE: false", &[&till, &far]),
                ("3 a TRAVERSE: false", &[&far]),
            ],
        );
        let seen = "GRANT MATCH ON GRAPH CURRENT_GRAPH NODES Shop TO PUBLIC";
        let _done = gql(&owner, seen).await;
        let none = "no GRANT lets them read till of an edge of SOLD";
        is(
            &told(&gql(&owner, &text).await),
            &[
                ("1 a TRAVERSE: true", &[at]),
                ("1 a READ how: true", &[how]),
                ("1 a READ till: false", &[none]),
                ("2 a TRAVERSE: false", &[&till]),
                ("3 a TRAVERSE: true", &[at]),
                ("3 a READ till: false", &[none]),
            ],
        );
        let path = format!(
            "EXPLAIN ACCESS FOR PRINCIPAL '{ada}' \
             MATCH p = (o {{no: 1}})-[:SOLD]->{{1,2}}(s) RETURN p"
        );
        let path = told(&gql(&owner, &path).await);
        let there = path.iter().map(|(what, _)| what.as_str());
        let there: Vec<_> = there.filter(|what| !what.contains("READ")).collect();
        assert_eq!(
            there,
            [
                "1 p.nodes[0] MATCH: true",
                "1 p.nodes[1] MATCH: true",
                "1 p.edges[0] TRAVERSE: true"
            ]
        );
    });
}

/// Grants of each kind there is, to be there one after another.
fn grants() -> Vec<String> {
    let ada = someone(1);
    vec![
        format!("GRANT MATCH {GRAPH} NODES Shop TO PUBLIC"),
        format!("GRANT READ {GRAPH} NODES Gift {{note}} TO PUBLIC"),
        format!(
            "GRANT MATCH {GRAPH} NODES Purchase FOR (o:Purchase) \
             WHERE EXISTS {{ (o)-[:SOLD]->(s:Shop) WHERE s.name = 's' }} AND o.no <> 3 TO PUBLIC"
        ),
        format!("GRANT TRAVERSE {GRAPH} EDGES * TO PRINCIPAL '{ada}'"),
        format!(
            "GRANT READ {GRAPH} NODES Purchase FOR (o:Purchase) \
             WHERE o.buyer = MSG_CALLER() TO PUBLIC"
        ),
        format!("GRANT READ {GRAPH} EDGES SOLD {{till}} TO PRINCIPAL '{ada}'"),
        format!("GRANT MATCH {GRAPH} NODES Gift TO PRINCIPAL '{ada}'"),
        format!("GRANT READ {GRAPH} NODES * TO PUBLIC"),
        format!("GRANT MATCH {GRAPH} NODES * TO PUBLIC"),
    ]
}

/// How many elements `answer` shows, and how many properties of them.
fn shown(answer: &Answer) -> [usize; 2] {
    let properties = answer.rows().iter().map(|row| {
        let Value::Record(fields) = &row[0] else {
            panic!("an element: {row:?}");
        };
        let Some((_, Value::Record(properties))) = fields.last() else {
            panic!("its properties: {fields:?}");
        };
        properties.len()
    });
    [answer.count(), properties.sum()]
}

/// The same of those that are `told` to be seen.
fn allowed(told: &[(String, Vec<String>)]) -> [usize; 2] {
    let allowed = told.iter().filter(|(what, _)| what.ends_with(": true"));
    let (read, there): (Vec<_>, Vec<_>) = allowed.partition(|(what, _)| what.contains(" READ "));
    [there.len(), read.len()]
}

/// That `reader` sees what they are told to, once there is `grant` too.
async fn told_as_seen(owner: &Queries<'_, Cluster>, reader: Option<Principal>, grant: &str) {
    let whom = reader.as_ref().map_or_else(
        || "PUBLIC".to_owned(),
        |reader| format!("PRINCIPAL '{reader}'"),
    );
    for text in ["MATCH (n) RETURN n", "MATCH ()-[e]->() RETURN e"] {
        let seen = shown(&gql(&owner.by(reader), text).await);
        let text = format!("EXPLAIN ACCESS FOR {whom} {text}");
        let told = told(&gql(owner, &text).await);
        let context = format!("{grant}\n{text}: {told:#?}");
        assert_eq!(allowed(&told), seen, "{context}");
        // There is always a reason.
        assert!(told.iter().all(|(_, why)| !why.is_empty()), "{context}");
    }
}

//= docs/queries.md#why-someone-sees-something-or-not
//# `allowed` is what they get if they ask at that moment
#[test]
fn what_is_told_is_what_they_see() {
    SimRuntime::with_seed(193).block_on(async {
        let cluster = cluster(193).await;
        let owner = Queries::new(&cluster);
        shop(&owner).await;
        for grant in grants() {
            let _done = gql(&owner, &grant).await;
            for reader in [None, Some(1), Some(2), Some(3)] {
                told_as_seen(&owner, reader.map(someone), &grant).await;
            }
        }
    });
}

#[test]
fn a_property_is_hidden_where_the_label_is_that_would_show_it() {
    SimRuntime::with_seed(194).block_on(async {
        let cluster = cluster(194).await;
        let owner = Queries::new(&cluster);
        shop(&owner).await;
        let read = &*format!("GRANT READ {GRAPH} NODES Gift {{note}} TO PUBLIC");
        let see = "GRANT MATCH ON GRAPH CURRENT_GRAPH NODES Purchase TO PUBLIC";
        for grant in [read, see] {
            let _done = gql(&owner, grant).await;
        }
        let text = "EXPLAIN ACCESS FOR PUBLIC MATCH (g:Gift) RETURN g";
        let told = told(&gql(&owner, text).await);
        let note = told.iter().find(|(what, _)| what.contains("note"));
        let why = format!("{read}: they do not see that it is Gift");
        assert_eq!(note, Some(&("1 g READ note: false".to_owned(), vec![why])));
    });
}

#[test]
fn what_sql_granted_is_told_in_sql() {
    SimRuntime::with_seed(197).block_on(async {
        let cluster = cluster(197).await;
        let owner = Queries::new(&cluster);
        let grant = "GRANT SELECT (id, \"Title\") ON post WHERE \"Title\" IN ('a', 'b') AND id > 1 \
                     TO PUBLIC";
        for text in [
            "CREATE TABLE post (id INTEGER PRIMARY KEY, \"Title\" TEXT)",
            "INSERT INTO post VALUES (1, 'a'), (2, 'b'), (3, 'c')",
            grant,
        ] {
            let done = owner.ask(HERE, Text::sql(text), &BTreeMap::new()).await;
            assert!(done.is_ok(), "{text}: {done:?}");
        }
        let text = "EXPLAIN ACCESS FOR PUBLIC MATCH (p:post) RETURN p ORDER BY p.id";
        let told = told(&gql(&owner, text).await);
        let id = "GRANT SELECT (id) ON post WHERE (\"Title\" IN ('a'::text, 'b'::text)) AND (id > 1) \
                  TO PUBLIC";
        let title = id.replace("(id)", "(\"Title\")");
        let few = "x.id > 1 is not so, as x.id is 1";
        let other = "x.Title IN ['a', 'b'] is not so, as x.Title is 'c'";
        let [few, other] = [few, other].map(|why| [&title, id].map(|says| format!("{says}: {why}")));
        is(
            &told,
            &[
                ("1 p MATCH: false", &[&few[0], &few[1]]),
                ("2 p MATCH: true", &[&title, id]),
                ("2 p READ id: true", &[id]),
                ("2 p READ Title: true", &[&title]),
                ("3 p MATCH: false", &[&other[0], &other[1]]),
            ],
        );
        for says in [id, &title] {
            let again = owner.ask(HERE, Text::sql(says), &BTreeMap::new()).await;
            assert!(again.is_ok(), "{says}: {again:?}");
        }
    });
}

//= docs/queries.md#why-someone-sees-something-or-not
//# Without a query it tells, for each label, how many nodes or edges there are, how many of them
//# they see, and which grants are about that label
#[test]
fn without_a_query_it_is_about_each_label() {
    SimRuntime::with_seed(195).block_on(async {
        let cluster = cluster(195).await;
        let owner = Queries::new(&cluster);
        shop(&owner).await;
        let ada = someone(1);
        let see = "GRANT MATCH ON GRAPH CURRENT_GRAPH NODES Purchase FOR (x:Purchase) \
                   WHERE x.no > 1 TO PUBLIC";
        let read = &*format!("GRANT READ {GRAPH} NODES * TO PUBLIC");
        for grant in [see, read] {
            let _done = gql(&owner, grant).await;
        }
        let answer = gql(&owner, &format!("EXPLAIN ACCESS FOR PRINCIPAL '{ada}'")).await;
        let names: Vec<_> = answer.columns().iter().map(ResultColumn::name).collect();
        assert_eq!(names, ["elements", "label", "total", "seen", "because"]);
        let mut rows = answer.rows().iter().map(|row| {
            let Value::List(because) = &row[4] else {
                panic!("a list: {row:?}");
            };
            let because: Vec<_> = because.iter().map(text).collect();
            let [total, seen] = [&row[2], &row[3]].map(ToString::to_string);
            (
                text(&row[0]),
                text(&row[1]),
                total,
                seen,
                because.join("; "),
            )
        });
        let mut rows: Vec<_> = rows.by_ref().collect();
        rows.sort_unstable();
        let row = |elements, label, [total, seen]: [u8; 2], because: &[&str]| {
            let [total, seen] = [total, seen].map(|count| count.to_string());
            (elements, label, total, seen, because.join("; "))
        };
        assert_eq!(
            rows,
            [
                row("EDGES", "", [3, 0], &[]),
                row("EDGES", "SOLD", [3, 0], &[]),
                row("NODES", "", [5, 3], &[read]),
                row("NODES", "Gift", [1, 0], &[read]),
                row("NODES", "Purchase", [4, 3], &[read, see]),
                row("NODES", "Shop", [1, 0], &[read]),
            ]
        );
    });
}

#[test]
fn it_is_for_the_owner_alone_and_goes_by_itself() {
    SimRuntime::with_seed(196).block_on(async {
        let cluster = cluster(196).await;
        let owner = Queries::new(&cluster);
        shop(&owner).await;
        let text = "EXPLAIN ACCESS FOR PUBLIC MATCH (n) RETURN n";
        for asked in [text, "EXPLAIN ACCESS FOR PUBLIC"] {
            for reader in [None, Some(someone(1))] {
                let error = fails(&owner.by(reader), asked).await;
                assert!(
                    matches!(error, Unanswered::Denied(Denial::Declaring)),
                    "{error:?}"
                );
            }
        }
        let mut transaction = Transaction::new(&owner, HERE);
        let within = transaction.ask(Text::gql(text), &BTreeMap::new()).await;
        assert!(
            matches!(within, Err(Unanswered::Unfit(Unfit::Explaining(_)))),
            "{within:?}"
        );
        let nobody = fails(&owner, "EXPLAIN ACCESS FOR PRINCIPAL 'ada'").await;
        assert!(
            matches!(
                nobody,
                Unanswered::Ungranted(Ungranted::Mistaken(Mistaken::Nobody(..)))
            ),
            "{nobody:?}"
        );
        let edit = fails(
            &owner,
            "EXPLAIN ACCESS FOR PUBLIC MATCH (n) DETACH DELETE n",
        )
        .await;
        assert!(
            matches!(edit, Unanswered::Unfit(Unfit::Refused(_))),
            "{edit:?}"
        );
        let half = fails(&owner, "EXPLAIN ACCESS FOR PUBLIC MATCH").await;
        assert!(
            matches!(half, Unanswered::Unfit(Unfit::Invalid(_))),
            "{half:?}"
        );
        let wrong = fails(&owner, "EXPLAIN ACCESS FOR PUBLIC RETURN 1 / 0 AS n").await;
        assert!(
            matches!(wrong, Unanswered::Broken(Broken::Fault(_))),
            "{wrong:?}"
        );
        // Nothing of the graph is explained by nothing.
        let none = gql(&owner, "EXPLAIN ACCESS FOR PUBLIC RETURN 1 AS n").await;
        assert_eq!(told(&none), []);
    });
}

/// A cluster whose shards forgot the moment that one of the reads is of.
struct Forgetful<'cluster> {
    cluster: &'cluster Cluster,
    /// How many reads are answered before that one.
    left: AtomicUsize,
}

impl Shards for Forgetful<'_> {
    fn locate(&self, space: SpaceId, key: &[u8]) -> Option<ShardId> {
        self.cluster.locate(space, key)
    }

    fn located(&self, space: SpaceId, key: &[u8]) -> Option<Shard> {
        self.cluster.located(space, key)
    }

    fn assurance(&self, space: SpaceId) -> Option<Assurance> {
        self.cluster.assurance(space)
    }

    async fn refresh(&self) -> Vec<Shard> {
        self.cluster.refresh().await
    }

    async fn call(&self, shard: ShardId, call: Call) -> Option<Reply> {
        // Once it wrapped around, the reads never end it again.
        if matches!(call, Call::AsOf(_)) && self.left.fetch_sub(1, Ordering::Relaxed) == 0 {
            return Some(Reply::Unsettled(Unsettled::Forgotten));
        }
        self.cluster.call(shard, call).await
    }

    fn now(&self) -> Deadline {
        self.cluster.now()
    }

    fn next_txn(&self) -> TxnId {
        self.cluster.next_txn()
    }
}

#[test]
fn an_explanation_begins_again_once_its_moment_is_forgotten() {
    SimRuntime::with_seed(197).block_on(async {
        let cluster = cluster(197).await;
        let owner = Queries::new(&cluster);
        shop(&owner).await;
        let grant = format!("GRANT MATCH {GRAPH} NODES Purchase TO PUBLIC");
        let _done = gql(&owner, &grant).await;
        let text = "EXPLAIN ACCESS FOR PUBLIC MATCH (n:Purchase)-[e]->(s) RETURN n, e";
        let whole = told(&gql(&owner, text).await);
        let mut reads = 0;
        loop {
            let forgetful = Forgetful {
                cluster: &cluster,
                left: AtomicUsize::new(reads),
            };
            let again = told(&gql(&Queries::new(&forgetful), text).await);
            assert_eq!(again, whole, "without read {reads}");
            if forgetful.left.load(Ordering::Relaxed) <= reads {
                // It never came to that read.
                break;
            }
            reads += 1;
        }
        assert!(
            reads > 2,
            "of the grants, the query and what is seen: {reads}"
        );
    });
}
