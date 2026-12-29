//! What is permitted to be written where something is so of it.

use std::collections::BTreeMap;

use oleaph_gql::{
    Act, Allowed, Broken, Comparison, Extent, Fault, Name, Permit, Refused, Right, Selected,
    Sharing, SubGraph, Test, Text, Unfit, Value,
};

use crate::graph::asked::Asked;
use crate::graph::{Failed, Held};
use crate::made_up::viewed::provided::{granted, shop};
use crate::made_up::viewed::text;

const OWN: &str = "MATCH ON NODES Order FOR (o:Order) WHERE o.buyer = MSG_CALLER()";
const READ: &str = "READ ON NODES Order {no, sum}";
/// What everyone may do with their own orders.
const OWN_ORDERS: [&str; 5] = [
    OWN,
    READ,
    "CREATE ON NODES Order {no, buyer} FOR (o:Order) WHERE o.buyer = MSG_CALLER()",
    "UPDATE ON NODES Order {sum, buyer} FOR (o:Order) WHERE o.buyer = MSG_CALLER()",
    "DELETE ON NODES Order FOR (o:Order) WHERE o.buyer = MSG_CALLER()",
];

fn wrote(held: &mut Held, permits: &[Permit], texts: &[Text]) -> Result<Vec<Value>, Failed> {
    let allowed: Allowed = permits.iter().cloned().collect();
    let (answers, _changes) = held.edits_as(&allowed, texts, &BTreeMap::new())?;
    let rows = answers.iter().flat_map(|answer| answer.rows().to_vec());
    Ok(rows.flatten().collect())
}

/// What `text` in GQL answers to whoever has `permits`, and the graph after it.
fn after(held: &Held, permits: &[Permit], text: &str) -> (Held, Vec<Value>) {
    let mut held = held.clone();
    let told = wrote(&mut held, permits, &[Text::gql(text)]);
    let told = told.unwrap_or_else(|error| panic!("{text}: {error}"));
    (held, told)
}

/// Why whoever has `permits` cannot do `text`, by which nothing changes.
fn fault(held: &Held, permits: &[Permit], texts: &[Text]) -> Fault {
    match wrote(&mut held.clone(), permits, texts) {
        Err(Failed::Broken(Broken::Fault(fault))) => fault,
        other => panic!("{texts:?}: {other:?}"),
    }
}

fn forbids(held: &Held, permits: &[Permit], text: &str, act: Act) {
    let told = fault(held, permits, &[Text::gql(text)]);
    assert!(
        matches!(told, Fault::Forbidden(by) if by == act),
        "{text}: {told}"
    );
    let what = match act {
        Act::Create => "create",
        Act::Update => "update",
        Act::Delete => "delete",
    };
    let said = format!("no permit to {what} this");
    assert_eq!(told.to_string(), said, "{text}");
}

/// The numbers that `text` finds in all of the graph, in order.
fn all(held: &Held, text: &str) -> Vec<i64> {
    let answer = held.gql(text, &BTreeMap::new()).unwrap();
    let number = |value: &Value| {
        let Value::Int64(number) = value else {
            panic!("{text}: {value:?}");
        };
        *number
    };
    let mut numbers: Vec<_> = answer.rows().iter().flatten().map(number).collect();
    numbers.sort_unstable();
    numbers
}

const SUMS: &str = "MATCH (o:Order) RETURN o.sum";

//= docs/queries.md#changing-the-graph
//# nobody can give their post away or take one from someone else
#[test]
fn everyone_writes_what_is_their_own() {
    let held = shop();
    let ada = granted(&OWN_ORDERS, Some("ada"));
    let (written, told) = after(&held, &ada, "MATCH (o:Order) SET o.sum = 5 RETURN o.sum");
    assert_eq!(told, [Value::Int64(5), Value::Int64(5)]);
    assert_eq!(all(&written, SUMS), [5, 5, 30, 40]);
    let (gone, _) = after(&held, &ada, "MATCH (o:Order) DETACH DELETE o");
    assert_eq!(all(&gone, SUMS), [30, 40]);
    let own = "INSERT (:Order {no: 5, buyer: 'ada'})";
    let (made, _) = after(&held, &ada, own);
    assert_eq!(all(&made, "MATCH (o:Order) RETURN o.no"), [1, 2, 3, 4, 5]);
}

