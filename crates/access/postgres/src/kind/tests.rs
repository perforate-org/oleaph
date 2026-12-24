use std::collections::BTreeSet;

use leaph_gql::ast::Keyword;
use proptest::prelude::*;

use super::{Format, Kind, Scalar, Type, Value, ValueType};
use crate::reply::Filled;

/// `value` as `kind` in `format`, and back.
fn there_and_back(kind: Kind, format: Format, value: &Value) -> Value {
    let mut bytes = Vec::new();
    let filled = kind.write(format, value, &mut bytes).unwrap();
    assert_eq!(filled, Filled::Value);
    kind.read(format, &bytes, None).unwrap()
}

/// `value` as `kind`, as a text.
fn shown(kind: Kind, value: &Value) -> String {
    let mut bytes = Vec::new();
    let _filled = kind.write(Format::Text, value, &mut bytes).unwrap();
    String::from_utf8(bytes).unwrap()
}

/// What `spelt` is as `kind`.
fn meant(kind: Scalar, spelt: &str) -> Option<Value> {
    let kind = Kind::One(kind);
    kind.read(Format::Text, spelt.as_bytes(), None).ok()
}

#[test]
fn each_type_has_numbers_of_its_own() {
    let numbers = Scalar::NUMBERS
        .map(|(_, one, many, _)| [one, many])
        .concat();
    assert_eq!(numbers.iter().collect::<BTreeSet<_>>().len(), numbers.len());
    for (scalar, one, many, size) in Scalar::NUMBERS {
        assert_eq!(Kind::of_oid(one), Some(Kind::One(scalar)));
        assert_eq!(Kind::of_oid(many), Some(Kind::Many(scalar)));
        assert_eq!(Kind::One(scalar).oid(), one);
        assert_eq!(Kind::Many(scalar).oid(), many);
        assert_eq!(Kind::One(scalar).size(), size);
        assert_eq!(Kind::Many(scalar).size(), -1);
        // What is stored as it is told of as it.
        let is_text = matches!(scalar, Scalar::Varchar | Scalar::Uuid);
        let told = if is_text { Scalar::Text } else { scalar };
        assert_eq!(Scalar::of_type(&scalar.declared()), told);
    }
    assert_eq!(Kind::of_oid(0), None);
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
            Value::DateTime(946_684_799, 0),
            "1999-12-31 23:59:59+00",
            (-1_000_000_i64).to_be_bytes().to_vec(),
        ),
        (
            Scalar::TimeTz,
            Value::ZonedTime(0, 19_800),
            "00:00:00+05:30",
            [&[0; 8][..], &(-19_800_i32).to_be_bytes()].concat(),
        ),
    ] {
        let kind = Kind::One(kind);
        assert_eq!(shown(kind, &value), spelt);
        let mut written = Vec::new();
        let _filled = kind.write(Format::Binary, &value, &mut written).unwrap();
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
        kind.read(Format::Text, spelt.as_bytes(), None).ok()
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
        "", "{", "a", "{a", "{a,}", "{,a}", "{{a}}", "{\"a}", "{\"a\"b}",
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
    let utc = Value::DateTime(946_782_245 - 9 * 3600, 500_000_000);
    assert_eq!(meant(Scalar::TimestampTz, instant), Some(utc));
    for word in ["t", "true", "1", "on"] {
        assert_eq!(meant(Scalar::Bool, word), Some(Value::Bool(true)), "{word}");
    }
}

#[test]
fn a_value_is_brought_to_the_type_it_is_used_as() {
    let read = |wanted, spelt: &str| {
        let wanted = Some(Kind::One(wanted));
        let read = Kind::TEXT.read(Format::Text, spelt.as_bytes(), wanted);
        read.unwrap()
    };
    assert_eq!(read(Scalar::Int8, "7"), Value::Int64(7));
    assert_eq!(read(Scalar::Int8, "seven"), Value::Text("seven".to_owned()));
}

#[test]
fn columns_of_several_types_have_one_with_room_for_all() {
    let of = |values: &[Value]| Kind::of_values(values.iter());
    let (small, large) = (Value::Int16(1), Value::Int64(1));
    let half = Value::Float64(0.5);
    let text = Value::Text(String::new());
    assert_eq!(of(&[]), Kind::TEXT);
    assert_eq!(of(&[Value::Null, small.clone()]), Kind::One(Scalar::Int2));
    for both in [[small.clone(), large.clone()], [large.clone(), small]] {
        assert_eq!(of(&both), Kind::One(Scalar::Int8));
    }
    assert_eq!(of(&[large.clone(), half]), Kind::One(Scalar::Float8));
    assert_eq!(of(&[large.clone(), text.clone()]), Kind::TEXT);
    // A column that is told of as text is one, in binary too.
    let mut bytes = Vec::new();
    let filled = Kind::TEXT.write(Format::Binary, &large, &mut bytes);
    assert_eq!((filled, bytes), (Ok(Filled::Value), b"1".to_vec()));
    let refused = Kind::One(Scalar::Int8).write(Format::Binary, &text, &mut Vec::new());
    assert!(refused.is_err());
    let null = Kind::TEXT.write(Format::Binary, &Value::Null, &mut Vec::new());
    assert_eq!(null, Ok(Filled::Null));
}

#[test]
fn lists_of_one_type_are_arrays() {
    let keyword = Keyword::new("");
    let int = || {
        Type::Scalar(ValueType::Int64 {
            keyword: keyword.clone(),
        })
    };
    let list = |entry| Kind::of_type(&Type::TypedList(Box::new(entry)));
    assert_eq!(list(int()), Some(Kind::Many(Scalar::Int8)));
    assert_eq!(
        list(Type::NonNull(Box::new(int()))),
        Some(Kind::Many(Scalar::Int8))
    );
    assert_eq!(list(Type::Unknown), Some(Kind::One(Scalar::Json)));
    assert_eq!(
        list(Type::TypedList(Box::new(int()))),
        Some(Kind::One(Scalar::Json))
    );
    assert_eq!(Kind::of_type(&Type::Unknown), None);
}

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
            (Scalar::TimestampTz, Value::DateTime(seconds, nanos))
        }),
        (
            -9999..9999,
            -9_000_000_000_000_000..9_000_000_000_000_000_i64
        )
            .prop_map(|(months, micros)| (
                Scalar::Interval,
                Value::Duration(months, micros.saturating_mul(1000))
            )),
        any::<u128>().prop_map(|number| {
            let mut spelt = format!("{number:032x}");
            for at in [20, 16, 12, 8] {
                spelt.insert(at, '-');
            }
            (Scalar::Uuid, Value::Text(spelt))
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
        bytes: Vec<u8>, at in 0..Scalar::NUMBERS.len(), is_array: bool, is_text: bool,
    ) {
        let (scalar, ..) = Scalar::NUMBERS[at];
        let kind = if is_array { Kind::Many(scalar) } else { Kind::One(scalar) };
        let format = if is_text { Format::Text } else { Format::Binary };
        let _read = kind.read(format, &bytes, None);
    }
}
