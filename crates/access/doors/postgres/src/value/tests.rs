use std::net::IpAddr;

use leaph_gql::spelling::IntervalStyle;
use leaph_gql::value::json::Json;
use leaph_gql::value::network::Network;
use leaph_gql::value::uuid::Uuid;
use leaph_gql_eval::postgres::SessionZone;
use proptest::prelude::*;

use oleaph_gql::store;
use oleaph_system::Labelled;

use super::{Filled, Format, Kind, Value, declared, read, write};
use crate::kind::Scalar;
use crate::refusal::Refusal;

/// `value` as `kind` in `format`, and back.
fn there_and_back(kind: Kind, format: Format, value: &Value) -> Value {
    let mut bytes = Vec::new();
    let filled = write(kind, format, (value, 0), None, &mut bytes).unwrap();
    assert_eq!(filled, Filled::Value);
    read((kind, None), format, &bytes, None).unwrap()
}

/// `value` as `kind`, as a text.
fn shown(kind: Kind, value: &Value) -> String {
    let mut bytes = Vec::new();
    let _filled = write(kind, Format::Text, (value, 0), None, &mut bytes).unwrap();
    String::from_utf8(bytes).unwrap()
}

/// What `spelt` is as `kind`.
fn meant(kind: Scalar, spelt: &str) -> Option<Value> {
    let kind = Kind::One(kind);
    read((kind, None), Format::Text, spelt.as_bytes(), None).ok()
}

#[test]
fn values_are_laid_out_as_postgresql_does() {
    for (kind, value, spelt, bytes) in [
        (Scalar::Bool, Value::Bool(true), "t", vec![1]),
        (
            Scalar::Int4,
            Value::Int64(-2),
            "-2",
            vec![0xFF, 0xFF, 0xFF, 0xFE],
        ),
        (
            Scalar::Float8,
            Value::Float64(1.5),
            "1.5",
            vec![0x3F, 0xF8, 0, 0, 0, 0, 0, 0],
        ),
        (
            Scalar::Bytes,
            Value::Bytes(vec![0, 171]),
            "\\x00ab",
            vec![0, 171],
        ),
        // 2000-01-02, the second day that PostgreSQL counts.
        (
            Scalar::Date,
            Value::Date(10_958),
            "2000-01-02",
            vec![0, 0, 0, 1],
        ),
        (
            Scalar::Timestamp,
            Value::LocalDateTime(946_684_801, 500_000_000),
            "2000-01-01 00:00:01.5",
            vec![0, 0, 0, 0, 0, 0x16, 0xE3, 0x60],
        ),
        (
            Scalar::TimestampTz,
            Value::ZonedDateTime(946_684_799, 0, 0),
            "1999-12-31 23:59:59+00",
            (-1_000_000_i64).to_be_bytes().to_vec(),
        ),
        (
            Scalar::TimeTz,
            Value::ZonedTime(0, 19_800),
            "00:00:00+05:30",
            [&[0; 8][..], &(-19_800_i32).to_be_bytes()].concat(),
        ),
        (
            Scalar::Jsonb,
            Value::Json("[1,{}]".parse().unwrap()),
            "[1, {}]",
            b"\x01[1, {}]".to_vec(),
        ),
    ] {
        let kind = Kind::One(kind);
        assert_eq!(shown(kind, &value), spelt);
        let mut written = Vec::new();
        let _filled = write(kind, Format::Binary, (&value, 0), None, &mut written).unwrap();
        assert_eq!(written, bytes, "{spelt}");
    }
}

#[test]
fn numbers_far_from_one_are_shown_with_an_exponent() {
    let float = |number| shown(Kind::One(Scalar::Float8), &Value::Float64(number));
    assert_eq!(float(1e15), "1e+15");
    assert_eq!(float(-1.5e-7), "-1.5e-07");
    assert_eq!(float(1e300), "1e+300");
    assert_eq!(float(123_456.0), "123456");
    assert_eq!(float(0.0001), "0.0001");
    assert_eq!(float(0.0), "0");
    assert_eq!(float(f64::NAN), "NaN");
    assert_eq!(float(f64::INFINITY), "Infinity");
    assert_eq!(float(f64::NEG_INFINITY), "-Infinity");
}