//= docs/queries.md#changing-the-graph
//# nobody can give their post away or take one from someone else
#[test]
fn nobody_makes_something_that_is_not_their_own() {
    let held = shop();
    let ada = granted(&OWN_ORDERS, Some("ada"));
    for order in ["{no: 5, buyer: 'bob'}", "{no: 5}", "{buyer: 'ada', sum: 1}"] {
        forbids(
            &held,
            &ada,
            &format!("INSERT (:Order {order})"),
            Act::Create,
        );
    }
    let lines = [ada.clone(), granted(&["MATCH ON NODES Line"], None)].concat();
    let both = "INSERT (:Order&Line {buyer: 'ada'})";
    forbids(&held, &lines, both, Act::Create);
    // It was theirs, and would not be from then on.
    let away = "MATCH (o:Order {no: 1}) SET o.buyer = 'bob'";
    forbids(&held, &ada, away, Act::Update);
    // Nor is it theirs because they say so at once.
    let all_seen = ["MATCH ON NODES Order", READ];
    let bob = [granted(&all_seen, None), granted(&OWN_ORDERS, Some("bob"))].concat();
    let taken = "MATCH (o:Order {no: 1}) SET o.buyer = 'bob'";
    forbids(&held, &bob, taken, Act::Update);
    forbids(
        &held,
        &bob,
        "MATCH (o:Order {no: 1}) DETACH DELETE o",
        Act::Delete,
    );
    let (_, told) = after(
        &held,
        &bob,
        "MATCH (o:Order {no: 3}) SET o.sum = 1 RETURN o.sum",
    );
    assert_eq!(told, [Value::Int64(1)]);
}

#[test]
fn a_property_is_written_where_it_is_permitted() {
    let held = shop();
    let ada = granted(&OWN_ORDERS, Some("ada"));
    forbids(&held, &ada, "MATCH (o:Order) SET o.no = 9", Act::Update);
    forbids(&held, &ada, "MATCH (o:Order) REMOVE o.no", Act::Update);
    // What someone writes and may not read is seen by them till it is done.
    let blind = granted(&[OWN, OWN_ORDERS[3]], Some("ada"));
    let sum = "MATCH (o:Order) SET o.sum = 7 RETURN o.sum";
    let (written, told) = after(&held, &blind, sum);
    assert_eq!(told, [Value::Int64(7), Value::Int64(7)]);
    let (_, later) = after(&written, &blind, "MATCH (o:Order) RETURN o.sum");
    assert_eq!(later, [Value::Null, Value::Null]);
    assert_eq!(all(&written, SUMS), [7, 7, 30, 40]);
    // What was there and is hidden stays, though all is said anew.
    let whole = "MATCH (o:Order {no: 1}) SET o = {sum: 8}";
    let sees_no = granted(
        &[OWN, "READ ON NODES Order {no}", OWN_ORDERS[3]],
        Some("ada"),
    );
    forbids(&held, &sees_no, whole, Act::Update);
}

//= docs/queries.md#changing-the-graph
//# Deleting a node deletes its edges, hidden ones included
#[test]
fn hidden_edges_go_with_their_vertex() {
    let held = shop();
    let ada = granted(&OWN_ORDERS, Some("ada"));
    // They see no edge of it, so there is none to them.
    let (gone, _) = after(&held, &ada, "MATCH (o:Order {no: 1}) DELETE o");
    assert_eq!(all(&gone, "MATCH (o:Order) RETURN o.no"), [2, 3, 4]);
    assert_eq!(all(&gone, "MATCH (l:Line) RETURN l.no"), [1, 2, 3, 4]);
    assert_eq!(all(&gone, "MATCH ()-[b:BY]->() RETURN b.no"), [2, 3]);
    assert_eq!(
        all(&gone, "MATCH (:Line)-[:OF]->(o) RETURN o.no"),
        [2, 3, 3, 4]
    );
    let edges = ["MATCH ON NODES Person", "MATCH ON EDGES BY"];
    let sees = [ada, granted(&edges, None)].concat();
    let told = fault(
        &held,
        &sees,
        &[Text::gql("MATCH (o:Order {no: 1}) DELETE o")],
    );
    assert!(matches!(told, Fault::HasEdges), "{told}");
    // To take a vertex away takes its edges, which only one of the edges alone
    // needs a permit for.
    forbids(&held, &sees, "MATCH ()-[b:BY]->() DELETE b", Act::Delete);
}

