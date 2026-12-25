use std::collections::BTreeSet;

use leaph_gql::ast::Keyword;
use leaph_gql::value::json::Json;
use leaph_gql::value::uuid::Uuid;

use super::{Kind, Scalar, Type, Value, ValueType};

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
        let is_long = matches!(
            scalar,
            Scalar::Bytes
                | Scalar::Text
                | Scalar::Json
                | Scalar::Jsonb
                | Scalar::Varchar
                | Scalar::Numeric
        );
        assert_eq!(size == -1, is_long, "{scalar:?}");
        assert!(size == -1 || (1..=16).contains(&size), "{scalar:?}");
        assert_eq!(Kind::Many(scalar).size(), -1);
        // What is stored as it is told of as it.
        let is_text = scalar == Scalar::Varchar;
        let told = if is_text { Scalar::Text } else { scalar };
        assert_eq!(Scalar::of_type(&scalar.declared()), told);
    }
    assert_eq!(Kind::of_oid(0), None);
    let varchar = ValueType::Varchar {
        keyword: Keyword::new(""),
        max_length: Some(3),
    };
    assert_eq!(Scalar::of_type(&varchar), Scalar::Varchar);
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
    assert_eq!(of(&[large, text]), Kind::TEXT);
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
    let record = Type::Record(Vec::new());
    assert_eq!(list(record), Some(Kind::One(Scalar::Json)));
    assert_eq!(
        list(Type::TypedList(Box::new(int()))),
        Some(Kind::One(Scalar::Json))
    );
    assert_eq!(Kind::of_type(&Type::Unknown), None);
}

#[test]
fn each_value_is_written_as_the_type_nearest_to_it() {
    for (value, scalar) in [
        (Value::Bool(true), Scalar::Bool),
        (Value::Bytes(Vec::new()), Scalar::Bytes),
        (Value::Int8(1), Scalar::Int2),
        (Value::Uint8(1), Scalar::Int2),
        (Value::Uint16(1), Scalar::Int4),
        (Value::Uint32(1), Scalar::Int8),
        (Value::Uint64(1), Scalar::Numeric),
        (Value::Float32(1.0), Scalar::Float4),
        (Value::Text(String::new()), Scalar::Text),
        (Value::Uuid(Uuid::from_bytes([1; 16])), Scalar::Uuid),
        (Value::Json(Json::null()), Scalar::Jsonb),
        (Value::Date(1), Scalar::Date),
        (Value::Time(1), Scalar::Time),
        (Value::LocalTime(1), Scalar::Time),
        (Value::ZonedTime(1, 0), Scalar::TimeTz),
        (Value::LocalDateTime(1, 0), Scalar::Timestamp),
        (Value::DateTime(1, 0), Scalar::TimestampTz),
        (Value::Duration(1, 0), Scalar::Interval),
        (Value::Record(Vec::new()), Scalar::Json),
    ] {
        assert_eq!(Scalar::of_value(&value), scalar, "{value:?}");
    }
    let of = |values: &[Value]| Kind::of_values(values.iter());
    let numbers = [Value::Uint64(1), Value::Float64(0.5)];
    assert_eq!(of(&numbers), Kind::One(Scalar::Numeric));
}
