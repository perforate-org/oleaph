//! What is seen where something is so of it.

use std::collections::BTreeMap;

use oleaph_gql::{
    Allowed, Broken, Catalog, Column, Fault, Granting, Need, Parsed, Permission, Permit, Rows,
    Sharing, Text, Unfit, Value, View,
};

use super::{edges, gql, nodes, read, read_all, see, sql, text};
use crate::graph::asked::Asked;
use crate::graph::{Failed, Held, name};

/// Ada bought two things, Bob one, and nobody the last.
pub(super) fn shop() -> Held {
    let mut held = Held::new(&[], &[], &[]);
    let edits = [
        "INSERT (:Person {name: 'Ada', who: 'ada'}), (:Person {name: 'Bob', who: 'bob'})",
        "INSERT (:Order {no: 1, buyer: 'ada', sum: 10}), (:Order {no: 2, buyer: 'ada', sum: 20}), \
                (:Order {no: 3, buyer: 'bob', sum: 30}), (:Order {no: 4, sum: 40})",
        "MATCH (o:Order), (p:Person) WHERE o.buyer = p.who INSERT (o)-[:BY {no: o.no}]->(p)",
        "MATCH (o:Order) INSERT (:Line {no: o.no})-[:OF]->(o)",
        "MATCH (l:Line {no: 2}), (o:Order {no: 3}) INSERT (l)-[:OF]->(o)",
    ];
    for edit in edits {
        let _done = held.edit(edit, &BTreeMap::new()).unwrap();
    }
    held
}

/// What `said` permits, each what is granted by a `GRANT` to one who goes by
/// `who`.
pub(super) fn granted(said: &[&str], who: Option<&str>) -> Vec<Permit> {
    let permits = said.iter().flat_map(|said| {
        let said = said.replacen(" ON ", " ON GRAPH CURRENT_GRAPH ", 1);
        match Parsed::gql(&format!("GRANT {said} TO PUBLIC")) {
            Err(Unfit::Granting(permitting)) => {
                let granting = Permission::of(&permitting, &Catalog::default()).unwrap();
                let Some(Granting::Grant { permits, .. }) = granting.iter().next() else {
                    panic!("{said}: {granting:?}");
                };
                permits.clone()
            }
            other => panic!("{said}: {other:?}"),
        }
    });
    let allowed: Allowed = permits.collect();
    let names = who.map(text);
    let asked = names.map(|name| allowed.asked_by(&[name]).into_owned());
    asked.unwrap_or(allowed).iter().cloned().collect()
}

/// The numbers that `text` finds, in order.
pub(super) fn numbers(held: &Held, allowed: &[Permit], text: &str) -> Vec<i64> {
    let rows = gql(held, allowed, text).into_iter().flatten();
    let mut numbers: Vec<_> = rows
        .map(|value| {
            let Value::Int64(no) = value else {
                panic!("{text}: {value:?}");
            };
            no
        })
        .collect();
    numbers.sort_unstable();
    numbers
}

const OWN: &str = "MATCH ON NODES Order FOR (o:Order) WHERE o.buyer = MSG_CALLER()";
const NO: &str = "READ ON NODES Order {no}";
const ORDERS: &str = "MATCH (o:Order) RETURN o.no";

#[test]
fn everyone_sees_what_is_their_own() {
    let plain = shop();
    let indexed = || shop().indexed(["Order", "buyer"], Sharing::Many).ready();
    let indexed = indexed();
    for held in [&plain, &indexed] {
        for (who, orders) in [
            (Some("ada"), vec![1, 2]),
            (Some("bob"), vec![3]),
            (Some("cyd"), vec![]),
            (None, vec![]),
        ] {
            let allowed = granted(&[OWN, NO], who);
            assert_eq!(numbers(held, &allowed, ORDERS), orders, "{who:?}");
            let count = [i64::try_from(orders.len()).unwrap()];
            let all = "MATCH (n) RETURN COUNT(*)";
            assert_eq!(numbers(held, &allowed, all), count, "{who:?}");
            // What the condition is about is not to be read for that.
            let buyers = "MATCH (o:Order) WHERE o.buyer IS NOT NULL RETURN COUNT(*)";
            assert_eq!(numbers(held, &allowed, buyers), [0], "{who:?}");
        }
    }
}