#[test]
fn an_edge_is_made_where_its_ends_are_so() {
    let held = shop();
    let some = [
        "MATCH ON NODES *",
        READ,
        "READ ON NODES Person {who}",
        "MATCH ON EDGES BY",
        "CREATE ON EDGES BY FOR (o:Order)-[b:BY]->(p:Person) \
         WHERE o.buyer = MSG_CALLER() AND p.who = MSG_CALLER()",
        "DELETE ON EDGES BY FOR (o:Order)-[b:BY]->(p:Person) WHERE p.who = MSG_CALLER()",
        "UPDATE ON EDGES BY FOR ()-[b:BY]->() WHERE b.no = 3",
    ];
    let bob = granted(&some, Some("bob"));
    let to = |no: i64, who: &str| {
        format!(
            "MATCH (o:Order {{no: {no}}}), (p:Person {{who: '{who}'}}) INSERT (o)-[:BY {{no: 9}}]->(p)"
        )
    };
    let (made, _) = after(&held, &bob, &to(3, "bob"));
    assert_eq!(all(&made, "MATCH ()-[b:BY]->() RETURN b.no"), [1, 2, 3, 9]);
    forbids(&held, &bob, &to(3, "ada"), Act::Create);
    forbids(&held, &bob, &to(1, "bob"), Act::Create);
    let off = |who: &str| format!("MATCH ()-[b:BY]->(p:Person {{who: '{who}'}}) DELETE b");
    let (gone, _) = after(&held, &bob, &off("bob"));
    assert_eq!(all(&gone, "MATCH ()-[b:BY]->() RETURN b.no"), [1, 2]);
    forbids(&held, &bob, &off("ada"), Act::Delete);
    let set = |who: &str, no: i64| {
        format!("MATCH ()-[b:BY]->(p:Person {{who: '{who}'}}) SET b.no = {no}")
    };
    forbids(&held, &bob, &set("ada", 3), Act::Update);
    forbids(&held, &bob, &set("bob", 4), Act::Update);
    let _done = after(&held, &bob, &set("bob", 3));
}

//= docs/queries.md#changing-the-graph
//# Giving a label to a node that exists takes `CREATE` on that label without a
//# condition.
#[test]
fn a_label_is_given_by_one_who_may_make_anything_with_it() {
    let held = shop();
    let own = granted(&OWN_ORDERS, Some("ada"));
    let with = |said: &str| [own.clone(), granted(&[said], Some("ada"))].concat();
    let vip = "MATCH (o:Order {no: 1}) SET o:Vip";
    let kept = vec![1];
    let count = "MATCH (o:Vip) RETURN o.no";
    let (made, _) = after(&held, &with("CREATE ON NODES Vip"), vip);
    assert_eq!(all(&made, count), kept);
    forbids(&held, &with("CREATE ON NODES Vip {no}"), vip, Act::Create);
    let mine = "CREATE ON NODES Vip FOR (v:Vip) WHERE v.buyer = MSG_CALLER()";
    let (by_rule, _) = after(&held, &with(mine), vip);
    assert_eq!(all(&by_rule, count), kept);
    let of_bob = "CREATE ON NODES Vip FOR (v:Vip) WHERE v.buyer = 'bob'";
    forbids(&held, &with(of_bob), vip, Act::Create);
    let some = "CREATE ON NODES Vip {no} FOR (v:Vip) WHERE v.buyer = MSG_CALLER()";
    forbids(&held, &with(some), vip, Act::Create);
    // Which only a program can say.
    let number = Extent::Property(Name::new("no").unwrap());
    let any = Permit::new(Selected::AllNodes, Right::Create(number));
    let any = [own.clone(), vec![any]].concat();
    forbids(&held, &any, vip, Act::Create);
    let (by_any, _) = after(&held, &with("CREATE ON NODES *"), vip);
    assert_eq!(all(&by_any, count), kept);

    let off = "MATCH (o:Order {no: 1}) REMOVE o:Vip";
    let sees = [
        with("MATCH ON NODES Vip"),
        granted(&["CREATE ON NODES Vip"], None),
    ]
    .concat();
    forbids(&made, &sees, off, Act::Delete);
    let may = [sees, granted(&["DELETE ON NODES Vip"], None)].concat();
    let (gone, _) = after(&made, &may, off);
    assert_eq!(all(&gone, count), [0; 0]);
    // One who does not see that it has the label takes nothing off it.
    let blind = with("DELETE ON NODES Vip");
    let (kept_on, _) = after(&made, &blind, off);
    assert_eq!(all(&kept_on, count), kept);
}

