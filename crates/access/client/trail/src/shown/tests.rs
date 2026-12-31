use lara_graph::{EdgeLabel, NodeLabel};
use oleaph_feed::Act;
use oleaph_gql::{Catalog, Name, Named, Value};
use oleaph_graph::{Deed, EdgeValue, Ends, GlobalVertexId, Row};
use oleaph_storage::{Deadline, Lifetime, Members, Score, Scores, group};
use serde_json::{Value as Json, json};

use super::{Record, Shown};

fn name(text: &str) -> Name {
    text.parse().unwrap()
}

fn catalog() -> Catalog {
    let names = [
        Named::NodeLabel(name("Person")),
        Named::EdgeLabel(name("KNOWS")),
        Named::Property(name("age")),
    ];
    Catalog::default().learn(&names).unwrap()
}

fn vertex(bits: u64) -> GlobalVertexId {
    GlobalVertexId::from_bits(bits).unwrap()
}

/// Who is so old, as a record keeps it.
fn aged(age: i64) -> Vec<u8> {
    let property = catalog().property(&name("age")).unwrap();
    let value = Value::Int64(age).to_binary_bytes().unwrap();
    let record = Record::of([(property, value)]).unwrap();
    oleaph_data::Value::to_bytes(&record)
}

fn put(key: impl Into<Vec<u8>>, value: impl Into<Vec<u8>>) -> Act {
    Act::Put {
        key: key.into(),
        value: value.into(),
        lifetime: Lifetime::Lasting,
    }
}

fn changed(of: GlobalVertexId, labels: Vec<NodeLabel>) -> Act {
    let row = Row::new(of, labels, Vec::new());
    Act::Graph(Deed::Changed(Box::new(row)))
}

/// The key of the record of the edge that leaves `from`, by `number`.
fn beside(from: u64, number: u64) -> Vec<u8> {
    let index = u32::try_from(from).unwrap();
    oleaph_data::edge_record_key(oleaph_data::NodeId::new(0, index), number)
}

fn shown(acts: &[Act]) -> Vec<Json> {
    let written = |at: Deadline| at.nanos().to_string();
    Shown::by(catalog(), written).all(acts)
}

#[test]
fn a_graph_is_told_by_its_names_in_an_order_to_do_it_in() {
    let person = catalog().node_label(&name("Person")).unwrap();
    let knows = catalog().edge_label(&name("KNOWS")).unwrap().id();
    let [one, two, three] = [1, 2, 3].map(vertex);
    let numbered = Ends::new(one, EdgeLabel::new(knows + 1), two);
    let bare = Ends::new(two, EdgeLabel::new(knows), one);
    let seven = EdgeValue::of(&7_u64).ok();
    let acts = [
        Act::Graph(Deed::Gone(three)),
        Act::Graph(Deed::Linked(numbered, seven)),
        Act::Graph(Deed::Unlinked(bare, None)),
        put(beside(1, 7), aged(3)),
        put(group::record(one), aged(42)),
        put(beside(2, 5), aged(4)),
        changed(one, vec![person, NodeLabel::new(9)]),
        changed(two, Vec::new()),
    ];
    let edge = |op, properties: Option<Json>| {
        let mut edge = json!({"id": "1-7", "from": 1, "to": 2, "label": "KNOWS"});
        if let Some(properties) = properties {
            let _none = edge
                .as_object_mut()
                .unwrap()
                .insert("properties".into(), properties);
        }
        json!({"op": op, "edge": edge})
    };
    let ann = json!({"id": 1, "labels": ["Person", "9"], "properties": {"age": 42}});
    let wanted = [
        json!({"op": "put", "node": ann}),
        json!({"op": "put", "node": {"id": 2, "labels": [], "properties": {}}}),
        edge("put", Some(json!({"age": 3}))),
        json!({"op": "delete", "edge": {"from": 2, "to": 1, "label": "KNOWS"}}),
        json!({"op": "put", "edge": {"id": "2-5", "properties": {"age": 4}}}),
        json!({"op": "delete", "node": {"id": 3}}),
    ];
    assert_eq!(shown(&acts), wanted);
    let acts = [
        Act::Graph(Deed::Unlinked(numbered, seven)),
        put(beside(1, 7), aged(3)),
        Act::Removed(beside(1, 7)),
    ];
    assert_eq!(shown(&acts), [edge("delete", None)]);
}

