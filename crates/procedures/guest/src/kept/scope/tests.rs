use std::time::Duration;

use oleaph_data::Map;

use super::{Scope, Structure};
use crate::{Cell, ScopeKey as _, ScopePart, Set};

/// A structure of one map, of the kind it is given.
macro_rules! structure {
    ($name:ident, $kind:literal) => {
        struct $name(Map<u8, u8>);

        impl Structure for $name {
            const KIND: &'static str = $kind;

            fn within(scope: &Scope) -> Self {
                Self(scope.map("m"))
            }
        }
    };
}

structure!(One, "one");
structure!(Other, "other");

//= docs/app-data.md#what-an-app-keeps
//# both lay it out in the same bytes
/// The layout the JS SDK's tests expect of the same, byte for byte.
#[test]
fn a_scope_lies_as_the_js_sdk_lays_it_out() {
    let game = Scope::named("game");
    assert_eq!(game.prefix(), b"\xFE\x01game\0\x01");
    assert_eq!(
        game.of(&("r\0", 7_u32, -1_i64, vec![0_u8, 9])).prefix(),
        b"\xFE\x01game\0\x01\x02r\0\xFF\0\x01\x037\0\x01\x03-1\0\x01\x04\0\xFF\x09\0\x01"
    );
    assert_eq!(
        game.map::<u8, u8>("m").key(&5),
        b"\xFE\x01game\0\x01\x01m\0\x01\x10\x05"
    );
    assert_eq!(
        One::over(game.clone()).0.prefix(),
        b"\xFE\x01game\0\x01\x05one\0\x01\x01m\0\x01\x10"
    );
    assert_eq!(
        game.set::<u8>("s").prefix(),
        b"\xFE\x01game\0\x01\x01s\0\x01\x11"
    );
    assert_eq!(
        game.cell::<u8>("c").prefix(),
        b"\xFE\x01game\0\x01\x01c\0\x01\x12"
    );
    assert_eq!(
        game.journal::<u8>("j").prefix(),
        b"\xFE\x01game\0\x01\x01j\0\x01\x14"
    );
    assert_eq!(
        game.queue::<u8>("q").prefix(),
        b"\xFE\x01game\0\x01\x01q\0\x01\x15"
    );
    assert_eq!(
        game.limit("l", 1, Duration::from_secs(1)).prefix(),
        b"\xFE\x01game\0\x01\x01l\0\x01\x16"
    );
    assert_eq!(
        game.volume("v").prefix(),
        b"\xFE\x01game\0\x01\x01v\0\x01\x13"
    );
    assert_eq!(
        game.in_plot(&7_u8).prefix(),
        b"\xFF\x07\0\x01\xFE\x01game\0\x01",
        "in the plot that a map of it lies in"
    );
}

//= docs/app-data.md#a-type-of-your-own
//# Two types never share a key, whatever they are called.
#[test]
fn nothing_shares_a_key_with_another() {
    let game = Scope::named("game");
    let prefixes = [
        Map::<u8, u8>::named("game").prefix().to_vec(),
        Set::<u8>::named("game").prefix().to_vec(),
        Cell::<u8>::named("game").prefix().to_vec(),
        Set::<u8>::named("game").of("a").prefix().to_vec(),
        game.map::<u8, u8>("a").prefix().to_vec(),
        game.set::<u8>("a").prefix().to_vec(),
        game.cell::<u8>("a").prefix().to_vec(),
        game.of("a").set::<u8>("a").prefix().to_vec(),
        game.of(b"a".as_slice()).set::<u8>("a").prefix().to_vec(),
        game.of("7").set::<u8>("a").prefix().to_vec(),
        game.of(&7_u8).set::<u8>("a").prefix().to_vec(),
        game.scope("a").set::<u8>("a").prefix().to_vec(),
        One::over(game.clone()).0.prefix().to_vec(),
        Other::over(game.clone()).0.prefix().to_vec(),
        One::over(game.of("a")).0.prefix().to_vec(),
    ];
    for (at, one) in prefixes.iter().enumerate() {
        for (other_at, other) in prefixes.iter().enumerate() {
            assert!(
                at == other_at || !one.starts_with(other),
                "{one:?} lies in {other:?}"
            );
        }
    }
}

#[test]
fn an_integer_names_one_part_whatever_its_width() {
    let part = [ScopePart::Integer(7)];
    assert_eq!(7_u8.parts(), part);
    assert_eq!(7_i128.parts(), part);
    assert_eq!(7_u64.parts(), part);
    assert_eq!(
        (String::from("a"), 7_i8, 1_u16, vec![2_u8]).parts(),
        [
            ScopePart::Text("a"),
            ScopePart::Integer(7),
            ScopePart::Integer(1),
            ScopePart::Bytes(&[2]),
        ]
    );
    let one = Scope::named("s").of(&(1_u8, 2_u8, 3_u8));
    assert_eq!(
        one,
        Scope::named("s").of(&(1_u8, 2_u8)).of(&3_u8),
        "in turn"
    );
}