#[test]
fn a_name_is_told_apart_from_none_by_nobody_who_writes() {
    let held = shop();
    let named = granted(&["CREATE ON NODES Order {no}"], None);
    let any = granted(&["CREATE ON NODES Order"], None);
    let every = granted(&["CREATE ON NODES *"], None);
    let told = |permits: &[Permit], text: &str| {
        let told = wrote(&mut held.clone(), permits, &[Text::gql(text)]);
        match told {
            Ok(_) => "done".to_owned(),
            Err(Failed::Unfit(Unfit::Refused(Refused::Unlearned(unheard)))) => {
                format!("{} unlearned", unheard.len())
            }
            Err(other) => other.to_string(),
        }
    };
    let named_so = "INSERT (:Order {no: 1})";
    assert_eq!(told(&named, named_so), "done", "a permit names it");
    for name in ["sum", "never"] {
        let order = format!("INSERT (:Order {{{name}: 1}})");
        assert_eq!(told(&named, &order), "1 unlearned", "{name}");
        assert_eq!(told(&any, &order), "done", "{name}");
    }
    for label in ["Person", "Never"] {
        let of = format!("INSERT (:{label})");
        assert_eq!(told(&any, &of), "1 unlearned", "{label}");
        assert_eq!(told(&every, &of), "done", "{label}");
    }
}

#[test]
fn what_is_done_at_once_is_permitted_as_the_edits_before_leave_it() {
    let held = shop();
    let ada = granted(&OWN_ORDERS, Some("ada"));
    let texts = |all: &[&str]| all.iter().copied().map(Text::gql).collect::<Vec<_>>();
    let mut own = held.clone();
    let told = wrote(
        &mut own,
        &ada,
        &texts(&[
            "INSERT (:Order {no: 5, buyer: 'ada'})",
            "MATCH (o:Order {no: 5}) SET o.sum = 50",
            "MATCH (o:Order) RETURN sum(o.sum)",
            "MATCH (o:Order {no: 1}) DELETE o",
            "MATCH (o:Order) RETURN count(*)",
        ]),
    );
    assert_eq!(told.unwrap(), [Value::Int64(80), Value::Int64(2)]);
    assert_eq!(all(&own, SUMS), [20, 30, 40, 50]);
    let last = texts(&[
        "MATCH (o:Order {no: 1}) DELETE o",
        "INSERT (:Order {no: 6, buyer: 'bob'})",
    ]);
    assert!(matches!(
        fault(&held, &ada, &last),
        Fault::Forbidden(Act::Create)
    ));
}

/// People who are sold things, a sale made by its number.
fn sales() -> Asked {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE person (no BIGINT PRIMARY KEY, name TEXT NOT NULL)");
    asked.does(
        "CREATE TABLE sale (no BIGINT PRIMARY KEY, buyer TEXT NOT NULL, \
         state TEXT NOT NULL DEFAULT 'new', cost BIGINT NOT NULL DEFAULT 3, \
         price BIGINT, seller BIGINT REFERENCES person, CHECK (price > cost))",
    );
    asked.writes("INSERT (:person {no: 1, name: 'Ada'}), (:person {no: 2, name: 'Bob'})");
    asked.writes(
        "INSERT (:sale {no: 1, buyer: 'ada', price: 5, seller: 1}), \
         (:sale {no: 2, buyer: 'bob', price: 9, cost: 8})",
    );
    asked
}

const SALES: [&str; 5] = [
    "MATCH ON NODES sale FOR (s:sale) WHERE s.buyer = MSG_CALLER()",
    "READ ON NODES sale {no, buyer, state, price}",
    "CREATE ON NODES sale {no, buyer, price, seller} FOR (s:sale) WHERE s.buyer = MSG_CALLER()",
    "UPDATE ON NODES sale {price, no} FOR (s:sale) WHERE s.buyer = MSG_CALLER()",
    "DELETE ON NODES sale FOR (s:sale) WHERE s.buyer = MSG_CALLER()",
];

fn told(held: &Held, permits: &[Permit], text: &str) -> String {
    match wrote(&mut held.clone(), permits, &[Text::sql(text)]) {
        Ok(rows) => format!("{rows:?}"),
        Err(Failed::Broken(Broken::Fault(fault))) => fault.to_string(),
        Err(other) => format!("else: {other}"),
    }
}