#[test]
fn an_array_is_read_as_it_is_written() {
    let array = |spelt: &str| {
        let kind = Kind::Many(Scalar::Text);
        read((kind, None), Format::Text, spelt.as_bytes(), None).ok()
    };
    let text = |text: &str| Value::Text(text.to_owned());
    let entries = Value::List(vec![
        text("a b"),
        Value::Null,
        text("null"),
        text("\"\\,{}"),
    ]);
    let spelt = r#"{"a b",NULL,"null","\"\\,{}"}"#;
    assert_eq!(shown(Kind::Many(Scalar::Text), &entries), spelt);
    assert_eq!(array(spelt), Some(entries));
    assert_eq!(
        array("{ a , b }"),
        Some(Value::List(vec![text("a"), text("b")]))
    );
    assert_eq!(array(" { } "), Some(Value::List(Vec::new())));
    for other in [
        "", "{", "a", "{a", "{a,}", "{,a}", "{{a}", "{a}}", "{\"a}", "{\"a\"b}",
    ] {
        assert_eq!(array(other), None, "{other}");
    }
}

#[test]
fn bytes_are_read_in_both_ways_to_write_them() {
    let bytes = |spelt| meant(Scalar::Bytes, spelt);
    assert_eq!(bytes("\\x00Ab"), Some(Value::Bytes(vec![0, 171])));
    assert_eq!(
        bytes("a\\\\b\\001"),
        Some(Value::Bytes(b"a\\b\x01".to_vec()))
    );
    assert_eq!(bytes(""), Some(Value::Bytes(Vec::new())));
    for other in ["\\x0", "\\xgg", "\\9", "\\400"] {
        assert_eq!(bytes(other), None, "{other}");
    }
}

#[test]
fn an_instant_may_say_more_than_is_wanted() {
    let instant = "2000-01-02T03:04:05.5+09:00";
    assert_eq!(meant(Scalar::Date, instant), Some(Value::Date(10_958)));
    assert_eq!(meant(Scalar::Date, "2000-01-02"), Some(Value::Date(10_958)));
    let of_day = 11_045_500_000_000;
    assert_eq!(meant(Scalar::Time, instant), Some(Value::LocalTime(of_day)));
    let bare = Value::LocalDateTime(946_782_245, 500_000_000);
    assert_eq!(meant(Scalar::Timestamp, instant), Some(bare));
    let there = Value::ZonedDateTime(946_782_245 - 9 * 3600, 500_000_000, 9 * 3600);
    assert_eq!(meant(Scalar::TimestampTz, instant), Some(there));
    for word in ["t", "true", "1", "on"] {
        assert_eq!(meant(Scalar::Bool, word), Some(Value::Bool(true)), "{word}");
    }
}

#[test]
fn a_value_is_brought_to_the_type_it_is_used_as() {
    let brought = |wanted, spelt: &str| {
        let wanted = Some(Kind::One(wanted));
        read((Kind::TEXT, wanted), Format::Text, spelt.as_bytes(), None).unwrap()
    };
    assert_eq!(brought(Scalar::Int8, "7"), Value::Int64(7));
    assert_eq!(
        brought(Scalar::Int8, "seven"),
        Value::Text("seven".to_owned())
    );
}

#[test]
fn json_is_a_document_but_where_a_list_or_a_record_is_wanted() {
    let spelt = br#"["a", {"b": 1.0}]"#;
    let read = |kind, wanted: Option<Scalar>| {
        read(
            (Kind::One(kind), wanted.map(Kind::One)),
            Format::Text,
            spelt,
            None,
        )
        .unwrap()
    };
    let whole = Value::Json("[\"a\",{\"b\":1}]".parse().unwrap());
    for wanted in [None, Some(Scalar::Jsonb), Some(Scalar::Int4)] {
        assert_eq!(read(Scalar::Json, wanted), whole);
        assert_eq!(read(Scalar::Jsonb, wanted), whole);
        let is_text = wanted != Some(Scalar::Jsonb);
        assert_eq!(read(Scalar::Text, wanted) != whole, is_text);
    }
    let parts = Value::List(vec![
        Value::Text("a".to_owned()),
        Value::Record(vec![("b".to_owned(), Value::Int64(1))]),
    ]);
    assert_eq!(read(Scalar::Json, Some(Scalar::Json)), parts);
    assert!(meant(Scalar::Jsonb, "{").is_none(), "it is none");
}