#[test]
fn what_a_program_keeps_with_an_edge_is_told_as_it_is() {
    let ends = Ends::new(vertex(1), EdgeLabel::new(4), vertex(2));
    let acts = [Act::Graph(Deed::Linked(
        ends,
        EdgeValue::of(&[1_u8, 2]).ok(),
    ))];
    let edge = json!({"from": 1, "to": 2, "label": "4", "value": "0x0102"});
    assert_eq!(shown(&acts), [json!({"op": "put", "edge": edge})]);
}

#[test]
fn names_that_a_moment_gives_hold_in_it() {
    let written = |_at| String::new();
    let mut shown = Shown::by(Catalog::default(), written);
    let person = catalog().node_label(&name("Person")).unwrap();
    let acts = [
        changed(vertex(1), vec![person]),
        put(group::catalog(), catalog().encode().unwrap()),
    ];
    let node = json!({"id": 1, "labels": ["Person"], "properties": {}});
    assert_eq!(shown.all(&acts), [json!({"op": "put", "node": node})]);
}

#[test]
fn keys_are_told_but_those_a_space_keeps_for_itself() {
    let acts = [
        put("app/shop/a", "1"),
        put(group::grants(), "secret"),
        Act::Removed(group::done(b"id")),
        Act::Removed(b"plain".to_vec()),
        Act::Put {
            key: vec![0xF0, 1],
            value: vec![0xFF],
            lifetime: Lifetime::Until(Deadline::from_nanos(5)),
        },
    ];
    let bytes = |text: &str| json!({"base64": text});
    let wanted = [
        json!({"op": "put", "key": "app/shop/a", "value": "1"}),
        json!({"op": "delete", "key": "plain"}),
        json!({"op": "put", "key": bytes("8AE="), "value": bytes("/w=="), "expires": "5"}),
    ];
    assert_eq!(shown(&acts), wanted);
}

#[test]
fn redis_keys_are_told_piece_by_piece() {
    let key = |tag: &[u8]| group::key(b"k", tag);
    let member = |tag: &[u8], name: &[u8]| Members::new(key(tag)).member(name).key().to_vec();
    let board = Scores::new(key(b"z"));
    let score = Score::new(1.5).unwrap();
    let acts = [
        put(key(b"s"), "v"),
        Act::Removed(key(b"s")),
        put(key(b"h"), "count"),
        put(member(b"h", b"gold"), "3"),
        put(member(b"S", b"ann"), ""),
        put(member(b"l", &7_u64.to_be_bytes()), "x"),
        put(board.scored(b"ann").key(), score.encode()),
        put(board.ranked(score, b"ann"), ""),
        Act::Removed(board.scored(b"bob").key().to_vec()),
    ];
    let wanted = [
        json!({"op": "put", "redis": {"key": "k", "type": "string"}, "value": "v"}),
        json!({"op": "delete", "redis": {"key": "k", "type": "string"}}),
        json!({"op": "put", "redis": {"key": "k", "type": "hash", "field": "gold"}, "value": "3"}),
        json!({"op": "put", "redis": {"key": "k", "type": "set", "member": "ann"}}),
        json!({
            "op": "put",
            "redis": {"key": "k", "type": "list", "place": "00000000000000000007"},
            "value": "x",
        }),
        json!({"op": "put", "redis": {"key": "k", "type": "zset", "member": "ann"}, "value": 1.5}),
        json!({"op": "delete", "redis": {"key": "k", "type": "zset", "member": "bob"}}),
    ];
    assert_eq!(shown(&acts), wanted);
}