//= docs/queries.md#changing-the-graph
//# the error would tell which values exist
#[test]
fn nobody_is_told_by_an_error_of_what_they_do_not_see() {
    let asked = sales();
    let held = asked.held();
    let ada = granted(&SALES, Some("ada"));
    let unwitting = Fault::Unwitting.to_string();
    // Whether another has the number, be there one or not.
    for no in [2, 7] {
        let row = format!("INSERT INTO sale (no, buyer) VALUES ({no}, 'ada')");
        assert_eq!(told(held, &ada, &row), unwitting, "{no}");
        let other = format!("UPDATE sale SET no = {no}");
        assert_eq!(told(held, &ada, &other), unwitting, "{no}");
    }
    // Whether what it costs is less.
    for price in [1, 4] {
        let text = format!("UPDATE sale SET price = {price}");
        assert_eq!(told(held, &ada, &text), unwitting, "{price}");
    }
    let keys = granted(
        &["MATCH ON NODES sale", "READ ON NODES sale {no, cost}"],
        None,
    );
    let knows = [ada, keys].concat();
    let one = "INSERT INTO sale (no, buyer) VALUES (7, 'ada')";
    assert_eq!(told(held, &knows, one), "[]");
    let taken = "INSERT INTO sale (no, buyer) VALUES (2, 'ada')";
    assert_ne!(told(held, &knows, taken), "[]");
    let price = "UPDATE sale SET price = 4 WHERE no = 1";
    assert_eq!(told(held, &knows, price), "[]");
    // Whether there is a person of that number.
    for person in [1, 7] {
        let sold = format!("INSERT INTO sale (no, buyer, seller) VALUES (8, 'ada', {person})");
        assert_eq!(told(held, &knows, &sold), unwitting, "{person}");
    }
}

#[test]
fn what_is_hidden_of_a_new_row_has_its_default() {
    let asked = sales();
    let mut held = asked.held().clone();
    let keys = granted(&["MATCH ON NODES sale", "READ ON NODES sale {no}"], None);
    let ada = [granted(&SALES, Some("ada")), keys].concat();
    let row = "INSERT INTO sale (no, buyer, price) VALUES (7, 'ada', 6) RETURNING state, price";
    let told = wrote(&mut held, &ada, &[Text::sql(row)]);
    assert_eq!(told.unwrap(), [text("new"), Value::Int64(6)]);
    let costs = "MATCH (s:sale {no: 7}) RETURN s.cost";
    assert_eq!(all(&held, costs), [3]);
    // It costs more than that, which they cannot be told.
    let cheap = "INSERT INTO sale (no, buyer, price) VALUES (7, 'ada', 2)";
    let error = wrote(&mut asked.held().clone(), &ada, &[Text::sql(cheap)]);
    let Err(Failed::Broken(Broken::Fault(fault))) = error else {
        panic!("{error:?}");
    };
    assert!(matches!(fault, Fault::Unfitting), "{fault}");
}

#[test]
fn a_row_that_hidden_ones_name_is_not_taken_away() {
    let asked = sales();
    let staff = granted(
        &[
            "MATCH ON NODES person",
            "READ ON NODES person",
            "DELETE ON NODES person",
        ],
        None,
    );
    let gone = |no: i64| format!("DELETE FROM person WHERE no = {no}");
    let unwitting = Fault::Unwitting.to_string();
    assert_eq!(told(asked.held(), &staff, &gone(1)), unwitting);
    assert_eq!(told(asked.held(), &staff, &gone(2)), unwitting);
    let whole = "MATCH (p:person {no: 2}) DELETE p";
    let why = fault(asked.held(), &staff, &[Text::gql(whole)]);
    assert!(matches!(why, Fault::Unwitting), "{why}");
    let sees = granted(
        &["MATCH ON NODES sale", "READ ON NODES sale {seller}"],
        None,
    );
    let knows = [staff, sees].concat();
    assert_eq!(told(asked.held(), &knows, &gone(2)), "[]");
    assert_ne!(told(asked.held(), &knows, &gone(1)), "[]");
}

#[test]
fn a_row_goes_by_the_permit_for_its_table() {
    let mut asked = sales();
    asked.writes("MATCH (p:person) SET p:Staff");
    let of = |label: &str| {
        [
            format!("MATCH ON NODES {label}"),
            format!("READ ON NODES {label}"),
        ]
    };
    let seen = [of("person"), of("Staff")].concat();
    let seen: Vec<_> = seen.iter().map(String::as_str).collect();
    let may = [
        granted(&seen, None),
        granted(&["DELETE ON NODES person"], None),
    ]
    .concat();
    let sale = ["MATCH ON NODES sale", "READ ON NODES sale {seller}"];
    let may = [may, granted(&sale, None)].concat();
    let mut held = asked.held().clone();
    let gone = [Text::sql("DELETE FROM person WHERE no = 2")];
    let _done = wrote(&mut held, &may, &gone).unwrap();
    assert_eq!(all(&held, "MATCH (p:person) RETURN p.no"), [1]);
    assert_eq!(all(&held, "MATCH (p:Staff) RETURN count(*)"), [2]);
    // To write a column of it is another thing.
    forbids(
        asked.held(),
        &may,
        "MATCH (p:person {no: 2}) REMOVE p.name",
        Act::Update,
    );
    let whole = "MATCH (p:person {no: 2}) DELETE p";
    forbids(asked.held(), &may, whole, Act::Delete);
}