#[test]
fn what_has_no_type_of_its_own_is_json() {
    let list = Value::List(vec![Value::Int64(1), Value::Text("a".to_owned())]);
    for kind in [Kind::One(Scalar::Json), Kind::TEXT] {
        assert_eq!(shown(kind, &list), r#"[1,"a"]"#);
    }
}

#[test]
fn a_column_of_text_holds_any_value() {
    let large = Value::Int64(1);
    let text = Value::Text(String::new());
    let mut bytes = Vec::new();
    let filled = write(Kind::TEXT, Format::Binary, (&large, 0), None, &mut bytes);
    assert_eq!((filled, bytes), (Ok(Filled::Value), b"1".to_vec()));
    let refused = write(
        Kind::One(Scalar::Int8),
        Format::Binary,
        (&text, 0),
        None,
        &mut Vec::new(),
    );
    assert!(refused.is_err());
    let null = write(
        Kind::TEXT,
        Format::Binary,
        (&Value::Null, 0),
        None,
        &mut Vec::new(),
    );
    assert_eq!(null, Ok(Filled::Null));
}

#[test]
fn a_vector_is_counted_from_nothing() {
    let entries = |entry: fn(u8) -> Value| Value::List(vec![entry(3), entry(1)]);
    for (scalar, value, element) in [
        (
            Scalar::Int2Vector,
            entries(|entry| Value::Int16(entry.into())),
            21_u32,
        ),
        (
            Scalar::ObjectVector,
            entries(|entry| Value::Uint32(entry.into())),
            26,
        ),
    ] {
        let kind = Kind::One(scalar);
        let mut spelt = Vec::new();
        assert!(write(kind, Format::Text, (&value, 0), None, &mut spelt).is_ok());
        assert_eq!(spelt, b"3 1", "{scalar:?}");
        let mut bytes = Vec::new();
        assert!(write(kind, Format::Binary, (&value, 0), None, &mut bytes).is_ok());
        let head = [1, 0, element, 2, 0].map(u32::to_be_bytes).concat();
        assert_eq!(bytes.get(..20), Some(head.as_slice()), "{scalar:?}");
        assert_eq!(
            read((kind, None), Format::Binary, &bytes, None),
            Ok(value),
            "{scalar:?}"
        );
    }
}

#[test]
fn a_vector_lies_as_in_pgvector() {
    let (kind, value) = (
        Kind::One(Scalar::Vector),
        Value::Vector("[1,-2]".parse().unwrap()),
    );
    let mut bytes = Vec::new();
    assert!(write(kind, Format::Binary, (&value, 0), None, &mut bytes).is_ok());
    assert_eq!(bytes, [0, 2, 0, 0, 0x3f, 0x80, 0, 0, 0xc0, 0, 0, 0]);
    assert_eq!(read((kind, None), Format::Binary, &bytes, None), Ok(value));
}

#[test]
fn an_address_lies_as_in_postgresql() {
    let long = [&[3, 128, 0, 16][..], &[0; 15], &[1]].concat();
    for (scalar, spelt, wanted) in [
        (Scalar::Inet, "10.1.2.3/8", &[2, 8, 0, 4, 10, 1, 2, 3][..]),
        (Scalar::Cidr, "10.0.0.0/8", &[2, 8, 1, 4, 10, 0, 0, 0]),
        (Scalar::Inet, "::1", &long),
    ] {
        let kind = Kind::One(scalar);
        let value = read((kind, None), Format::Text, spelt.as_bytes(), None).unwrap();
        let mut bytes = Vec::new();
        assert!(write(kind, Format::Binary, (&value, 0), None, &mut bytes).is_ok());
        assert_eq!(bytes, wanted, "{spelt}");
    }
    let of_neither = [&[4, 128, 0, 16][..], &[0; 15], &[1]].concat();
    for (scalar, bytes) in [
        (Scalar::Cidr, &[2, 8, 1, 4, 10, 1, 0, 0][..]),
        (Scalar::Inet, &[2, 33, 0, 4, 10, 1, 0, 0]),
        (Scalar::Inet, &[3, 8, 0, 4, 10, 1, 0, 0]),
        (Scalar::Inet, &[2, 8, 0, 16, 10, 1, 0, 0]),
        (Scalar::Inet, &[2, 8, 0, 4, 10, 1, 0]),
        (Scalar::Inet, &[2, 8, 0]),
        (Scalar::Inet, &of_neither),
        (Scalar::Vector, &[0, 2, 0, 0, 0x3f, 0x80, 0, 0]),
        (Scalar::Vector, &[0, 1, 0, 1, 0x3f, 0x80, 0, 0]),
        (Scalar::Vector, &[0, 1, 0, 0, 0x7f, 0xc0, 0, 0]),
        (Scalar::Vector, &[0, 0, 0, 0]),
    ] {
        let told = read((Kind::One(scalar), None), Format::Binary, bytes, None);
        assert!(told.is_err(), "{bytes:?}");
    }
}

#[test]
fn what_is_searched_lies_as_in_postgresql() {
    for (scalar, spelt, wanted) in [
        (
            Scalar::TsVector,
            "'a' 'b':3",
            &b"\0\0\0\x02a\0\0\0b\0\0\x01\0\x03"[..],
        ),
        (Scalar::TsQuery, "'a'", b"\0\0\0\x01\x01\0\0a\0"),
        (
            Scalar::Vector,
            "[1,-2.5]",
            b"\0\x02\0\0\x3f\x80\0\0\xc0\x20\0\0",
        ),
    ] {
        let kind = Kind::One(scalar);
        let value = read((kind, None), Format::Text, spelt.as_bytes(), None).unwrap();
        let mut bytes = Vec::new();
        assert!(write(kind, Format::Binary, (&value, 0), None, &mut bytes).is_ok());
        assert_eq!(bytes, wanted, "{spelt}");
    }
}

/// The numbers of the types that are no arrays.
const ONES: [u32; 21] = [
    16, 17, 20, 21, 23, 25, 114, 650, 700, 701, 869, 1043, 1082, 1083, 1114, 1184, 1186, 1266,
    1700, 2950, 3802,
];

/// A type, and a value of it.
fn of_a_type() -> impl Strategy<Value = (Scalar, Value)> {
    let day = 86_400_000_000_u64;
    // No type has less than a microsecond.
    let of_day = move || (0..day).prop_map(|micros| micros.saturating_mul(1000));
    let below = (0..1_000_000_u32).prop_map(|micros| micros.saturating_mul(1000));
    let instant = move || (-60_000_000_000_i64..200_000_000_000, below.clone());
    prop_oneof![
        any::<bool>().prop_map(|is| (Scalar::Bool, Value::Bool(is))),
        any::<Vec<u8>>().prop_map(|bytes| (Scalar::Bytes, Value::Bytes(bytes))),
        any::<i16>().prop_map(|number| (Scalar::Int2, Value::Int16(number))),
        any::<i32>().prop_map(|number| (Scalar::Int4, Value::Int32(number))),
        any::<i64>().prop_map(|number| (Scalar::Int8, Value::Int64(number))),
        any::<f32>().prop_map(|number| (Scalar::Float4, Value::Float32(number))),
        any::<f64>().prop_map(|number| (Scalar::Float8, Value::Float64(number))),
        any::<String>().prop_map(|text| (Scalar::Text, Value::Text(text))),
        (-700_000..2_900_000).prop_map(|days| (Scalar::Date, Value::Date(days))),
        of_day().prop_map(|nanos| (Scalar::Time, Value::LocalTime(nanos))),
        (of_day(), -840_i32..840).prop_map(|(nanos, minutes)| {
            (
                Scalar::TimeTz,
                Value::ZonedTime(nanos, minutes.saturating_mul(60)),
            )
        }),
        instant().prop_map(|(seconds, nanos)| {
            (Scalar::Timestamp, Value::LocalDateTime(seconds, nanos))
        }),
        instant().prop_map(|(seconds, nanos)| {
            (Scalar::TimestampTz, Value::ZonedDateTime(seconds, nanos, 0))
        }),
        (
            -9999..9999,
            -9_000_000_000_000_000..9_000_000_000_000_000_i64
        )
            .prop_map(|(months, micros)| (
                Scalar::Interval,
                Value::Duration(months, micros.saturating_mul(1000))
            )),
        any::<(i64, String, f64)>().prop_map(|(number, text, float)| {
            let all = [Value::Int64(number), Value::Text(text), Value::Null];
            let float = Json::number(&float.to_string()).unwrap_or_else(Json::null);
            let whole = Json::of(&Value::List([&all[..], &[Value::Json(float)]].concat()));
            (Scalar::Jsonb, Value::Json(whole.unwrap()))
        }),
        any::<[u8; 16]>().prop_map(|bytes| (Scalar::Uuid, Value::Uuid(Uuid::from_bytes(bytes)))),
        (any::<IpAddr>(), 0..=32_u8).prop_map(|(address, bits)| {
            let address = Network::new(address, bits).unwrap();
            (Scalar::Inet, Value::Inet(address))
        }),
        (any::<IpAddr>(), 0..=32_u8).prop_map(|(address, bits)| {
            let network = Network::new(address, bits).unwrap().network();
            (Scalar::Cidr, Value::Cidr(network))
        }),
    ]
}

proptest! {
    #[test]
    fn a_value_comes_back_as_it_was_written((scalar, value) in of_a_type()) {
        for format in [Format::Text, Format::Binary] {
            prop_assert_eq!(&there_and_back(Kind::One(scalar), format, &value), &value);
            let list = Value::List(vec![value.clone(), Value::Null, value.clone()]);
            prop_assert_eq!(&there_and_back(Kind::Many(scalar), format, &list), &list);
        }
    }

    #[test]
    fn no_bytes_stop_the_server(
        bytes: Vec<u8>, oid in prop::sample::select(&ONES[..]), is_array: bool, is_text: bool,
    ) {
        let kind = match Kind::of_oid(oid) {
            Some(Kind::One(scalar)) if is_array => Kind::Many(scalar),
            kind => kind.unwrap(),
        };
        let format = if is_text { Format::Text } else { Format::Binary };
        let _read = read((kind, None), format, &bytes, None);
    }
}

#[test]
fn a_decimal_has_the_digits_of_its_column() {
    let kind = Kind::One(Scalar::Numeric);
    let half = store(Value::Text("2.5".to_owned()), &declared(Scalar::Numeric)).unwrap();
    let as_told = |format, scale| {
        let mut bytes = Vec::new();
        let _filled = write(kind, format, (&half, scale), None, &mut bytes).unwrap();
        bytes
    };
    assert_eq!(as_told(Format::Text, 0), b"2.5");
    assert_eq!(as_told(Format::Text, 2), b"2.50");
    // Two groups of digits, the first that of the ones, and two digits shown.
    let digits = [0, 2, 0, 0, 0, 0, 0, 2, 0, 2, 0x13, 0x88];
    assert_eq!(as_told(Format::Binary, 2), digits);
}

#[test]
fn an_array_is_laid_out_as_postgresql_does() {
    let texts = Kind::Many(Scalar::Text);
    let list = |entries: &[&str]| {
        let entries = entries.iter().map(|entry| Value::Text((*entry).to_owned()));
        Value::List(entries.collect())
    };
    let entries = list(&["a", "", "two words", "Null"]);
    assert_eq!(shown(texts, &entries), r#"{a,"","two words","Null"}"#);
    let laid = |kind, value: &Value| {
        let mut bytes = Vec::new();
        let _filled = write(kind, Format::Binary, (value, 0), None, &mut bytes).unwrap();
        bytes
    };
    let none = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 25];
    assert_eq!(laid(texts, &list(&[])), none);
    let mut one = laid(texts, &list(&["a"]));
    let read = |bytes: &[u8]| read((texts, None), Format::Binary, bytes, None).ok();
    assert_eq!(read(&one), Some(list(&["a"])));
    one.push(0);
    assert_eq!(read(&one), None, "there is more than it says");
    let _more = one.pop();
    one[3] = 2;
    assert_eq!(read(&one), None, "it has two dimensions");
    let rows = Value::List(vec![list(&["a", "b", "c"]), list(&["d", "e", "f"])]);
    assert_eq!(shown(texts, &rows), "{{a,b,c},{d,e,f}}");
    let mut two = laid(texts, &rows);
    let head = [0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 25, 0, 0, 0, 2, 0, 0, 0, 1];
    assert!(two.starts_with(&head), "{two:?}");
    assert_eq!(read(&two), Some(rows.clone()));
    two[15] = 3;
    assert_eq!(read(&two), None, "it has fewer entries");
    let hollow = Value::List(vec![list(&[]), list(&[])]);
    assert_eq!(shown(texts, &hollow), "{}");
    assert_eq!(laid(texts, &hollow), none);
    let of = Labelled::since(7).unwrap();
    let labels = laid(Kind::Labels(of), &list(&["a"]));
    assert_eq!(labels[8..12], of.one().to_be_bytes());
    assert_eq!(labels[12..], laid(texts, &list(&["a"]))[12..]);
    assert_eq!(read(&labels), Some(list(&["a"])), "it says what they are");
    let nested = laid(Kind::Labels(of), &rows);
    assert_eq!(read(&nested), Some(rows));
    let half = store(Value::Text("2.5".to_owned()), &declared(Scalar::Numeric)).unwrap();
    let halves = laid(Kind::Many(Scalar::Numeric), &Value::List(vec![half]));
    let digits = [0, 0, 0, 12, 0, 2, 0, 0, 0, 0, 0, 1, 0, 2, 0x13, 0x88];
    assert!(halves.ends_with(&digits), "{halves:?}");
}

/// Whether `written` was refused with `code`.
fn is_for(written: &Result<Filled, Refusal>, code: &str) -> bool {
    let field = (b'C', code.to_owned());
    written
        .as_ref()
        .is_err_and(|refusal| refusal.fields().contains(&field))
}

#[test]
fn an_array_may_be_of_arrays_as_long_as_each_other() {
    let integers = Kind::Many(Scalar::Int4);
    let of = |spelt: &str| read((integers, None), Format::Text, spelt.as_bytes(), None).unwrap();
    for spelt in ["{{1,2},{3,NULL}}", "{{{1}},{{2}}}", "{NULL,1}"] {
        assert_eq!(shown(integers, &of(spelt)), spelt);
        let value = of(spelt);
        assert_eq!(there_and_back(integers, Format::Binary, &value), value);
    }
    // As many dimensions as PostgreSQL has, and one more.
    let deep = |dimensions: usize| {
        let one = Value::Int32(1);
        (0..dimensions).fold(one, |inner, _| Value::List(vec![inner]))
    };
    assert_eq!(there_and_back(integers, Format::Binary, &deep(6)), deep(6));
    let mut bytes = Vec::new();
    let _filled = write(integers, Format::Binary, (&deep(7), 0), None, &mut bytes).unwrap();
    assert!(read((integers, None), Format::Binary, &bytes, None).is_err());
    let all = |numbers: &[i32]| Value::List(numbers.iter().copied().map(Value::Int32).collect());
    for uneven in [
        Value::List(vec![all(&[1, 2]), all(&[3])]),
        Value::List(vec![all(&[1]), Value::Null]),
        Value::List(vec![Value::Null, all(&[1])]),
    ] {
        for format in [Format::Text, Format::Binary] {
            let refused = write(integers, format, (&uneven, 0), None, &mut Vec::new());
            assert!(is_for(&refused, "2202E"), "{uneven:?}");
        }
    }
}

#[test]
fn an_integer_has_room_in_its_column() {
    let one: fn(i64) -> Value = Value::Int64;
    let several: fn(i64) -> Value = |number| Value::List(vec![Value::Int64(number)]);
    for (scalar, most) in [(Scalar::Int2, 32_767), (Scalar::Int4, 2_147_483_647)] {
        for (kind, of) in [(Kind::One(scalar), one), (Kind::Many(scalar), several)] {
            for format in [Format::Text, Format::Binary] {
                let written = |number| write(kind, format, (&of(number), 0), None, &mut Vec::new());
                assert_eq!(written(most), Ok(Filled::Value));
                assert!(is_for(&written(most + 1), "22003"));
                assert!(is_for(&written(-most - 2), "22003"));
            }
        }
    }
    let short = Kind::One(Scalar::Int2);
    let long = write(
        short,
        Format::Text,
        (&Value::Int32(40_000), 0),
        None,
        &mut Vec::new(),
    );
    assert!(is_for(&long, "22003"));
}

#[test]
fn a_zone_at_no_offset_is_east_of_greenwich() {
    let at = |offset| shown(Kind::One(Scalar::TimeTz), &Value::ZonedTime(0, offset));
    assert_eq!(at(0), "00:00:00+00");
    assert_eq!(at(-19_800), "00:00:00-05:30");
}

#[test]
fn a_value_becomes_what_it_is_used_as() {
    let used = |kind, spelt: &str, wanted| {
        let (kind, wanted) = (Kind::One(kind), Some(Kind::One(wanted)));
        read((kind, wanted), Format::Text, spelt.as_bytes(), None).unwrap()
    };
    let day = Value::Date(10_958);
    assert_eq!(used(Scalar::Text, "2000-01-02", Scalar::Date), day);
    let two = Value::List(vec![Value::Int64(1), Value::Int64(2)]);
    assert_eq!(used(Scalar::Jsonb, "[1, 2]", Scalar::Json), two);
    // What may be anything stays what it is.
    assert_eq!(used(Scalar::Date, "2000-01-02", Scalar::Json), day);
}

#[test]
fn an_interval_is_written_and_read_in_the_style_of_the_session() {
    let session = SessionZone::default().writing(IntervalStyle::Iso8601);
    let span = Value::Duration(14, 86_400_000_000_000);
    let many = Value::List(vec![span.clone(), Value::Null]);
    let written = |of, format, value: &Value, zone| {
        let mut out = Vec::new();
        let filled = write(of, format, (value, 0), zone, &mut out).unwrap();
        assert_eq!(filled, Filled::Value);
        out
    };
    let texts = [
        (
            Kind::One(Scalar::Interval),
            &span,
            "1 year 2 mons 1 day",
            "P1Y2M1D",
        ),
        (
            Kind::Many(Scalar::Interval),
            &many,
            "{\"1 year 2 mons 1 day\",NULL}",
            "{P1Y2M1D,NULL}",
        ),
    ];
    for (kind, value, usual, styled) in texts {
        assert_eq!(written(kind, Format::Text, value, None), usual.as_bytes());
        let spelt = written(kind, Format::Text, value, Some(&session));
        assert_eq!(spelt, styled.as_bytes());
        // There is one way in binary.
        let [plain, same] =
            [None, Some(&session)].map(|zone| written(kind, Format::Binary, value, zone));
        assert_eq!(plain, same);
    }
    let standard = SessionZone::default().writing(IntervalStyle::Standard);
    let hour = 3_600_000_000_000;
    for (zone, nanos) in [(None, -23 * hour), (Some(&standard), -25 * hour)] {
        let read = read(
            (Kind::One(Scalar::Interval), None),
            Format::Text,
            b"-1 1:00",
            zone,
        );
        assert_eq!(read.unwrap(), Value::Duration(0, nanos));
    }
}
