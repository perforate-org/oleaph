use std::slice;

use leaph_gql::ast::Keyword;

use super::{Kind, Scalar, Type, Value, ValueType, declared};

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
    assert_eq!(
        list(Type::TypedList(Box::new(int()))),
        Some(Kind::One(Scalar::Json))
    );
    assert_eq!(Kind::of_type(&Type::Unknown), None);
}
