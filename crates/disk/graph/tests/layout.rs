//! The bytes of values at edges and nodes, against those `layout.json` gives:
//! `@oleaph/data` (`crates/access/data/js`) reads the same file, so both lay
//! them out alike.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test code: a failure should panic with context"
)]

use lara_graph::Value;
use oleaph_graph::{EdgeValue, PropertyValue};
use serde_json::Value as Json;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut text, byte| {
        use std::fmt::Write as _;
        let _written = write!(text, "{byte:02x}");
        text
    })
}

/// The bytes an edge carries `value` as, and those a node has it as.
fn laid<V: Value>(value: &V) -> [String; 2] {
    let (edge, node) = (EdgeValue::of(value), PropertyValue::of(value));
    [hex(edge.unwrap().bytes()), hex(node.unwrap().bytes())]
}

/// `value`, of the type `kind` names, laid out.
fn typed(kind: &str, value: &str) -> [String; 2] {
    match kind {
        "u8" => laid(&value.parse::<u8>().unwrap()),
        "u16" => laid(&value.parse::<u16>().unwrap()),
        "u32" => laid(&value.parse::<u32>().unwrap()),
        "u64" => laid(&value.parse::<u64>().unwrap()),
        "u128" => laid(&value.parse::<u128>().unwrap()),
        "i8" => laid(&value.parse::<i8>().unwrap()),
        "i16" => laid(&value.parse::<i16>().unwrap()),
        "i32" => laid(&value.parse::<i32>().unwrap()),
        "i64" => laid(&value.parse::<i64>().unwrap()),
        "i128" => laid(&value.parse::<i128>().unwrap()),
        "f32" => laid(&value.parse::<f32>().unwrap()),
        "f64" => laid(&value.parse::<f64>().unwrap()),
        "bool" => laid(&value.parse::<bool>().unwrap()),
        "raw3" => {
            let [_, bytes @ ..] =
                (0x0100_0000 | u32::from_str_radix(value, 16).unwrap()).to_be_bytes();
            laid(&bytes)
        }
        other => panic!("no type {other}"),
    }
}

#[test]
fn values_lie_as_the_layout_says() {
    let layout: Json = serde_json::from_str(include_str!("layout.json")).unwrap();
    let text = |each: &Json, field: &str| each[field].as_str().unwrap().to_owned();
    for each in layout["values"].as_array().unwrap() {
        let expected = ["edge", "node"].map(|field| text(each, field));
        let found = typed(&text(each, "type"), &text(each, "value"));
        assert_eq!(found, expected, "{each}");
    }
}
