//! What a search remembers of the vertices that ended the parts of its paths.

use std::cmp::Ordering;
use std::hash::{Hash, Hasher};
use std::mem::{Discriminant, discriminant};
use std::sync::Arc;

use leaph_gql::Value;
use leaph_gql_eval::scalar::compare_property_values;
use oleaph_graph::GlobalVertexId;
use oleaph_paths::parted::Seen;

use crate::plan::searched::later::Better;
use crate::run::facts::gathered::weight::Weigh;

/// A vertex, and all that later parts read of it: another of which they read the
/// same is as good, and is equal here.
#[derive(Debug, Clone)]
pub(super) struct Shown {
    vertex: GlobalVertexId,
    read: Arc<[Known]>,
}

/// Something that is read of a vertex.
#[derive(Debug, Clone)]
struct Known {
    value: Value,
    better: Better,
    /// The very value, or the vertex for one that cannot be written down.
    very: Very,
}

/// What tells something that is read from anything else.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum Very {
    Value(Vec<u8>),
    Vertex(GlobalVertexId),
}

/// What two things that are read have in common if one may serve for the other.
#[derive(Debug, PartialEq, Eq, Hash)]
pub(super) enum Like {
    /// That they are the same.
    Same(Very),
    /// That they are of one type, in which the one may be better.
    Kind(Discriminant<Value>),
}

impl Shown {
    /// `vertex`, of which the later parts read `values`.
    pub(super) fn of(
        vertex: GlobalVertexId,
        values: impl IntoIterator<Item = (Value, Better)>,
    ) -> Self {
        let values = values.into_iter();
        let read = values.map(|(value, better)| Known::of(vertex, value, better));
        Self {
            vertex,
            read: read.collect(),
        }
    }

    /// `vertex`, which later parts tell from any other.
    pub(super) fn itself(vertex: GlobalVertexId) -> Self {
        let read = Known {
            value: Value::Null,
            better: Better::Neither,
            very: Very::Vertex(vertex),
        };
        Self {
            vertex,
            read: Arc::new([read]),
        }
    }

    /// It, or one of which the same is read.
    pub(super) const fn vertex(&self) -> GlobalVertexId {
        self.vertex
    }

    fn very(&self) -> impl Iterator<Item = &Very> {
        self.read.iter().map(|read| &read.very)
    }
}

impl Known {
    fn of(vertex: GlobalVertexId, value: Value, better: Better) -> Self {
        let very = value.to_binary_bytes();
        Self {
            better: if is_ordered(&value) {
                better
            } else {
                Better::Neither
            },
            value,
            very: very.map_or(Very::Vertex(vertex), Very::Value),
        }
    }

    fn like(&self) -> Like {
        match self.better {
            Better::Neither => Like::Same(self.very.clone()),
            Better::Less | Better::More => Like::Kind(discriminant(&self.value)),
        }
    }

    /// Whether what is wanted of it is true wherever it is of `other`.
    fn serves_for(&self, other: &Self) -> bool {
        let wanted = match self.better {
            Better::Neither => return self.very == other.very,
            Better::Less => Ordering::Less,
            Better::More => Ordering::Greater,
        };
        let found = compare_property_values(&self.value, &other.value);
        self.very == other.very || found == Some(wanted) || found == Some(Ordering::Equal)
    }
}

/// Whether values like `value` have an order that they keep beside any other value
/// they are compared with.
fn is_ordered(value: &Value) -> bool {
    value.is_numeric()
        || matches!(
            value,
            Value::Text(_)
                | Value::Date(_)
                | Value::Time(_)
                | Value::LocalTime(_)
                | Value::DateTime(..)
                | Value::LocalDateTime(..)
                | Value::ZonedDateTime(..)
        )
}

impl PartialEq for Shown {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for Shown {}

impl PartialOrd for Shown {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Shown {
    fn cmp(&self, other: &Self) -> Ordering {
        self.very().cmp(other.very())
    }
}

impl Hash for Shown {
    fn hash<H: Hasher>(&self, state: &mut H) {
        for very in self.very() {
            very.hash(state);
        }
    }
}

impl Seen for Shown {
    type Like = Vec<Like>;

    fn like(&self) -> Self::Like {
        self.read.iter().map(Known::like).collect()
    }

