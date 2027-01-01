//! What is asked of an index that tells how well vertices go with something.

use std::collections::BTreeSet;
use std::sync::Arc;

use leaph_gql::Value;
use oleaph_data::{Likeness, narrowed};
use oleaph_graph::GlobalVertexId;

use super::IndexId;
use crate::catalog::permit::criterion::Criterion;

/// What is asked at once of some indexes of texts or vectors, all of vertices of
/// one label.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(clippy::exhaustive_structs, reason = "it says all that tells it")]
pub struct Scoring {
    /// What is looked for, and where.
    pub looks: Vec<Look>,
    /// The vertices that it is looked for in.
    pub among: Among,
    /// The vertices that there are.
    pub counted: Population,
}

/// What one index is asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(clippy::exhaustive_structs, reason = "it says all that tells it")]
pub struct Look {
    /// The index.
    pub index: IndexId,
    /// What is looked for.
    pub topic: Topic,
}

/// What an index is to tell how well each vertex goes with, as it
/// [reads](oleaph_data::Reading) them.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[expect(clippy::exhaustive_enums, reason = "one for each that an index reads")]
pub enum Topic {
    /// Some words.
    Words(Arc<str>),
    /// What a text means.
    Meaning(Arc<str>),
    /// What a text asks, word by word of it. That takes longer to tell than what it
    /// means, so that it is for [these](Among::These) alone.
    Answer(Arc<str>),
    /// A vector, and by what others are near it.
    Vector(Vector, Likeness),
}

impl Topic {
    /// Whether a model makes something of it first, and of each text in its own time.
    #[must_use]
    pub const fn is_by_model(&self) -> bool {
        matches!(self, Self::Meaning(_) | Self::Answer(_))
    }
}

/// A vector, as `f32`s.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Vector(
    /// Each little-endian, one after another.
    Arc<[u8]>,
);

impl Vector {
    /// The one that `value` is: a vector, a list of numbers, or the bytes of little-endian
    /// `f32`s. `None` where it is none.
    #[must_use]
    pub fn of(value: &Value) -> Option<Self> {
        if let Value::Bytes(bytes) = value {
            return Self::from_bytes(bytes);
        }
        if let Value::Vector(vector) = value {
            return Some(vector.numbers().to_vec().into());
        }
        let Value::List(each) = value else {
            return None;
        };
        let numbers = each.iter().map(|one| one.as_f64().map(narrowed));
        let numbers: Vec<_> = numbers.collect::<Option<_>>()?;
        Some(numbers.into())
    }

    /// That of little-endian `f32`s; `None` where some of them is cut off.
    #[must_use]
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let (_, rest) = bytes.as_chunks::<{ size_of::<f32>() }>();
        rest.is_empty().then(|| Self(bytes.into()))
    }

    /// It as [`Self::from_bytes`] reads it.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// Its numbers.
    #[must_use]
    pub fn numbers(&self) -> Vec<f32> {
        let (numbers, _) = self.0.as_chunks();
        numbers.iter().copied().map(f32::from_le_bytes).collect()
    }
}

impl From<Vec<f32>> for Vector {
    fn from(numbers: Vec<f32>) -> Self {
        Self(numbers.into_iter().flat_map(f32::to_le_bytes).collect())
    }
}

/// Of which vertices there are texts, to whoever asks how well some go with
/// something. How rare a word is, and how long a text, is told by these alone: no
/// other has to do with an answer.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Population {
    /// None but these, in ascending order.
    only: Option<Arc<[GlobalVertexId]>>,
    /// None but those of which this is so.
    whose: Option<Criterion>,
}

impl Population {
    /// All that the index has.
    #[must_use]
    pub const fn all() -> Self {
        Self {
            only: None,
            whose: None,
        }
    }

    /// None but `vertices`.
    #[must_use]
    pub fn only(vertices: impl IntoIterator<Item = GlobalVertexId>) -> Self {
        let vertices: BTreeSet<_> = vertices.into_iter().collect();
        Self {
            only: Some(vertices.into_iter().collect()),
            whose: None,
        }
    }

    /// Those of which `criterion` is so.
    #[must_use]
    pub const fn whose(criterion: Criterion) -> Self {
        Self {
            only: None,
            whose: Some(criterion),
        }
    }

    /// Those that are of this one and of `other`.
    #[must_use]
    pub fn and(&self, other: &Self) -> Self {
        let only = match (&self.only, &other.only) {
            (Some(mine), Some(theirs)) => {
                let both = mine.iter().copied();
                let both = both.filter(|one| theirs.binary_search(one).is_ok());
                Some(both.collect())
            }
            (one, None) | (None, one) => one.clone(),
        };
        let whose = match (&self.whose, &other.whose) {
            (Some(this), Some(that)) => Some(this.clone().and(that.clone())),
            (one, None) | (None, one) => one.clone(),
        };
        Self { only, whose }
    }

    /// The vertices that it has none but, in ascending order, if it says so.
    #[must_use]
    pub fn vertices(&self) -> Option<&[GlobalVertexId]> {
        self.only.as_deref()
    }

    /// What is so of all of them, if it says so.
    #[must_use]
    pub const fn criterion(&self) -> Option<&Criterion> {
        self.whose.as_ref()
    }
}

