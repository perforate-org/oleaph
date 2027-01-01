//! What tells the texts that someone sees from the others in an index of words,
//! by what this keeps beside each.

use std::io;

use lara_graph::NodeLabel;
use leaph_gql::Value;
use oleaph_codec::{DecodeError, Reader, put_count};
use oleaph_data::PropertyId;

use super::condition::Comparison;
use super::rule::{Fact, Rule};

/// How long a text or some bytes are at most that an index has beside a text to
/// tell it by.
const LONGEST: usize = 256;

/// How far one lies within another at most: no permits come to more, nor what a
/// query adds to them.
const DEEPEST: usize = 7;

/// What has to be so of a vertex, by its labels and by what is kept beside its
/// text ([`By::beside`](crate::By::beside)).
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "whoever has the texts asks all")]
pub enum Criterion {
    /// It carries the label.
    Label(NodeLabel),
    /// This is true of it.
    Fact(Fact),
    /// All of these are so.
    All(Vec<Self>),
    /// One of these is.
    Any(Vec<Self>),
}

impl Criterion {
    /// That `rule` holds; `None` where an index that keeps what is
    /// `beside` a text does not tell.
    pub(super) fn of(rule: &Rule, beside: &[PropertyId]) -> Option<Self> {
        if rule.lead().is_some() || rule.ends().iter().any(Option::is_some) {
            return None;
        }
        let facts = rule.own().iter();
        let facts = facts.map(|fact| is_told(fact, beside).then(|| Self::Fact(fact.clone())));
        facts.collect::<Option<_>>().map(Self::All)
    }

    /// That what is under `property` compares so with one of `values`, as a query
    /// asks; `None` where an index that keeps what is `beside` a text does not tell.
    pub(crate) fn asked(
        (property, comparison): (PropertyId, Comparison),
        values: &[Value],
        beside: &[PropertyId],
    ) -> Option<Self> {
        let fact = Fact::new(property, comparison, values)?;
        is_told(&fact, beside).then_some(Self::Fact(fact))
    }

    /// That both this and `other` are so.
    pub(crate) fn and(self, other: Self) -> Self {
        let [mut all, others] = [self, other].map(|one| match one {
            Self::All(all) => all,
            one @ (Self::Label(_) | Self::Fact(_) | Self::Any(_)) => vec![one],
        });
        all.extend(others);
        Self::All(all)
    }

    /// Appends `0 label u16 | 1 fact | 2 count u32 criterion* | 3 count u32
    /// criterion*`.
    ///
    /// # Errors
    ///
    /// More than `u32::MAX` of something.
    pub fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        let (tag, some) = match self {
            Self::Label(label) => {
                out.push(0);
                out.extend_from_slice(&label.id().to_le_bytes());
                return Ok(());
            }
            Self::Fact(fact) => {
                out.push(1);
                return fact.encode(out);
            }
            Self::All(all) => (2, all),
            Self::Any(any) => (3, any),
        };
        out.push(tag);
        put_count(out, some.len())?;
        some.iter().try_for_each(|one| one.encode(out))
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    ///
    /// # Errors
    ///
    /// It is none, or one that no permits come to.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Self::within(reader, DEEPEST)
    }

    /// Reads one that others may lie in, as deep as `depth`.
    fn within(reader: &mut Reader<'_>, depth: usize) -> Result<Self, DecodeError> {
        let depth = depth.checked_sub(1).ok_or(DecodeError::Invalid)?;
        let some = |rest: &mut Reader<'_>| {
            let some = (0..rest.read::<u32>()?).map(|_| Self::within(rest, depth));
            some.collect::<Result<_, _>>()
        };
        match reader.read::<u8>()? {
            0 => Ok(Self::Label(NodeLabel::new(reader.read()?))),
            1 => Fact::decode(reader).map(Self::Fact),
            2 => some(reader).map(Self::All),
            3 => some(reader).map(Self::Any),
            tag => Err(DecodeError::Tag(tag)),
        }
    }
}

/// Whether what an index keeps `beside` a text says if `fact` is so, just as
/// the graph does.
fn is_told(fact: &Fact, beside: &[PropertyId]) -> bool {
    let is_ordered = !matches!(fact.comparison(), Comparison::Equal | Comparison::Unequal);
    let is_equal = fact.comparison() == Comparison::Equal;
    let is_known = |value: &Value| {
        let len = if let Value::Text(text) = value {
            text.len()
        } else if let Value::Bytes(bytes) = value {
            bytes.len()
        } else if matches!(value, Value::Bool(_)) {
            return !is_ordered;
        } else {
            // What is no number at all is unequal to every one, and not kept.
            return (is_equal || is_ordered) && is_whole(value);
        };
        is_equal && len <= LONGEST
    };
    beside.contains(&fact.property()) && fact.values().all(|value| is_known(&value))
}