#[test]
fn an_index_has_what_is_written_of_it() {
    let held = shop().indexed(["Order", "sum"], Sharing::Many).ready();
    let ada = granted(&OWN_ORDERS, Some("ada"));
    let (written, _) = after(&held, &ada, "MATCH (o:Order) SET o.sum = 30");
    assert!(written.is_indexed_right());
    assert_eq!(
        all(&written, "MATCH (o:Order {sum: 30}) RETURN o.no"),
        [1, 2, 3]
    );
}

/// People, and what they owe each other.
fn debts() -> Asked {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE person (no BIGINT)");
    asked.does("CREATE TABLE other (no BIGINT)");
    asked.does(
        "CREATE EDGE TABLE owes (FROM person TO person, sum BIGINT CHECK (sum > 0), \
         note TEXT, rate BIGINT NOT NULL DEFAULT 1)",
    );
    asked.writes("INSERT (a:person {no: 1})-[:owes {sum: 5}]->(b:person {no: 2})");
    asked
}

#[test]
fn a_column_of_edges_is_known_to_one_who_may_write_it() {
    let asked = debts();
    let some = granted(
        &[
            "MATCH ON NODES person",
            "MATCH ON EDGES owes",
            "READ ON EDGES owes {sum}",
            "UPDATE ON EDGES owes {note}",
        ],
        None,
    );
    let of = |column: &str| told(asked.held(), &some, &format!("SELECT {column} FROM owes"));
    assert_eq!(of("sum"), "[Int64(5)]");
    assert_eq!(of("note"), "[Null]");
    assert_eq!(of("rate"), of("none").replace("none", "rate"));
}

#[test]
fn why_an_edge_is_refused_is_told_to_one_who_sees_all_there_may_be() {
    let asked = debts();
    let edges = [
        "MATCH ON EDGES owes",
        "READ ON EDGES owes",
        "CREATE ON EDGES owes",
        "READ ON NODES person",
    ];
    let edges = granted(&edges, None);
    let nothing = "MATCH (p:person {no: 1}) INSERT (p)-[:owes {sum: 0}]->(p)";
    let why = |seen: &str| {
        let may = [edges.clone(), granted(&[seen], None)].concat();
        fault(asked.held(), &may, &[Text::gql(nothing)])
    };
    let all_seen = why("MATCH ON NODES person");
    assert!(matches!(all_seen, Fault::Breach(_)), "{all_seen}");
    let some_seen = why("MATCH ON NODES person FOR (p:person) WHERE p.no = 1");
    assert!(matches!(some_seen, Fault::Unfitting), "{some_seen}");
}

#[test]
fn why_an_edge_is_refused_is_not_told_to_one_who_sees_all_there_may_be_at_one_end() {
    let mut half = debts();
    half.does("CREATE EDGE TABLE has (FROM person TO other, sum BIGINT CHECK (sum > 0))");
    let has = [
        "MATCH ON NODES person",
        "MATCH ON NODES other FOR (o:other) WHERE o.no = 1",
        "MATCH ON EDGES has",
        "READ ON EDGES has",
        "CREATE ON EDGES has",
    ];
    half.writes("INSERT (:other {no: 1})");
    let nothing = "MATCH (p:person), (o:other) INSERT (p)-[:has {sum: 0}]->(o)";
    let told = fault(half.held(), &granted(&has, None), &[Text::gql(nothing)]);
    assert!(matches!(told, Fault::Unfitting), "{told}");
}

#[test]
fn a_vertex_leaves_a_table_where_hidden_edges_may_hold_it_only_unwittingly() {
    let asked = debts();
    let may = [
        "MATCH ON NODES person",
        "READ ON NODES person",
        "DELETE ON NODES person",
        "UPDATE ON NODES person",
    ];
    let may = granted(&may, None);
    let off = "MATCH (p:person {no: 2}) REMOVE p:person";
    let why = |held, permits: &[Permit]| fault(held, permits, &[Text::gql(off)]).to_string();
    let unwitting = Fault::Unwitting.to_string();
    assert_eq!(why(asked.held(), &may), unwitting);
    let sees = [may.clone(), granted(&["MATCH ON EDGES owes"], None)].concat();
    assert_ne!(why(asked.held(), &sees), unwitting);
    // Of a table where it can be but the one end.
    let mut one = Asked::default();
    one.does("CREATE TABLE person (no BIGINT)");
    one.does("CREATE TABLE other (no BIGINT)");
    one.does("CREATE EDGE TABLE has (FROM person TO other)");
    one.writes("INSERT (:person {no: 2})");
    assert_eq!(why(one.held(), &may), unwitting);
}

