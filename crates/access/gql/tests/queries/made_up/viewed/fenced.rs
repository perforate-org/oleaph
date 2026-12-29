//! What someone finds by an index in which what they see lies together.

use std::collections::BTreeMap;

use oleaph_gql::Sharing;

use super::provided::{granted, numbers};
use crate::graph::Held;

const OWN: &str = "MATCH ON NODES Order FOR (o:Order) WHERE o.buyer = MSG_CALLER()";
const OPEN: &str = "MATCH ON NODES Order FOR (o:Order) WHERE o.open = TRUE";
const NO: &str = "READ ON NODES Order {no}";
const ID: &str = "READ ON NODES Order {id}";

/// Orders of two people and nobody, many of a number: hidden from Ada are `others`
/// of each number that she has, besides.
fn shop(others: usize) -> Held {
    let mut held = Held::new(&[], &[], &[]);
    let mut add = |id: usize, no: usize, buyer: &str, open: &str| {
        let text = format!("INSERT (:Order {{id: {id}, no: {no}, buyer: {buyer}, open: {open}}})");
        let _done = held.edit(&text, &BTreeMap::new()).unwrap();
    };
    for id in 0..12 {
        add(
            id,
            id % 4,
            "'ada'",
            ["TRUE", "TRUE", "FALSE", "FALSE"][id % 4],
        );
        add(20 + id, id % 5, "'bob'", ["TRUE", "FALSE", "NULL"][id % 3]);
    }
    for id in 0..others {
        add(100 + id, id % 4, ["'bob'", "NULL"][id % 5 % 2], "FALSE");
    }
    held
}

const ASKED: [&str; 7] = [
    "MATCH (o:Order {no: 1}) RETURN o.id",
    "MATCH (o:Order) WHERE o.no >= 1 AND o.no < 3 RETURN o.id",
    "MATCH (o:Order) WHERE o.no > 1 RETURN o.id",
    "MATCH (o:Order {no: 9}) RETURN o.id",
    "MATCH (o:Order {no: 1}), (p:Order {no: 2}) RETURN o.id + p.id * 1000",
    "MATCH (o:Order {no: 1}) RETURN COUNT(*)",
    "FOR n IN [0, 3, 0] MATCH (o:Order {no: n}) RETURN o.id",
];

#[test]
fn it_finds_what_is_seen() {
    let plain = || shop(8).indexed(["Order", "no"], Sharing::Many);
    let whole = plain().ready();
    let some = plain().indexed_by("Order", &["buyer", "no"]).ready();
    let each = plain()
        .indexed_by("Order", &["buyer", "no", "id"])
        .indexed_by("Order", &["open", "no"])
        .ready();
    for said in [
        &[OWN, NO, ID][..],
        &[OWN, OPEN, NO, ID],
        &[OPEN, NO, ID],
        &[OWN, ID],
        &[
            OWN,
            "MATCH ON NODES Order FOR (o:Order) WHERE o.no = 2",
            NO,
            ID,
        ],
    ] {
        for who in ["ada", "bob", "cyd"] {
            let allowed = granted(said, Some(who));
            for text in ASKED {
                let [found, by_some, by_each] =
                    [&whole, &some, &each].map(|held| numbers(held, &allowed, text));
                assert_eq!(by_some, found, "{said:?} {who} {text}");
                assert_eq!(by_each, found, "{said:?} {who} {text}");
            }
        }
    }
}

#[test]
fn it_comes_by_nothing_that_is_hidden() {
    let cost = |others, said: &[&str]| {
        let held = shop(others).indexed(["Order", "no"], Sharing::Many);
        let held = held.indexed_by("Order", &["buyer", "no"]);
        let held = held.indexed_by("Order", &["open", "no"]).ready();
        let allowed = granted(said, Some("ada"));
        ASKED.map(|text| {
            let before = [held.scans(), held.looks(), held.looked_at()];
            let found = numbers(&held, &allowed, text).len();
            let after = [held.scans(), held.looks(), held.looked_at()];
            assert_eq!(after[0], before[0], "{text}: not all are looked at");
            (found, after[1] - before[1], after[2] - before[2])
        })
    };
    for said in [&[OWN, NO, ID][..], &[OWN, OPEN, NO, ID]] {
        let alone = cost(0, said);
        assert_eq!(cost(60, said), alone, "{said:?}");
        // What has another number is not come by either.
        assert!(alone[0].0 >= 3 && alone[0].2 < alone[2].2, "{alone:?}");
    }
}