    fn serves_for(&self, other: &Self) -> bool {
        let mut each = self.read.iter().zip(other.read.iter());
        each.all(|(one, its)| one.serves_for(its))
    }

    fn bytes(&self) -> usize {
        Known::weigh_all(self.read.iter())
    }
}

impl Weigh for Known {
    fn weight(&self) -> usize {
        let very = match &self.very {
            Very::Value(very) => very.len(),
            Very::Vertex(_) => 0,
        };
        let beside = size_of::<Self>().saturating_sub(size_of::<Value>());
        let value = self.value.weight();
        value.saturating_add(very).saturating_add(beside)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::hash::{BuildHasher as _, RandomState};

    use leaph_gql::Value;
    use oleaph_graph::GlobalVertexId;
    use oleaph_paths::parted::Seen as _;

    use super::{Better, Known, Shown};

    fn vertex(id: u64) -> GlobalVertexId {
        GlobalVertexId::from_bits(id).unwrap()
    }

    /// Whether what is read as `one` stands for what is as `other`.
    fn stands(better: Better, one: Value, other: Value) -> bool {
        let one = Shown::of(vertex(1), [(one, better)]);
        let other = Shown::of(vertex(2), [(other, better)]);
        one.like() == other.like() && one.serves_for(&other)
    }

    #[test]
    fn a_better_value_stands_for_a_worse() {
        let int = Value::Int64;
        for (better, wanted) in [
            (Better::Less, [true, true, false]),
            (Better::More, [false, true, true]),
            (Better::Neither, [false, true, false]),
        ] {
            let stand = [1, 2, 3].map(|one| stands(better, int(one), int(2)));
            assert_eq!(stand, wanted, "{better:?}");
        }
        let texts = ["a", "b"].map(|text| Value::Text(text.into()));
        let [a, b] = texts;
        assert!(stands(Better::Less, a.clone(), b.clone()) && !stands(Better::Less, b, a));
    }

    #[test]
    fn what_is_read_counts_with_what_tells_it_apart() {
        let text = |long| Value::Text("x".repeat(long));
        let bytes = |values: &[usize]| {
            let values = values.iter().map(|long| (text(*long), Better::Neither));
            Shown::of(vertex(1), values).bytes()
        };
        // The value, and its bytes as they are compared.
        assert_eq!(bytes(&[3000]) - bytes(&[1000]), 2 * 2000);
        assert_eq!(bytes(&[1000, 3000]), bytes(&[1000]) + bytes(&[3000]));
        assert_eq!(Shown::itself(vertex(1)).bytes(), size_of::<Known>());
    }

    #[test]
    fn what_has_no_order_stands_for_itself_alone() {
        assert!(stands(Better::Less, Value::Null, Value::Null));
        assert!(!stands(Better::Less, Value::Null, Value::Int64(1)));
        assert!(!stands(Better::Less, Value::Int64(1), Value::Float64(2.0)));
        let list = |entry| Value::List(vec![Value::Int64(entry)]);
        assert!(!stands(Better::Less, list(1), list(2)));
        assert!(stands(Better::Less, list(2), list(2)));
        let odd = Value::Float64(f64::NAN);
        assert!(stands(Better::Less, odd.clone(), odd.clone()));
        assert!(!stands(Better::Less, odd, Value::Float64(1.0)));
    }

    #[test]
    fn vertices_are_equal_if_the_same_is_read_of_them() {
        let of = |id, value| Shown::of(vertex(id), [(value, Better::Neither)]);
        let same = [of(1, Value::Int64(5)), of(2, Value::Int64(5))];
        assert_eq!(same[0], same[1]);
        let known: HashSet<_> = same
            .iter()
            .chain(&[of(3, Value::Float64(5.0))])
            .cloned()
            .collect();
        assert_eq!(known.len(), 2);
        let hasher = RandomState::new();
        let hash = |shown| hasher.hash_one(shown);
        assert_eq!(hash(&same[0]), hash(&same[1]));
        assert_ne!(hash(&same[0]), hash(&of(1, Value::Int64(6))));
        let [one, other] = [1, 2].map(|id| Shown::itself(vertex(id)));
        assert_ne!(one, other);
        assert!(one < other && one.like() != other.like());
        assert_eq!(other.vertex(), vertex(2));
    }
}