#[test]
fn a_row_goes_that_hidden_ones_would_go_with_or_forget() {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE person (no BIGINT PRIMARY KEY)");
    asked.does("CREATE TABLE note (of BIGINT REFERENCES person ON DELETE CASCADE)");
    asked.does("CREATE TABLE gift (of BIGINT REFERENCES person ON DELETE SET NULL)");
    asked.writes("INSERT (:person {no: 1}), (:note {of: 1}), (:gift {of: 1})");
    let staff = [
        "MATCH ON NODES person",
        "READ ON NODES person",
        "DELETE ON NODES person",
    ];
    let mut held = asked.held().clone();
    let gone = [Text::sql("DELETE FROM person WHERE no = 1")];
    let _done = wrote(&mut held, &granted(&staff, None), &gone).unwrap();
    assert_eq!(all(&held, "MATCH (n:note) RETURN count(*)"), [0]);
    assert_eq!(
        all(&held, "MATCH (g:gift) WHERE g.of IS NULL RETURN count(*)"),
        [1]
    );
}

#[test]
fn what_is_hidden_of_a_new_edge_has_its_default() {
    let mut held = debts().held().clone();
    let may = [
        "MATCH ON NODES person",
        "MATCH ON EDGES owes",
        "CREATE ON EDGES owes {sum}",
    ];
    let made = "MATCH (p:person) INSERT (p)-[:owes {sum: 7}]->(p)";
    let _made = wrote(&mut held, &granted(&may, None), &[Text::gql(made)]).unwrap();
    let rates = "MATCH ()-[o:owes]->() RETURN o.rate";
    assert_eq!(all(&held, rates), [1, 1, 1]);
}

#[test]
fn an_edge_goes_out_of_sight_with_an_end() {
    let asked = debts();
    let may = [
        "MATCH ON NODES person FOR (p:person) WHERE p.no < 5",
        "READ ON NODES person",
        "UPDATE ON NODES person",
        "MATCH ON EDGES owes",
        "CREATE ON EDGES owes",
    ];
    let texts = [
        "MATCH (p:person {no: 1}), (q:person {no: 2}) INSERT (p)-[:owes {sum: 7}]->(q)",
        "MATCH (p:person {no: 2}) SET p.no = 9",
        "MATCH (p:person)-[o:owes]->() RETURN count(*)",
        "MATCH ()<-[o:owes]-(p:person) RETURN count(*)",
        "MATCH ()-[o:owes]->() RETURN count(*)",
    ];
    let told = wrote(
        &mut asked.held().clone(),
        &granted(&may, None),
        &texts.map(Text::gql),
    );
    assert_eq!(told.unwrap(), [0; 3].map(Value::Int64));
}

#[test]
fn a_number_that_is_hidden_of_a_new_row_is_made_for_it() {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE ticket (whose TEXT, no BIGINT GENERATED ALWAYS AS IDENTITY)");
    let mut held = asked.held().clone();
    let ada = granted(
        &["MATCH ON NODES ticket", "CREATE ON NODES ticket {whose}"],
        None,
    );
    let rows = "INSERT INTO ticket (whose) VALUES ('ada'), ('bob')";
    let _made = wrote(&mut held, &ada, &[Text::sql(rows)]).unwrap();
    assert_eq!(all(&held, "MATCH (t:ticket) RETURN t.no"), [1, 2]);
}

#[test]
fn a_number_that_is_only_made_is_given_by_nobody() {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE ticket (whose TEXT, no BIGINT GENERATED ALWAYS AS IDENTITY)");
    asked.does(
        "CREATE EDGE TABLE next (FROM ticket TO ticket, no BIGINT GENERATED ALWAYS AS IDENTITY)",
    );
    asked.writes("INSERT (:ticket {whose: 'ada'})");
    let all = [
        "MATCH ON NODES ticket",
        "CREATE ON NODES ticket {whose, no}",
        "MATCH ON EDGES next",
        "CREATE ON EDGES next {no}",
    ];
    let ada = granted(&all, None);
    let node = "INSERT (:ticket {whose: 'ada', no: 5})";
    forbids(asked.held(), &ada, node, Act::Create);
    let edge = "MATCH (t:ticket) INSERT (t)-[:next {no: 5}]->(t)";
    forbids(asked.held(), &ada, edge, Act::Create);
}