#[test]
fn an_index_finds_what_is_ones_own() {
    let held = shop().indexed(["Order", "buyer"], Sharing::Many).ready();
    let allowed = granted(&[OWN, NO], Some("ada"));
    let [scans, looks] = [held.scans(), held.looks()];
    assert_eq!(numbers(&held, &allowed, ORDERS), [1, 2]);
    assert_eq!(held.scans(), scans, "nobody else's is looked at");
    assert!(held.looks() > looks);
}

#[test]
fn what_is_sold_is_seen_by_the_edges_that_lead_from_it() {
    let one = "MATCH ON NODES Order FOR (o:Order) \
               WHERE EXISTS { (o)-[:BY]->(p:Person) WHERE p.who = MSG_CALLER() }";
    let two = "MATCH ON NODES Line FOR (l:Line) WHERE EXISTS { \
               (l)-[:OF]->(o:Order)-[:BY]->(p:Person) WHERE p.who = MSG_CALLER() }";
    let lines = "MATCH (l:Line) RETURN l.no";
    let plain = shop();
    let indexed = shop().indexed(["Person", "who"], Sharing::One).ready();
    for held in [&plain, &indexed] {
        for (who, orders, of_them) in [
            (Some("ada"), vec![1, 2], vec![1, 2]),
            (Some("bob"), vec![3], vec![2, 3]),
            (None, vec![], vec![]),
        ] {
            let allowed = granted(&[one, two, NO, "READ ON NODES Line {no}"], who);
            assert_eq!(numbers(held, &allowed, ORDERS), orders, "{who:?}");
            assert_eq!(numbers(held, &allowed, lines), of_them, "{who:?}");
            // That there is a person is no secret to the condition alone.
            let people = "MATCH (p:Person) RETURN COUNT(*)";
            assert_eq!(numbers(held, &allowed, people), [0], "{who:?}");
        }
    }
    let allowed = granted(&[one, NO], Some("ada"));
    let scans = indexed.scans();
    assert_eq!(numbers(&indexed, &allowed, ORDERS), [1, 2]);
    assert_eq!(indexed.scans(), scans, "the way back from who asks");
}

//= docs/queries.md#permissions
//# Something is seen if any one permission shows it.
#[test]
fn all_that_one_permit_asks_is_to_be_so_and_one_of_two_is_enough() {
    let held = shop();
    let dear = "MATCH ON NODES Order FOR (o:Order) WHERE o.sum >= 20";
    let both = "MATCH ON NODES Order FOR (o:Order) \
                WHERE o.sum >= 20 AND o.buyer = MSG_CALLER()";
    let seen = |said: &[&str]| numbers(&held, &granted(said, Some("ada")), ORDERS);
    assert_eq!(seen(&[both, NO]), [2]);
    assert_eq!(seen(&[dear, OWN, NO]), [1, 2, 3, 4]);
    let not = "MATCH ON NODES Order FOR (o:Order) WHERE o.buyer <> 'ada'";
    assert_eq!(seen(&[not, NO]), [3], "nobody is not someone else");
    let other = "MATCH ON NODES Order FOR (o:Order) WHERE o.buyer < 5";
    assert_eq!(seen(&[other, NO]), [0; 0], "they do not compare");
}

#[test]
fn a_property_is_read_where_it_is_ones_own() {
    let held = shop();
    let own = "READ ON NODES Order { sum } FOR (o:Order) WHERE o.buyer = MSG_CALLER()";
    let allowed = granted(&["MATCH ON NODES Order", NO, own], Some("bob"));
    let sums = "MATCH (o:Order) RETURN o.no AS no, o.sum ORDER BY no";
    let rows = [
        (1, Value::Null),
        (2, Value::Null),
        (3, Value::Int64(30)),
        (4, Value::Null),
    ];
    let rows = rows.map(|(no, sum)| vec![Value::Int64(no), sum]);
    assert_eq!(gql(&held, &allowed, sums), rows);
    let dear = "MATCH (o:Order) WHERE o.sum > 5 RETURN o.no";
    assert_eq!(numbers(&held, &allowed, dear), [3]);
}

