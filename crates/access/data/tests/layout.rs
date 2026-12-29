//! The layout of keys and values, against the bytes `layout.json` gives:
//! `@oleaph/data` (`crates/access/data/js`) reads the same file, so both lay
//! out keys and values alike.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test code: a failure should panic with context"
)]

use oleaph_data::{
    Format, Key as _, KeyPart, Malformed, Map, NodeId, Raw, Value, marked, unmarked,
};
use serde_json::Value as Json;

fn layout() -> Json {
    serde_json::from_str(include_str!("layout.json")).unwrap()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut text, byte| {
        use std::fmt::Write as _;
        let _written = write!(text, "{byte:02x}");
        text
    })
}

fn unhex(text: &str) -> Vec<u8> {
    text.as_bytes()
        .chunks(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}

fn number<T: std::str::FromStr>(value: &Json) -> T
where
    T::Err: std::fmt::Debug,
{
    value.as_str().unwrap().parse().unwrap()
}

/// Encodes `value` as `kind`, and checks it reads back from the bytes.
fn part<T: KeyPart + PartialEq + std::fmt::Debug>(value: &T, out: &mut Vec<u8>) {
    let mut own = Vec::new();
    value.put(&mut own);
    assert_eq!(T::decode(&own).unwrap(), *value, "round trip");
    out.extend_from_slice(&own);
}

/// The bytes of `value` as the key part `kind`.
fn key(kind: &Json, value: &Json, out: &mut Vec<u8>) {
    if let (Some(kinds), Some(values)) = (kind.as_array(), value.as_array()) {
        // A tuple lies as its parts, one after another.
        for (each, said) in kinds.iter().zip(values) {
            key(each, said, out);
        }
        return;
    }
    match kind.as_str().unwrap() {
        "u8" => part(&number::<u8>(value), out),
        "u16" => part(&number::<u16>(value), out),
        "u32" => part(&number::<u32>(value), out),
        "u64" => part(&number::<u64>(value), out),
        "i8" => part(&number::<i8>(value), out),
        "i16" => part(&number::<i16>(value), out),
        "i32" => part(&number::<i32>(value), out),
        "i64" => part(&number::<i64>(value), out),
        "u128" => part(&number::<u128>(value), out),
        "i128" => part(&number::<i128>(value), out),
        "text" => part(&value.as_str().unwrap().to_owned(), out),
        "bytes" => part(&unhex(value.as_str().unwrap()), out),
        "bool" => part(&value.as_bool().unwrap(), out),
        "node" => {
            let [_, _, high, low, a, b, c, d] = number::<u64>(value).to_be_bytes();
            let partition = u16::from_be_bytes([high, low]);
            part(
                &NodeId::new(partition, u32::from_be_bytes([a, b, c, d])),
                out,
            );
        }
        other => panic!("no key kind {other}"),
    }
}

fn keyed(kind: &Json, value: &Json) -> Vec<u8> {
    let mut bytes = Vec::new();
    key(kind, value, &mut bytes);
    bytes
}

#[test]
fn keys_lie_as_the_layout_says() {
    for each in layout()["keys"].as_array().unwrap() {
        assert_eq!(
            hex(&keyed(&each["kind"], &each["value"])),
            each["hex"],
            "{each}"
        );
    }
    let tuple = ("alice".to_owned(), 42_u64);
    assert_eq!(
        hex(&{
            let mut bytes = Vec::new();
            tuple.encode(&mut bytes);
            bytes
        }),
        hex(&keyed(
            &serde_json::json!(["text", "u64"]),
            &serde_json::json!(["alice", "42"])
        )),
        "a tuple lies as its parts"
    );
}

fn value<T: Value + PartialEq + std::fmt::Debug>(value: &T) -> String {
    let bytes = value.to_bytes();
    assert_eq!(T::from_bytes(bytes.clone()).unwrap(), *value, "round trip");
    hex(&bytes)
}

#[test]
fn values_lie_as_the_layout_says() {
    for each in layout()["values"].as_array().unwrap() {
        let said = &each["value"];
        let bytes = match each["kind"].as_str().unwrap() {
            "u8" => value(&number::<u8>(said)),
            "u32" => value(&number::<u32>(said)),
            "u128" => value(&number::<u128>(said)),
            "i32" => value(&number::<i32>(said)),
            "i64" => value(&number::<i64>(said)),
            "i128" => value(&number::<i128>(said)),
            "u64" => value(&number::<u64>(said)),
            "text" => value(&said.as_str().unwrap().to_owned()),
            "bool" => value(&said.as_bool().unwrap()),
            "bytes" => value(&unhex(said.as_str().unwrap())),
            other => panic!("no value kind {other}"),
        };
        assert_eq!(bytes, each["hex"], "{each}");
    }
}

#[test]
fn maps_lie_as_the_layout_says() {
    for each in layout()["maps"].as_array().unwrap() {
        let said = &each["map"];
        let named: Map<Raw, Vec<u8>> = said["named"].as_str().map_or_else(Map::whole, Map::named);
        let map = said.get("plot").map_or_else(
            || named.clone(),
            |plot| named.in_plot(&Raw::new(keyed(&plot["kind"], &plot["value"]))),
        );
        let key = Raw::new(keyed(&each["key"]["kind"], &each["key"]["value"]));
        assert_eq!(hex(&map.key(&key)), each["hex"], "{each}");
    }
}

#[test]
fn malformed_keys_do_not_read() {
    for each in layout()["malformed"].as_array().unwrap() {
        let bytes = unhex(each["hex"].as_str().unwrap());
        let read = match each["kind"].as_str().unwrap() {
            "text" => String::decode(&bytes).map(drop),
            "bool" => bool::decode(&bytes).map(drop),
            "u32" => u32::decode(&bytes).map(drop),
            "u8" => u8::decode(&bytes).map(drop),
            "node" => NodeId::decode(&bytes).map(drop),
            other => panic!("no key kind {other}"),
        };
        assert!(read.is_err(), "{each}");
    }
}

#[test]
fn values_say_their_formats_as_the_layout_says() {
    let layout = layout();
    for each in layout["formats"].as_array().unwrap() {
        let format = Format::new(each["format"].as_u64().unwrap().try_into().unwrap());
        let value = unhex(each["value"].as_str().unwrap());
        let kept = each["hex"].as_str().unwrap();
        assert_eq!(hex(&marked(format, value.clone())), kept);
        assert_eq!(unmarked(&unhex(kept)), Ok((format, value.as_slice())));
    }
    for each in layout["marks"].as_array().unwrap() {
        let kept = unhex(each.as_str().unwrap());
        assert_eq!(unmarked(&kept), Err(Malformed::Mark), "{each}");
    }
}
