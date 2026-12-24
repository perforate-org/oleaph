use std::collections::BTreeSet;

use leaph_gql::ast::Keyword;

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
        assert_eq!(Kind::Many(scalar).size(), -1);
        // What is stored as it is told of as it.
        let is_text = matches!(scalar, Scalar::Varchar | Scalar::Uuid);
        let told = if is_text { Scalar::Text } else { scalar };
        assert_eq!(Scalar::of_type(&scalar.declared()), told);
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