#[test]
fn an_edge_is_seen_where_what_it_says_is_so() {
    let held = shop();
    let some = "TRAVERSE ON EDGES BY FOR ()-[b:BY]->() WHERE b.no <= 2";
    let all = ["MATCH ON NODES *", "READ ON NODES *", some];
    let allowed = granted(&all, None);
    for (hop, orders) in [
        ("(o:Order)-[:BY]->(p)", vec![1, 2]),
        ("(p)<-[:BY]-(o:Order)", vec![1, 2]),
        ("(o:Order)-[]->(p)", vec![1, 2]),
        ("(o:Order)-[:BY]-(p)", vec![1, 2]),
        ("(p:Person {who: 'bob'})<-[:BY]-(o:Order)", vec![]),
        ("(p:Person {who: 'ada'})<-[]-(o)", vec![1, 2]),
        ("(o:Order {no: 1})-[:BY]->(p)<-[:BY]-(q {no: 2})", vec![1]),
        ("(o:Order)-[:BY]->{1,2}(p)", vec![1, 2]),
        ("(o:Order), (p:Person) MATCH (o)-[:BY]->(p)", vec![1, 2]),
    ] {
        let text = format!("MATCH {hop} RETURN o.no");
        assert_eq!(numbers(&held, &allowed, &text), orders, "{hop}");
        let how_many = format!("MATCH {hop} RETURN COUNT(*)");
        let count = [i64::try_from(orders.len()).unwrap()];
        assert_eq!(numbers(&held, &allowed, &how_many), count, "{hop}");
    }
    let said = "MATCH ()-[b:BY]->() WHERE b.no IS NOT NULL RETURN COUNT(*)";
    assert_eq!(numbers(&held, &allowed, said), [0]);
    let read = granted(&[&all[..], &["READ ON EDGES BY {no}"]].concat(), None);
    assert_eq!(numbers(&held, &read, said), [2]);
}

#[test]
fn an_edge_that_says_nothing_is_hidden_by_any_condition() {
    let held = shop();
    let some = "TRAVERSE ON EDGES OF FOR ()-[e:OF]->() WHERE e.no <> 7";
    let allowed = granted(&["MATCH ON NODES *", some], None);
    for hop in ["()-[:OF]->()", "()-[]->()", "()-[:OF]-()"] {
        let text = format!("MATCH {hop} RETURN COUNT(*)");
        assert_eq!(numbers(&held, &allowed, &text), [0], "{hop}");
    }
}

/// People who met, of whom what is `INLINE` is with the edge.
fn met() -> Asked {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE person (no BIGINT PRIMARY KEY, year BIGINT STORAGE INLINE)");
    asked.does(
        "CREATE EDGE TABLE met (FROM person TO person, \
         year BIGINT STORAGE INLINE, place TEXT)",
    );
    asked.writes("INSERT (:person {no: 1, year: 1}), (:person {no: 2, year: 2})");
    asked.writes(
        "MATCH (a:person {no: 1}), (b:person {no: 2}) \
         INSERT (a)-[:met {year: 1}]->(b), (a)-[:met {year: 2}]->(b), \
                (a)-[:met {year: 2, place: 'here'}]->(b), (b)-[:met {year: 2}]->(a)",
    );
    asked
}

#[test]
fn what_lies_beside_an_edge_or_a_vertex_tells_as_well() {
    let asked = met();
    let edges = "MATCH ON EDGES met FOR ()-[m:met]->() WHERE m.year = 2";
    let read = "READ ON EDGES met {year}";
    let told = |said: &[&str], text| numbers(asked.held(), &granted(said, None), text);
    let years = "MATCH ()-[m:met]->() RETURN m.year";
    assert_eq!(told(&["MATCH ON NODES *", edges, read], years), [2, 2, 2]);
    let place = "MATCH ON EDGES met FOR ()-[m:met]->() WHERE m.place = 'here'";
    assert_eq!(told(&["MATCH ON NODES *", place, read], years), [2]);
    let person = "MATCH ON NODES person FOR (p:person) WHERE p.year < 2";
    let people = "MATCH (p:person) RETURN p.year";
    assert_eq!(told(&[person, "READ ON NODES person"], people), [1]);
}

