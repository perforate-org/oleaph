use proptest::prelude::*;

use super::{BadFormats, Formats};
use crate::format::Format;
use crate::map::Map;

fn kept(name: &str) -> Map<u32, String> {
    Map::named(name)
}

fn same(value: String) -> String {
    value
}

fn formats() -> Formats {
    let users = kept("users").change(2, same, String::clone);
    let users = users.change_for_good(4, same).revisit(6);
    let carts = kept("carts").settled(3).in_plot(&7_u32);
    Formats::default()
        .of(&users)
        .of(&carts)
        .of(&kept("words"))
        .once(5)
        .once(3)
        .once(5)
}

#[test]
fn formats_read_as_they_are_written() {
    let said = "map 63617274730001 3\nmap 75736572730001 1 2 4! 6\nonce 3\nonce 5\nsettled 1\n";
    assert_eq!(formats().to_string(), said);
    assert_eq!(said.parse(), Ok(formats()));
    let whole = "map - 1 2\nsettled 7\n";
    assert_eq!(whole.parse::<Formats>().unwrap().to_string(), whole);
    for bad in [
        "maps 00 1",
        "map",
        "map 0 1",
        "map 0g 1",
        "map 00",
        "map 00 0",
        "map 00 2 2",
        "map 00 1 3 2",
        "map 00 1 !",
        "once",
        "once x",
        "settled",
        "settled 0",
        "\n",
    ] {
        assert_eq!(bad.parse::<Formats>(), Err(BadFormats), "{bad}");
    }
}

#[test]
fn a_version_reads_from_the_oldest_and_writes_from_the_last_way_back() {
    let which = |has: &dyn Fn(Format) -> bool| {
        let formats = (1..9).filter(|number| has(Format::new(*number)));
        formats.collect::<Vec<_>>()
    };
    let all = formats();
    assert_eq!(which(&|format| all.reads(format)), [3, 4, 5, 6]);
    assert_eq!(which(&|format| all.writes(format)), [4, 5, 6]);
    let none = Formats::default();
    assert_eq!(which(&|format| none.reads(format)), [1]);
    assert_eq!(which(&|format| none.writes(format)), [1]);
    let gone = Formats::default().settled(3).settled(2);
    assert_eq!(which(&|format| gone.reads(format)), [3]);
    let once = Formats::default().once(2);
    assert_eq!(which(&|format| once.reads(format)), [1, 2]);
    assert_eq!(which(&|format| once.writes(format)), [1, 2]);
}

#[test]
fn a_value_is_in_the_last_format_of_its_map() {
    let formats = formats();
    let of = |key: &[u8], writing| formats.of_value(key, Format::new(writing)).map(Format::get);
    let ann = kept("users").key(&1);
    let written: Vec<_> = (1..8).map(|writing| of(&ann, writing).unwrap()).collect();
    assert_eq!(written, [1, 2, 2, 4, 4, 6, 6]);
    assert_eq!(of(&kept("users").in_plot(&9_u32).key(&1), 5), Some(4));
    assert_eq!(of(&kept("carts").key(&1), 5), Some(3));
    for other in ["use", "usersx", "a", "words", "z"] {
        assert_eq!(of(&kept(other).key(&1), 5), None, "{other}");
    }
    assert_eq!(of(b"\xFFno plot", 5), None);
}

#[test]
fn the_map_of_every_key_has_those_of_no_other() {
    let whole: Formats = "map - 1 2\nmap 75736572730001 1 3".parse().unwrap();
    let of = |key: &[u8]| whole.of_value(key, Format::new(9)).map(Format::get);
    assert_eq!(
        (of(b"zoo"), of(b"a"), of(&kept("users").key(&1))),
        (Some(2), Some(2), Some(3))
    );
}

#[test]
fn what_runs_once_runs_in_order_between_two_formats() {
    let formats = formats().once(9);
    let due = |ran, writing| {
        let due = formats.once_after(Format::new(ran), Format::new(writing));
        due.map(Format::get).collect::<Vec<_>>()
    };
    assert_eq!(due(1, 9), [3, 5, 9]);
    assert_eq!(due(3, 8), [5]);
    assert_eq!(due(5, 3), []);
}

#[test]
fn a_value_revisited_is_the_same_and_says_so() {
    let users = kept("users").change(2, same, String::clone).revisit(3);
    let ann = "ann".to_owned();
    assert_eq!(users.read(b"ann").as_ref(), Ok(&ann));
    assert_eq!(users.read(b"\xC1\x02ann").as_ref(), Ok(&ann));
    assert_eq!(users.read(b"\xC1\x03ann").as_ref(), Ok(&ann));
    let written = |format| users.write(&ann, Format::new(format)).unwrap();
    assert_eq!(written(1), b"ann");
    assert_eq!(written(2), b"\xC1\x02ann");
    assert_eq!(written(3), b"\xC1\x03ann");
}

proptest! {
    #[test]
    fn text_never_panics(text in "(map|once|settled| |[0-9a-f]{0,4}|!|-|\n){0,12}") {
        if let Ok(formats) = text.parse::<Formats>() {
            prop_assert_eq!(formats.to_string().parse(), Ok(formats));
        }
    }
}