/// Whether `value` is a whole number.
const fn is_whole(value: &Value) -> bool {
    matches!(
        value,
        Value::Int8(_)
            | Value::Int16(_)
            | Value::Int32(_)
            | Value::Int64(_)
            | Value::Int128(_)
            | Value::Uint8(_)
            | Value::Uint16(_)
            | Value::Uint32(_)
            | Value::Uint64(_)
            | Value::Uint128(_)
    )
}

#[cfg(test)]
mod tests {
    use lara_graph::NodeLabel;
    use leaph_gql::Value;
    use oleaph_codec::Reader;
    use oleaph_data::PropertyId;

    use super::{Comparison, Criterion, Fact, LONGEST, Rule, is_told};
    use crate::catalog::name::Name;
    use crate::catalog::numbers::{Kind, Numbers};
    use crate::catalog::permit::condition::{Heading, Kept, Leg, Proviso, Test, Tip, Trail};

    /// That what is under `property` compares so with one of `values`.
    fn fact(property: u16, comparison: Comparison, values: &[Value]) -> Fact {
        let mut bytes = property.to_le_bytes().to_vec();
        comparison.encode(&mut bytes);
        let count = u32::try_from(values.len()).unwrap();
        bytes.extend_from_slice(&count.to_le_bytes());
        for value in values {
            Kept::of(value).unwrap().encode(&mut bytes).unwrap();
        }
        Fact::decode(&mut Reader::new(&bytes)).unwrap()
    }

    #[test]
    fn an_index_tells_what_it_keeps_all_of() {
        use Comparison::{Equal, Less, Unequal};

        let beside = [PropertyId::new(2)];
        let text = |len: usize| Value::Text("a".repeat(len));
        let whole = Value::Int64(1);
        for (value, wanted) in [
            (Value::Bool(true), [true, true, false]),
            (whole.clone(), [true, false, true]),
            (Value::Uint8(1), [true, false, true]),
            (Value::Float64(1.5), [false; 3]),
            (text(LONGEST), [true, false, false]),
            (text(LONGEST + 1), [false; 3]),
            (Value::Bytes(vec![1; LONGEST]), [true, false, false]),
            (Value::Bytes(vec![1; LONGEST + 1]), [false; 3]),
        ] {
            let one = std::slice::from_ref(&value);
            let told = [Equal, Unequal, Less].map(|how| is_told(&fact(2, how, one), &beside));
            assert_eq!(told, wanted, "{value:?}");
        }
        let one = std::slice::from_ref(&whole);
        assert!(!is_told(&fact(1, Equal, one), &beside), "only its words");
        let some = fact(2, Equal, &[whole, Value::Float64(1.5)]);
        assert!(!is_told(&some, &beside), "not of each");
    }

    #[test]
    fn an_index_tells_nothing_of_what_edges_lead_to() {
        let a = || Name::new("a").unwrap();
        let learned = |kind| {
            let mut numbers = Numbers::new(kind);
            assert_eq!(numbers.learn(&a()), Ok(true));
            numbers
        };
        let [nodes, edges, properties] =
            [Kind::NodeLabel, Kind::EdgeLabel, Kind::Property].map(learned);
        let test = || Test::new(a(), Comparison::Equal, &Value::Int64(3)).unwrap();
        let leg = Leg {
            edge: a(),
            heading: Heading::Onward,
            to: a(),
        };
        let trail = Trail::new(vec![leg], vec![test()]).unwrap();
        let end = Tip {
            label: a(),
            tests: Vec::new(),
        };
        let kept = PropertyId::new(properties.number(&a()).unwrap());
        for (condition, wanted) in [
            (Proviso::new(vec![test()], None), true),
            (Proviso::new(vec![test()], Some(trail)), false),
            (Proviso::between(vec![test()], [None, Some(end)]), false),
        ] {
            let condition = condition.unwrap();
            let rule = Rule::of(&condition, [&nodes, &edges, &properties]).unwrap();
            let is_told = Criterion::of(&rule, &[kept]).is_some();
            assert_eq!(is_told, wanted, "{condition:?}");
        }
    }

    #[test]
    fn what_is_to_be_so_is_kept_as_bytes() {
        let label = Criterion::Label(NodeLabel::new(7));
        let fact = Criterion::Fact(fact(2, Comparison::Less, &[Value::Int64(3)]));
        let any = Criterion::Any(vec![label.clone(), fact.clone()]);
        let all = Criterion::All(vec![any, fact, label]);
        let mut bytes = Vec::new();
        all.encode(&mut bytes).unwrap();
        let mut reader = Reader::new(&bytes);
        assert_eq!(Criterion::decode(&mut reader), Ok(all));
        for end in 0..bytes.len() {
            assert!(Criterion::decode(&mut Reader::new(&bytes[..end])).is_err());
        }
    }
}