#[test]
fn an_edge_leads_to_no_vertex_whose_condition_is_not_met() {
    let held = shop();
    let allowed = granted(
        &[OWN, NO, "MATCH ON NODES Line", "MATCH ON EDGES *"],
        Some("bob"),
    );
    for hop in ["(:Line)-[:OF]->(o)", "(o)<-[]-(:Line)", "(:Line)-[]-(o)"] {
        let text = format!("MATCH {hop} RETURN o.no");
        assert_eq!(numbers(&held, &allowed, &text), [3, 3], "{hop}");
    }
}

#[test]
fn who_has_a_value_that_one_alone_can_have_is_told_only_of_what_is_seen() {
    let held = shop().indexed(["Order", "no"], Sharing::One).ready();
    let allowed = granted(&[OWN, NO], Some("ada"));
    let looks = held.looks();
    let order = |no: i64| format!("MATCH (o:Order {{no: {no}}}) RETURN o.no");
    assert_eq!(numbers(&held, &allowed, &order(2)), [2]);
    assert_eq!(numbers(&held, &allowed, &order(3)), [0; 0]);
    assert_eq!(numbers(&held, &allowed, &order(9)), [0; 0]);
    assert!(held.looks() > looks, "one entry gives nothing away");
    let before = held.looks();
    let some = "MATCH (o:Order) WHERE o.no > 1 RETURN o.no";
    assert_eq!(numbers(&held, &allowed, some), [2]);
    assert_eq!(held.looks(), before, "how many there are is a secret");
}

#[test]
fn a_catalog_whose_index_finds_what_is_hidden_is_not_kept() {
    let held = shop().indexed(["Order", "no"], Sharing::One).ready();
    let kept = |permits: Vec<Permit>| {
        let all = granted(&["MATCH ON EDGES *"], None);
        let allowed = permits.into_iter().chain(all).collect();
        View::new(&allowed, held.catalog())
            .catalog()
            .encode()
            .is_ok()
    };
    let every = ["MATCH ON NODES *", "READ ON NODES *"];
    assert!(kept(granted(&every, None)));
    assert!(!kept(granted(&[OWN, NO], Some("ada"))));
}

#[test]
fn what_an_index_finds_but_hides_makes_nothing_fail() {
    let held = shop().indexed(["Order", "no"], Sharing::One).ready();
    let allowed: Allowed = granted(&[OWN, NO], Some("ada")).into_iter().collect();
    let fails = |no: i64| {
        let text = format!("MATCH (o:Order {{no: {no}}}) WHERE 1 / 0 = 1 RETURN o.no");
        let answer = held.seen(&allowed, &Text::gql(text), &BTreeMap::new());
        answer.is_err()
    };
    assert_eq!([2, 3, 9].map(fails), [true, false, false]);
}

#[test]
fn what_an_index_finds_is_not_looked_at_where_all_are_seen() {
    let held = shop().indexed(["Order", "no"], Sharing::One).ready();
    let allowed: Allowed = granted(&["MATCH ON NODES Order", NO], None)
        .into_iter()
        .collect();
    let read = |no: i64| {
        let before = held.fetched();
        let text = format!("MATCH (o:Order {{no: {no}}}) RETURN o.no");
        let _answer = held
            .seen_apart(&allowed, &Text::gql(text), &BTreeMap::new())
            .unwrap();
        held.fetched() - before
    };
    assert_eq!(read(3), read(9), "its shard reads what it has");
}

#[test]
fn an_index_of_what_one_sees_some_of_is_left_alone() {
    let held = shop().indexed(["Order", "sum"], Sharing::Many).ready();
    let allowed = granted(&[OWN, NO, "READ ON NODES Order { sum }"], Some("ada"));
    let looks = held.looks();
    for (sum, orders) in [(20, vec![2]), (30, vec![])] {
        let of = format!("MATCH (o:Order) WHERE o.sum = {sum} RETURN o.no");
        assert_eq!(numbers(&held, &allowed, &of), orders);
    }
    assert_eq!(held.looks(), looks);
}