/// Which texts something is looked for in.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "some are known or none")]
pub enum Among {
    /// Those of these vertices.
    These(Vec<GlobalVertexId>),
    /// All of them, of which no more than so many are told of: the best. Those of
    /// several looks are the best by any.
    Best(u32),
}

/// What an index of texts or vectors makes of a [`Scoring`].
#[derive(Debug, Clone, PartialEq)]
#[expect(clippy::exhaustive_enums, reason = "it can tell, not yet, or never")]
pub enum Scored {
    /// Nothing yet: it is still to be built where the vertices are.
    Unbuilt,
    /// Nothing ever: nobody keeps such indexes for whoever reads this graph.
    Never,
    /// By each look, how well each vertex goes with its topic, the best first where
    /// these are asked for. With words it is a number greater than zero, and none
    /// for one in whose text there is none of them.
    Told(Vec<Told>),
}

/// How well each of some vertices goes with a topic.
pub(crate) type Told = Vec<(GlobalVertexId, f64)>;

/// Leaves of what each look `told` no vertices but the `most` best by any, the best
/// first, and of those that are as good the first.
pub fn shortlist(told: &mut [Told], most: u32) {
    let most = usize::try_from(most).unwrap_or(usize::MAX);
    for each in &mut *told {
        each.sort_unstable_by(|(one, better), (other, worse)| {
            worse.total_cmp(better).then(one.cmp(other))
        });
    }
    if let [alone] = told {
        alone.truncate(most);
        return;
    }
    let best = told.iter().flat_map(|each| each.iter().take(most));
    let best: BTreeSet<_> = best.map(|(vertex, _)| *vertex).collect();
    for each in told {
        each.retain(|(vertex, _)| best.contains(vertex));
    }
}

#[cfg(test)]
mod tests {
    use lara_graph::{NodeId, NodeLabel};
    use leaph_gql::Value;
    use oleaph_graph::{GlobalVertexId, Vgp};

    use super::{Population, Vector, shortlist};
    use crate::catalog::permit::criterion::Criterion;

    #[test]
    fn a_vector_is_a_list_of_numbers_or_its_bytes() {
        let list = Value::List(vec![
            Value::Int64(1),
            Value::Float64(-0.5),
            Value::Float32(2.0),
        ]);
        let vector = Vector::of(&list).unwrap();
        assert_eq!(vector.numbers(), [1.0, -0.5, 2.0]);
        assert_eq!(vector, vec![1.0, -0.5, 2.0].into());
        let bytes = Value::Bytes(vector.as_bytes().to_vec());
        assert_eq!(Vector::of(&bytes), Some(vector));
        for none in [
            Value::Null,
            Value::Int64(1),
            Value::List(vec![Value::Float64(1.0), Value::Null]),
            Value::List(vec![Value::Text("1".to_owned())]),
            Value::Bytes(vec![0; 5]),
        ] {
            assert_eq!(Vector::of(&none), None, "{none:?}");
        }
    }

    #[test]
    fn the_best_by_any_look_are_told_of_by_all() {
        let of = |each: &[(u32, f64)]| -> Vec<_> {
            let vertex = |node| GlobalVertexId::new(Vgp::new(1), NodeId::new(node));
            let each = each.iter();
            each.map(|(node, score)| (vertex(*node), *score)).collect()
        };
        let all = [(3, 0.5), (4, 0.5), (1, 0.1), (2, 0.9)];
        let mut alone = [of(&all)];
        shortlist(&mut alone, 2);
        assert_eq!(alone, [of(&[(2, 0.9), (3, 0.5)])]);
        let mut both = [of(&all), of(&[(5, 1.0), (1, 7.0), (2, 2.0), (4, 2.0)])];
        shortlist(&mut both, 2);
        assert_eq!(
            both,
            [
                of(&[(2, 0.9), (3, 0.5), (1, 0.1)]),
                of(&[(1, 7.0), (2, 2.0)])
            ]
        );
        shortlist(&mut [], 1);
    }

    #[test]
    fn a_population_has_what_both_have() {
        let vertex = |node| GlobalVertexId::new(Vgp::new(1), NodeId::new(node));
        let only = |nodes: &[u32]| Population::only(nodes.iter().copied().map(vertex));
        let label = |number| Criterion::Label(NodeLabel::new(number));
        let whose = |number| Population::whose(label(number));
        assert_eq!(
            only(&[3, 1, 3]).vertices(),
            Some(&[vertex(1), vertex(3)][..])
        );
        assert_eq!(only(&[1, 2, 3]).and(&only(&[4, 3, 2])), only(&[2, 3]));
        let all = Population::all();
        for one in [only(&[1]), whose(1), all.clone()] {
            assert_eq!(one.and(&all), one);
            assert_eq!(all.and(&one), one);
        }
        let both = whose(1).and(&only(&[1, 2])).and(&whose(2)).and(&whose(3));
        assert_eq!(both.vertices(), only(&[1, 2]).vertices());
        let labels = Criterion::All([1, 2, 3].map(label).into());
        assert_eq!(both.criterion(), Some(&labels));
    }
}