#[test]
fn a_row_that_hidden_ones_may_name_is_changed_where_none_of_them_says() {
    let asked = sales();
    let staff = [
        "MATCH ON NODES person",
        "READ ON NODES person",
        "UPDATE ON NODES person",
    ];
    let staff = granted(&staff, None);
    let name = "UPDATE person SET name = 'Eve' WHERE no = 1";
    assert_eq!(told(asked.held(), &staff, name), "[]");
    let number = "UPDATE person SET no = 5 WHERE no = 1";
    let unwitting = Fault::Unwitting.to_string();
    assert_eq!(told(asked.held(), &staff, number), unwitting);
}

#[test]
fn an_edge_that_was_made_is_there_for_the_edits_after() {
    let asked = debts();
    let all = [
        "MATCH ON NODES person",
        "READ ON NODES person",
        "MATCH ON EDGES owes",
        "READ ON EDGES owes",
        "CREATE ON EDGES owes",
        "UPDATE ON EDGES owes",
    ];
    let texts = [
        "MATCH (p:person {no: 1}) INSERT (p)-[:owes {sum: 7}]->(p)",
        "MATCH ()-[o:owes {sum: 7}]->() SET o.sum = 8",
        "MATCH ()-[o:owes]->() RETURN sum(o.sum)",
    ];
    let told = wrote(
        &mut asked.held().clone(),
        &granted(&all, None),
        &texts.map(Text::gql),
    );
    assert_eq!(told.unwrap(), [Value::Int64(13)]);
}

#[test]
fn an_edge_that_one_made_and_may_not_see_is_not_there() {
    let asked = debts();
    let may = granted(
        &["MATCH ON NODES person", "CREATE ON EDGES owes {sum}"],
        None,
    );
    let texts = [
        "MATCH (p:person) INSERT (p)-[:owes {sum: 7}]->(p)",
        "MATCH ()-[o:owes]->() RETURN count(*)",
    ];
    let told = wrote(&mut asked.held().clone(), &may, &texts.map(Text::gql));
    assert_eq!(told.unwrap(), [Value::Int64(0)]);
}

#[test]
fn what_is_hidden_of_a_label_that_is_given_has_its_default() {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE member (rank BIGINT NOT NULL DEFAULT 3)");
    asked.writes("INSERT (:Person {no: 1})");
    let may = ["MATCH ON NODES Person", "CREATE ON NODES member"];
    let mut held = asked.held().clone();
    let given = [Text::gql("MATCH (p:Person) SET p:member")];
    let _given = wrote(&mut held, &granted(&may, None), &given).unwrap();
    assert_eq!(all(&held, "MATCH (m:member) RETURN m.rank"), [3]);
}

#[test]
fn what_is_written_in_a_part_stays_in_it() {
    let name = |name| Name::new(name).unwrap();
    let ada = Test::new(name("buyer"), Comparison::Equal, &text("ada")).unwrap();
    let part = SubGraph::default().of_nodes([(name("Order"), vec![ada])]);
    let whole = SubGraph::default();
    let done = |of: &SubGraph, texts: &[&str]| {
        let mut held = shop();
        let texts: Vec<_> = texts.iter().copied().map(Text::gql).collect();
        held.edits_in(&of.allowed(), &texts).map(|()| held)
    };

    let paid = done(&part, &["MATCH (o:Order {no: 1}) SET o.sum = 11"]).unwrap();
    let sums = "MATCH (o:Order {buyer: 'ada'}) RETURN o.sum";
    assert_eq!(all(&paid, sums), [11, 20]);
    let made = "INSERT (:Order {no: 5, buyer: 'ada'})";
    let undone = done(&part, &[made, "MATCH (o:Order {no: 5}) DELETE o"]).unwrap();
    assert_eq!(all(&undone, "MATCH (o:Order {no: 5}) RETURN o.no"), [0; 0]);
    // Of one without labels, too, all may be done where all is seen.
    let bare = ["INSERT ({no: 8})", "MATCH (l {no: 8}) SET l.no = 9"];
    let bared = done(&whole, &bare).unwrap();
    assert_eq!(all(&bared, "MATCH (l {no: 9}) RETURN l.no"), [9]);

    for (text, act) in [
        ("MATCH (o:Order {no: 1}) SET o.buyer = 'bob'", Act::Update),
        ("MATCH (o:Order {no: 1}) REMOVE o:Order", Act::Update),
        ("INSERT (:Unheard {no: 6})", Act::Create),
    ] {
        let left = done(&part, &[text]);
        assert!(
            matches!(&left, Err(Failed::Broken(Broken::Fault(Fault::Outside(by)))) if *by == act),
            "{text}: {left:?}"
        );
    }
}