#[test]
fn a_table_has_the_rows_that_are_seen() {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE person (no BIGINT PRIMARY KEY, name TEXT NOT NULL)");
    asked.does(
        "CREATE TABLE sale (no BIGINT PRIMARY KEY, sum BIGINT NOT NULL CHECK (sum > 0), \
         buyer TEXT, seller BIGINT REFERENCES person)",
    );
    asked.writes(
        "INSERT (:person {no: 1, name: 'Ada'}), (:sale {no: 1, sum: 5, buyer: 'ada'}), \
         (:sale {no: 2, sum: 6, buyer: 'bob'})",
    );
    let allowed = granted(
        &[
            "MATCH ON NODES sale",
            "READ ON NODES sale {no}",
            "READ ON NODES sale {sum} FOR (s:sale) WHERE s.buyer = MSG_CALLER()",
        ],
        Some("ada"),
    );
    let sums = "SELECT no, sum FROM sale ORDER BY no";
    let int = Value::Int64;
    let rows = [vec![int(1), int(5)], vec![int(2), Value::Null]];
    assert_eq!(sql(asked.held(), &allowed, sums).unwrap(), rows);
    let needs = |permits: &[Permit]| {
        let view = View::new(&permits.iter().cloned().collect(), asked.held().catalog());
        let sale = view.catalog().node_label(&name("sale")).unwrap();
        let table = view.catalog().table(Rows::Nodes(sale)).unwrap();
        let columns = table.columns().iter();
        columns.map(Column::need).collect::<Vec<_>>()
    };
    assert_eq!(needs(&allowed), [Need::Required, Need::Optional]);
    let none = "SELECT no FROM sale WHERE sum IS NULL";
    assert_eq!(sql(asked.held(), &allowed, none).unwrap(), [[int(2)]]);
    let own = granted(
        &[
            "MATCH ON NODES sale FOR (s:sale) WHERE s.buyer = MSG_CALLER()",
            "READ ON NODES sale",
        ],
        Some("bob"),
    );
    let all = [
        Need::Required,
        Need::Required,
        Need::Optional,
        Need::Optional,
    ];
    assert_eq!(needs(&own), all, "a row that is seen has it");
    let count = "SELECT count(*), sum(sum) FROM sale";
    let told = sql(asked.held(), &own, count).unwrap();
    assert_eq!(told[0][0], int(1));
    let one = "SELECT sum FROM sale WHERE no = 1";
    assert_eq!(sql(asked.held(), &own, one).unwrap(), Vec::<Vec<_>>::new());
}

//= docs/queries.md#permissions
//# It equals nothing for someone who did not sign.
#[test]
fn a_condition_of_what_nobody_named_is_never_met() {
    let held = shop();
    for said in [
        "MATCH ON NODES Order FOR (o:Order) WHERE o.color = 1",
        "MATCH ON NODES Ship FOR (o:Ship) WHERE o.no = 1",
        "MATCH ON NODES Order FOR (o:Order) \
         WHERE EXISTS { (o)-[:TO]->(p:Person) WHERE p.who = 'ada' }",
        "MATCH ON NODES Order FOR (o:Order) \
         WHERE EXISTS { (o)-[:BY]->(p:Ship) WHERE p.who = 'ada' }",
    ] {
        let allowed = granted(&[said, NO], Some("ada"));
        assert_eq!(numbers(&held, &allowed, ORDERS), [0; 0], "{said}");
    }
    // The name is told to whom there may be some of it for.
    for (who, is_told) in [(Some("ada"), true), (None, false)] {
        let allowed: Allowed = granted(&[OWN], who).into_iter().collect();
        let view = View::new(&allowed, held.catalog());
        let label = view.catalog().node_label(&name("Order"));
        assert_eq!(label.is_some(), is_told);
        assert!(view.catalog().node_label(&name("Line")).is_none());
    }
}

