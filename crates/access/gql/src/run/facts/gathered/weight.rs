//! How much memory that takes which a query holds.

use leaph_gql::Value;
use oleaph_graph::GlobalVertexId;

use crate::row::element::{Edge, Element, Walk};
use crate::row::{Held, Row};

/// Something that takes memory.
pub(crate) trait Weigh {
    /// About how many bytes it takes, itself among them.
    fn weight(&self) -> usize;

    /// What all of `these` weigh.
    fn weigh_all<'w>(these: impl IntoIterator<Item = &'w Self>) -> usize
    where
        Self: Sized + 'w,
    {
        let mut before = None;
        these.into_iter().fold(0, |all, one| {
            let weight = one.weight_after(before.replace(one));
            all.saturating_add(weight)
        })
    }

    /// What it adds to what `before` takes, which lies right before it and is there as long as
    /// this: what both hold in one place is weighed once.
    fn weight_after(&self, before: Option<&Self>) -> usize
    where
        Self: Sized,
    {
        let _nothing_in_common = before;
        self.weight()
    }
}

/// About how many bytes `value` takes.
#[must_use]
pub fn weight(value: &Value) -> usize {
    value.weight()
}

impl Weigh for Value {
    fn weight(&self) -> usize {
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "the others hold nothing beside themselves"
        )]
        let held = match self {
            Self::Text(text) => text.len(),
            Self::Bytes(bytes) => bytes.len(),
            Self::Json(json) => json.as_bytes().len(),
            Self::List(values) => Self::weigh_all(values),
            Self::Path(elements) => size_of_val(elements.as_slice()),
            Self::Record(fields) => {
                let names = fields.iter().map(|(name, _)| name.len());
                let names = names.map(|name| name.saturating_add(size_of::<String>()));
                names.fold(
                    Self::weigh_all(fields.iter().map(|(_, held)| held)),
                    usize::saturating_add,
                )
            }
            Self::Extension(value) => size_of_val(&**value),
            _ => 0,
        };
        held.saturating_add(size_of::<Self>())
    }
}

impl Weigh for Held {
    fn weight(&self) -> usize {
        let held = match self {
            Self::Element(Element::Walk(walk)) => walk.weight(),
            Self::Element(_) => 0,
            Self::Value(value) => value.weight().saturating_sub(size_of::<Value>()),
            Self::Shared(value) => value.weight(),
        };
        held.saturating_add(size_of::<Self>())
    }
}

impl Weigh for (Vec<u8>, Vec<u8>) {
    fn weight(&self) -> usize {
        let held = self.0.len().saturating_add(self.1.len());
        held.saturating_add(size_of::<Self>())
    }
}

impl Weigh for Walk {
    fn weight(&self) -> usize {
        let hop = size_of::<(Edge, GlobalVertexId)>();
        size_of::<Self>().saturating_add(self.len().saturating_mul(hop))
    }
}

impl Weigh for Row {
    fn weight(&self) -> usize {
        self.weight_after(None)
    }

    fn weight_after(&self, before: Option<&Self>) -> usize {
        let held = self.into_iter().enumerate().map(|(place, held)| {
            let is_there = before.is_some_and(|before| before.shares(place, held));
            if is_there {
                size_of::<Held>()
            } else {
                held.weight()
            }
        });
        held.fold(size_of::<Self>(), usize::saturating_add)
    }
}

#[cfg(test)]
mod tests {
    use std::any::Any;
    use std::fmt;

    use leaph_gql::types::PathElement;
    use leaph_gql::{ExtensionValue, Value};

    use super::Weigh as _;
    use crate::plan::Slot;
    use crate::row::{Held, Row};

    /// A value of a kind that the language does not know.
    #[derive(Debug, Clone, PartialEq)]
    struct Odd([u8; 40]);

    impl fmt::Display for Odd {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("odd")
        }
    }

    impl ExtensionValue for Odd {
        fn type_name(&self) -> &'static str {
            "ODD"
        }

        fn clone_box(&self) -> Box<dyn ExtensionValue> {
            Box::new(self.clone())
        }

        fn eq_ext(&self, other: &dyn ExtensionValue) -> bool {
            other.as_any().downcast_ref() == Some(self)
        }

        fn as_any(&self) -> &dyn Any {
            self
        }
    }

    #[test]
    fn a_value_weighs_what_it_holds_and_itself() {
        let bare = size_of::<Value>();
        let text = |length| Value::Text("x".repeat(length));
        let record = Value::Record(vec![("name".to_owned(), text(5))]);
        for (value, weight) in [
            (Value::Null, 0),
            (Value::Int64(1), 0),
            (text(100), 100),
            (Value::Bytes(vec![0; 7]), 7),
            (Value::List(vec![text(3), Value::Null]), 3 + 2 * bare),
            (Value::Json("[1,2]".parse().unwrap()), 5),
            (
                Value::Path(vec![PathElement::Vertex(Vec::new().into()); 3]),
                3 * size_of::<PathElement>(),
            ),
            (Value::Extension(Box::new(Odd([0; 40]))), 40),
            (record, 4 + size_of::<String>() + 5 + bare),
        ] {
            assert_eq!(value.weight(), weight + bare, "{value}");
        }
    }

    #[test]
    fn a_row_weighs_what_it_holds_and_itself() {
        let text = Value::Text("x".repeat(100));
        let row = Row::default().with([(Slot::FIRST, text)]);
        let held = 100 + size_of::<Held>();
        assert_eq!(row.weight(), held + size_of::<Row>());
        assert_eq!(Row::weigh_all([&row, &row]), 2 * row.weight());
        let none: [&Row; 0] = [];
        assert_eq!(Row::weigh_all(none), 0);
    }
}
