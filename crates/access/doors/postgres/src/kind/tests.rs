use std::slice;

use leaph_gql::ast::Keyword;
use leaph_gql::value::json::Json;
use leaph_gql::value::network::Network;
use leaph_gql::value::search::{TsQuery, TsVector};
use leaph_gql::value::uuid::Uuid;
use leaph_gql::value::vector::Vector;
use oleaph_gql::{Catalog, Parsed, Text};

use super::{Extent, Kind, Labelled, Scalar, Type, Value, ValueType, declared, meant, written};

#[test]
fn a_label_is_a_text_with_the_number_of_its_type() {
    let of = Labelled::since(7).unwrap();
    let labels = [
        (
            Kind::Label(of),
            of.one(),
            4,
            "text",
            Kind::One(Scalar::Text),
        ),
        (
            Kind::Labels(of),
            of.many(),
            -1,
            "text[]",
            Kind::Many(Scalar::Text),
        ),
    ];
    for (kind, oid, size, shown, plain) in labels {
        assert_eq!((kind.oid(), kind.size()), (oid, size));
        assert_eq!(Kind::of_oid(oid), Some(kind));
        assert_eq!(kind.to_string(), shown);
        assert_eq!(plain.labelled(of), kind);
        assert_eq!(kind.plain(), plain.plain());
        assert_eq!(meant(kind), None);
    }
    assert_eq!(Kind::Label(of).plain(), (Scalar::Text, Extent::One));
}

#[test]
fn each_type_goes_by_its_number() {
    for scalar in Scalar::all() {
        let (one, many) = scalar.numbers();
        assert_eq!(Kind::of_oid(one), Some(Kind::One(scalar)));
        assert_eq!(Kind::of_oid(many), Some(Kind::Many(scalar)));
        assert_eq!(Kind::One(scalar).oid(), one);
        assert_eq!(Kind::Many(scalar).oid(), many);
        assert_eq!(Kind::One(scalar).size(), scalar.size());
        assert_eq!(Kind::Many(scalar).size(), -1);
        // What is stored as it is told of as it.
        let told = match scalar {
            Scalar::Varchar | Scalar::Char | Scalar::Letter | Scalar::Name => {
                Kind::One(Scalar::Text)
            }
            Scalar::Class | Scalar::Function | Scalar::Namespace | Scalar::Type => {
                Kind::One(Scalar::Object)
            }
            Scalar::Int2Vector => Kind::Many(Scalar::Int2),
            Scalar::ObjectVector => Kind::Many(Scalar::Object),
            itself @ (Scalar::Bool
            | Scalar::Bytes
            | Scalar::Int8
            | Scalar::Int2
            | Scalar::Int4
            | Scalar::Text
            | Scalar::Object
            | Scalar::Json
            | Scalar::Float4
            | Scalar::Float8
            | Scalar::Date
            | Scalar::Time
            | Scalar::Timestamp
            | Scalar::TimestampTz
            | Scalar::Interval
            | Scalar::TimeTz
            | Scalar::Numeric
            | Scalar::Uuid
            | Scalar::Inet
            | Scalar::Cidr
            | Scalar::TsVector
            | Scalar::TsQuery
            | Scalar::Vector
            | Scalar::Jsonb) => Kind::One(itself),
        };
        let declared = declared(scalar);
        let stored = if let ValueType::List { element_type, .. } = declared {
            Type::TypedList(Box::new(Type::Scalar(*element_type)))
        } else {
            Type::Scalar(declared)
        };
        assert_eq!(Kind::of_type(&stored), Some(told));
    }
    assert_eq!(Kind::of_oid(0), None);
    let varchar = ValueType::Varchar {
        keyword: Keyword::new(""),
        max_length: Some(3),
    };
    let varchar = Kind::of_type(&Type::Scalar(varchar));
    assert_eq!(varchar, Some(Kind::One(Scalar::Varchar)));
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
    // The number of an object may be too large for a shorter integer.
    let object = Value::Uint32(1);
    assert_eq!(of(slice::from_ref(&object)), Kind::One(Scalar::Object));
    assert_eq!(of(&[object, Value::Int32(1)]), Kind::One(Scalar::Int8));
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
        Some(Kind::Many(Scalar::Int8))
    );
    assert_eq!(Kind::of_type(&Type::Unknown), None);
}

#[test]
fn each_value_is_written_as_the_type_nearest_to_it() {
    let network = Network::new([10, 0, 0, 0].into(), 8).unwrap();
    for (value, scalar) in [
        (Value::Bool(true), Scalar::Bool),
        (Value::Bytes(Vec::new()), Scalar::Bytes),
        (Value::Int8(1), Scalar::Int2),
        (Value::Uint8(1), Scalar::Int2),
        (Value::Uint16(1), Scalar::Int4),
        (Value::Uint32(1), Scalar::Object),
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
        (Value::ZonedDateTime(1, 0, 0), Scalar::TimestampTz),
        (Value::Duration(1, 0), Scalar::Interval),
        (Value::Record(Vec::new()), Scalar::Json),
        (Value::TsVector(TsVector::default()), Scalar::TsVector),
        (Value::TsQuery(TsQuery::default()), Scalar::TsQuery),
        (Value::Vector(Vector::new([1.0]).unwrap()), Scalar::Vector),
        (Value::Inet(network), Scalar::Inet),
        (Value::Cidr(network), Scalar::Cidr),
    ] {
        assert_eq!(written(&value), scalar, "{value:?}");
    }
    let of = |values: &[Value]| Kind::of_values(values.iter());
    let numbers = [Value::Uint64(1), Value::Float64(0.5)];
    assert_eq!(of(&numbers), Kind::One(Scalar::Numeric));
}

#[test]
fn a_column_of_the_system_has_a_type_of_its_own() {
    let asked = "SELECT c.relname, c.relkind, i.indkey, i.indclass, c.relhasindex \
                 FROM pg_class c JOIN pg_index i ON i.indrelid = c.oid";
    let shape = Parsed::of(&Text::sql(asked)).unwrap();
    let shape = shape.shape(&Catalog::default()).unwrap();
    let kinds: Vec<_> = shape.columns.iter().map(Kind::of_column).collect();
    let scalars = [
        Scalar::Name,
        Scalar::Letter,
        Scalar::Int2Vector,
        Scalar::ObjectVector,
        Scalar::Bool,
    ];
    assert_eq!(kinds, scalars.map(|scalar| Some(Kind::One(scalar))));
}

#[test]
fn what_may_be_meant_as_another_type_says_nothing() {
    for (kind, is_said) in [
        (Kind::One(Scalar::Int4), true),
        (Kind::One(Scalar::Date), true),
        (Kind::One(Scalar::Jsonb), true),
        (Kind::Many(Scalar::Int4), true),
        (Kind::One(Scalar::Json), false),
        (Kind::One(Scalar::Object), false),
        (Kind::Many(Scalar::Object), false),
        (Kind::One(Scalar::Class), false),
        (Kind::One(Scalar::Int2Vector), false),
    ] {
        assert_eq!(meant(kind).is_some(), is_said, "{kind:?}");
    }
}