#[test]
fn nothing_is_told_where_the_catalog_is_too_old_to_know_what_is_hidden() {
    let indexed = || shop().indexed(["Order", "buyer"], Sharing::Many).ready();
    let newer = indexed().indexed(["Order", "sum"], Sharing::Many).ready();
    let held = indexed().marked(newer.catalog().mark());
    let allowed: Allowed = granted(&[OWN, NO], Some("ada")).into_iter().collect();
    let count = Text::gql("MATCH (o:Order) RETURN COUNT(*)");
    for told in [
        held.seen(&allowed, &count, &BTreeMap::new()),
        held.seen_apart(&allowed, &count, &BTreeMap::new()),
    ] {
        let is_unlaid = matches!(told, Err(Failed::Broken(Broken::Fault(Fault::Unlaid))));
        assert!(is_unlaid, "{told:?}");
    }
}

#[test]
fn a_permit_without_a_condition_makes_any_other_idle() {
    let held = shop();
    let orders = [
        granted(&[OWN], None),
        vec![see(nodes("Order")), read(nodes("Order"), "no")],
    ];
    assert_eq!(numbers(&held, &orders.concat(), ORDERS), [1, 2, 3, 4]);
    let some = "TRAVERSE ON EDGES BY FOR ()-[b:BY]->() WHERE b.no = 9";
    let sales = [
        granted(&["MATCH ON NODES *", some], None),
        vec![see(edges("BY")), read_all(edges("BY"))],
    ];
    let sold = "MATCH ()-[b:BY]->() RETURN b.no";
    assert_eq!(numbers(&held, &sales.concat(), sold), [1, 2, 3]);
}

#[test]
fn an_index_of_contents_tells_only_of_what_is_seen() {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE note (no BIGINT PRIMARY KEY, owner TEXT, tags TEXT[])");
    asked.does("CREATE INDEX ON note USING gin (tags)");
    // Of the first few entries of each tag, all are hidden.
    asked.changes(
        "INSERT INTO note SELECT n, CASE WHEN n > 990 THEN 'ada' ELSE 'bob' END, \
         ARRAY['a', 'b', 'c' || n % 2] FROM generate_series(1, 1000) AS s (n)",
    );
    let own = "MATCH ON NODES note FOR (n:note) WHERE n.owner = MSG_CALLER()";
    let read = "READ ON NODES note {no, tags}";
    for (said, who, wanted) in [
        (&[own, read][..], "ada", 5),
        (&[own, read], "cyd", 0),
        (&["MATCH ON NODES note", read], "cyd", 500),
        (
            &["MATCH ON NODES note", "READ ON NODES note {no}"],
            "cyd",
            0,
        ),
    ] {
        let allowed = granted(said, Some(who));
        let text = "SELECT no FROM note WHERE tags @> '{a,b,c1}'";
        let found = sql(asked.held(), &allowed, text).map_or(0, |rows| rows.len());
        assert_eq!(found, wanted, "{said:?} {who}");
    }
}

#[test]
fn the_cheapest_path_takes_no_edge_whose_cost_is_hidden() {
    let mut held = Held::new(&[], &[], &[]);
    for edit in [
        "INSERT (:Stop {no: 1}), (:Stop {no: 2}), (:Stop {no: 3})",
        "MATCH (a {no: 1}), (b {no: 2}), (c {no: 3}) INSERT (a)-[:TO {km: 1, open: 1}]->(b), \
         (b)-[:TO {km: 1, open: 0}]->(c), (a)-[:TO {km: 5, open: 1}]->(c)",
    ] {
        let _done = held.edit(edit, &BTreeMap::new()).unwrap();
    }
    let text = "MATCH ANY CHEAPEST (a {no: 1})-[e:TO COST e.km]->+(b {no: 3}) \
                RETURN SUM(e.km) AS km";
    let some = "TRAVERSE ON EDGES TO FOR ()-[e:TO]->() WHERE e.open = 1";
    for (edges, wanted) in [
        (["TRAVERSE ON EDGES *", "READ ON EDGES *"], &[2][..]),
        ([some, "READ ON EDGES *"], &[5]),
        (["TRAVERSE ON EDGES *", "READ ON EDGES TO {open}"], &[]),
    ] {
        let nodes = ["MATCH ON NODES *", "READ ON NODES *"];
        let allowed = [granted(&nodes, None), granted(&edges, None)].concat();
        assert_eq!(numbers(&held, &allowed, text), wanted, "{edges:?}");
    }
}
