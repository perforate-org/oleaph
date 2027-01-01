//! The types that a client says the parameters of a statement have.

use std::collections::BTreeMap;
use std::io;
use std::mem::discriminant;

use leaph_gql::Value;
use leaph_gql::ast::{Keyword, ValueType};
use leaph_gql::type_check::Type;
use leaph_gql::type_check::types::infer_literal;
use oleaph_codec::{DecodeError, Reader, put_bytes};

/// That of `$1`, of `$2` and so on, each as the [place](types) of it from 1, or 0 where
/// none is said. The last says one.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Types(Vec<u8>);

/// What is added to a type for an array of it.
const LISTED: u8 = 0x80;

/// Those that may be said, but for texts: what a client says is one may be anything
/// that is written.
fn types() -> [ValueType; 23] {
    let keyword = || Keyword::new("");
    [
        ValueType::Bool { keyword: keyword() },
        ValueType::Int8 { keyword: keyword() },
        ValueType::Int16 { keyword: keyword() },
        ValueType::Int32 { keyword: keyword() },
        ValueType::Int64 { keyword: keyword() },
        ValueType::Float32 { keyword: keyword() },
        ValueType::Float64 { keyword: keyword() },
        ValueType::Decimal {
            keyword: keyword(),
            precision: None,
            scale: None,
        },
        ValueType::Date,
        ValueType::LocalTime {
            keyword: keyword(),
            precision: None,
        },
        ValueType::ZonedTime {
            keyword: keyword(),
            precision: None,
        },
        ValueType::LocalDateTime {
            keyword: keyword(),
            precision: None,
        },
        ValueType::DateTime,
        ValueType::ZonedDateTime {
            keyword: keyword(),
            precision: None,
        },
        ValueType::Duration,
        ValueType::Uuid,
        ValueType::Inet,
        ValueType::Cidr,
        ValueType::Bytes { max_length: None },
        ValueType::Json,
        ValueType::TsVector,
        ValueType::TsQuery,
        ValueType::Vector { dimensions: None },
    ]
}

/// What stands for `kind`, if it is one of those.
fn code(kind: &ValueType) -> Option<u8> {
    if let ValueType::List { element_type, .. } = kind {
        let each = code(element_type)?;
        return (each & LISTED == 0).then_some(each | LISTED);
    }
    let place = types()
        .iter()
        .position(|one| discriminant(one) == discriminant(kind))?;
    u8::try_from(place).ok()?.checked_add(1)
}

/// The type that `code` stands for.
fn kind(code: u8) -> Option<ValueType> {
    let place = usize::from(code & !LISTED).checked_sub(1)?;
    let one = types().into_iter().nth(place)?;
    if code & LISTED == 0 {
        return Some(one);
    }
    Some(ValueType::List {
        keyword: Keyword::new(""),
        element_type: Box::new(one),
        max_length: None,
    })
}

impl Types {
    /// Those of `said`, that of `$1` first.
    pub(super) fn new(said: impl IntoIterator<Item = Option<ValueType>>) -> Self {
        let codes = said.into_iter().map(|one| one.as_ref().and_then(code));
        let mut codes: Vec<_> = codes.map(Option::unwrap_or_default).collect();
        let last = codes.iter().rposition(|one| *one != 0);
        codes.truncate(last.map_or(0, |last| last.saturating_add(1)));
        Self(codes)
    }

    /// Those of the values of `parameters`, by their numbers.
    pub(super) fn of(parameters: &BTreeMap<String, Value>) -> Self {
        let values = (1..=parameters.len()).map(|number| parameters.get(&number.to_string()));
        Self::new(values.map(|value| {
            if let Type::Scalar(kind) = infer_literal(value?) {
                Some(kind)
            } else {
                None
            }
        }))
    }

    /// Whether none is said.
    pub(super) const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// That of the parameter `name`, without its `$`.
    pub(super) fn get(&self, name: &str) -> Option<ValueType> {
        let place = name.parse::<usize>().ok()?.checked_sub(1)?;
        kind(*self.0.get(place)?)
    }

    /// Appends them.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_bytes(out, &self.0)
    }

    /// Reads what [`Self::encode`] wrote.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let codes = reader.bytes()?;
        let is_one = |code: &u8| *code == 0 || kind(*code).is_some();
        let is_ended = codes.last().is_some_and(|last| *last != 0);
        if is_ended && codes.iter().all(is_one) {
            Ok(Self(codes.to_vec()))
        } else {
            Err(DecodeError::Invalid)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use leaph_gql::Value;
    use leaph_gql::ast::ValueType;
    use oleaph_codec::{DecodeError, Reader};

    use super::{Types, kind, types};

    #[test]
    fn each_type_comes_back() {
        let lists = (1..=22).filter_map(|code: u8| kind(code | super::LISTED));
        let all: Vec<_> = types().into_iter().chain(lists).collect();
        assert_eq!(all.len(), 44);
        let said = Types::new(all.iter().cloned().map(Some));
        for (at, one) in all.iter().enumerate() {
            assert_eq!(said.get(&(at + 1).to_string()).as_ref(), Some(one));
        }
        let mut bytes = Vec::new();
        said.encode(&mut bytes).unwrap();
        assert_eq!(Types::decode(&mut Reader::new(&bytes)), Ok(said));
    }

    #[test]
    fn what_is_no_type_is_not_read() {
        for codes in [&[][..], &[1, 0], &[23], &[0x80], &[0x97, 1]] {
            let mut bytes = Vec::new();
            oleaph_codec::put_bytes(&mut bytes, codes).unwrap();
            let read = Types::decode(&mut Reader::new(&bytes));
            assert_eq!(read, Err(DecodeError::Invalid), "{codes:?}");
        }
    }

    #[test]
    fn a_value_says_its_type_unless_it_is_a_text_or_nothing() {
        let values = [
            Value::Null,
            Value::Date(3),
            Value::Text("a".to_owned()),
            Value::Null,
        ];
        let said = Types::of(&crate::numbered(values));
        assert_eq!(said, Types::new([None, Some(ValueType::Date)]));
        assert_eq!(said.get("2"), Some(ValueType::Date));
        for unsaid in ["0", "1", "3", "4", "name"] {
            assert_eq!(said.get(unsaid), None, "{unsaid}");
        }
        let none = Types::of(&BTreeMap::from([("a".to_owned(), Value::Date(3))]));
        assert!(none.is_empty());
        assert!(!said.is_empty());
    }
}
