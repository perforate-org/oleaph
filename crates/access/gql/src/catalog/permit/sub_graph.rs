//! A part of a graph, by what a program says of it.

use std::collections::BTreeMap;

use oleaph_codec::{DecodeError, Reader, put_count};

use super::condition::{Test, decode_tests, encode_tests};
use super::{Allowed, Extent, Permit, Right, Selected};
use crate::catalog::name::Name;

/// Which nodes, or which edges, are in a part of a graph.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
enum Chosen {
    /// All of them.
    #[default]
    All,
    /// Those that carry one of these labels and of which each test that goes
    /// with it is true.
    These(BTreeMap<Name, Vec<Test>>),
}

impl Chosen {
    /// Those of `labels`, for each of which each test that ever goes with it is
    /// to be true.
    fn of(labels: impl IntoIterator<Item = (Name, Vec<Test>)>) -> Self {
        let mut these: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for (label, tests) in labels {
            these.entry(label).or_default().extend(tests);
        }
        Self::These(these)
    }

    /// Those that are among `others` as well.
    fn among(&self, others: &Self) -> Self {
        match (self, others) {
            (Self::All, chosen) | (chosen, Self::All) => chosen.clone(),
            (Self::These(these), Self::These(others)) => {
                let both = these.iter().filter_map(|(label, tests)| {
                    let mut tests = tests.clone();
                    tests.extend(others.get(label)?.iter().cloned());
                    Some((label.clone(), tests))
                });
                Self::These(both.collect())
            }
        }
    }

    /// What is selected by all of `of` that is among them, and what is to be
    /// true of it. `label` tells the label it is of, and `labeled` selects by
    /// one.
    fn narrow<'c>(
        &'c self,
        of: &'c Selected,
        label: Option<&'c Name>,
        labeled: impl Fn(Name) -> Selected + 'c,
    ) -> Vec<(Selected, &'c [Test])> {
        let Self::These(these) = self else {
            return vec![(of.clone(), &[])];
        };
        let is_of = |name: &Name| label.is_none_or(|label| label == name);
        let these = these.iter().filter(|(name, _)| is_of(name));
        let these = these.map(|(name, tests)| (labeled(name.clone()), tests.as_slice()));
        these.collect()
    }

    /// Appends `0 | 1 count u32 (name tests)*`, the names ascending.
    fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        let Self::These(these) = self else {
            out.push(0);
            return Ok(());
        };
        out.push(1);
        put_count(out, these.len())?;
        these.iter().try_for_each(|(label, tests)| {
            label.encode(out)?;
            encode_tests(tests, out)
        })
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            0 => Ok(Self::All),
            1 => {
                let count = reader.read::<u32>()?;
                let each = (0..count).map(|_| Ok((Name::decode(reader)?, decode_tests(reader)?)));
                let each = each.collect::<Result<Vec<_>, DecodeError>>()?;
                let are_ascending = each.is_sorted_by(|(label, _), (next, _)| label < next);
                let these = each.into_iter().collect();
                are_ascending
                    .then_some(Self::These(these))
                    .ok_or(DecodeError::Invalid)
            }
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// A part of a graph: the nodes and the edges of some labels, or those of which
/// something is true.
///
/// An edge is in it where both of its ends are too. Whatever is asked of the
/// part finds what a graph would that has nothing else, and changes nothing
/// else.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubGraph {
    nodes: Chosen,
    edges: Chosen,
}

impl SubGraph {
    /// It with no nodes but those that carry one of `labels` and of which each
    /// test that goes with it is true.
    #[must_use]
    pub fn of_nodes(self, labels: impl IntoIterator<Item = (Name, Vec<Test>)>) -> Self {
        let nodes = self.nodes.among(&Chosen::of(labels));
        Self { nodes, ..self }
    }

    /// It with no edges but those of one of `labels`, likewise.
    #[must_use]
    pub fn of_edges(self, labels: impl IntoIterator<Item = (Name, Vec<Test>)>) -> Self {
        let edges = self.edges.among(&Chosen::of(labels));
        Self { edges, ..self }
    }

    /// What is in both.
    #[must_use]
    pub fn among(&self, other: &Self) -> Self {
        Self {
            nodes: self.nodes.among(&other.nodes),
            edges: self.edges.among(&other.edges),
        }
    }

    /// To do anything with what is in it.
    #[must_use]
    pub fn allowed(&self) -> Allowed {
        let all = || Extent::All;
        let rights = [
            Right::See,
            Right::Read(all()),
            Right::Create(all()),
            Right::Update(all()),
            Right::Delete,
        ];
        let every = [Selected::AllNodes, Selected::AllEdges];
        let every = every.into_iter().flat_map(|of| {
            let rights = rights.clone().into_iter();
            rights.map(move |right| Permit::new(of.clone(), right))
        });
        self.of(&every.collect())
    }

    /// What `allowed` lets one do with what is in it.
    #[must_use]
    pub fn of(&self, allowed: &Allowed) -> Allowed {
        allowed
            .iter()
            .flat_map(|permit| self.permits(permit))
            .collect()
    }

    /// What `permit` is of that is in it.
    fn permits(&self, permit: &Permit) -> Vec<Permit> {
        let all = permit.of();
        let narrowed = match all {
            Selected::AllNodes => self.nodes.narrow(all, None, Selected::Nodes),
            Selected::Nodes(label) => self.nodes.narrow(all, Some(label), Selected::Nodes),
            Selected::AllEdges => self.edges.narrow(all, None, Selected::Edges),
            Selected::Edges(label) => self.edges.narrow(all, Some(label), Selected::Edges),
        };
        let narrowed = narrowed.into_iter();
        narrowed
            .flat_map(|(of, tests)| permit.narrowed(&of, tests))
            .collect()
    }

    /// Appends it: which nodes, then which edges.
    ///
    /// # Errors
    ///
    /// When there are more than a length can say.
    pub fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        self.nodes.encode(out)?;
        self.edges.encode(out)
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    ///
    /// # Errors
    ///
    /// [`DecodeError`] when it is no such thing.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            nodes: Chosen::decode(reader)?,
            edges: Chosen::decode(reader)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use leaph_gql::Value;
    use oleaph_codec::{DecodeError, Reader};
    use proptest::collection::{btree_set, vec};
    use proptest::option;
    use proptest::prelude::{Strategy, any, proptest};

    use super::super::condition::Proviso;
    use super::{Allowed, Extent, Name, Permit, Right, Selected, SubGraph, Test};
    use crate::Comparison;

    fn name(name: &str) -> Name {
        Name::new(name).unwrap()
    }

    /// Labels, each with what their `age` is less than.
    fn labels() -> impl Strategy<Value = Option<Vec<(Name, Vec<Test>)>>> {
        let tests = vec(any::<i64>(), 0..3).prop_map(|ages| {
            let tests = ages.into_iter().map(Value::Int64);
            let tests = tests.map(|age| Test::new(name("age"), Comparison::Less, &age).unwrap());
            tests.collect::<Vec<_>>()
        });
        let labels = btree_set("[A-C]", 0..3);
        option::of(
            (labels, tests)
                .prop_map(|(all, tests)| all.iter().map(|of| (name(of), tests.clone())).collect()),
        )
    }

    fn parts() -> impl Strategy<Value = SubGraph> {
        (labels(), labels()).prop_map(|(nodes, edges)| {
            let part = SubGraph::default();
            let part = nodes.into_iter().fold(part, SubGraph::of_nodes);
            edges.into_iter().fold(part, SubGraph::of_edges)
        })
    }

    fn decode(bytes: &[u8]) -> Result<SubGraph, DecodeError> {
        let mut reader = Reader::new(bytes);
        let part = SubGraph::decode(&mut reader)?;
        reader.finish()?;
        Ok(part)
    }

    proptest! {
        #[test]
        fn a_part_reads_back_and_no_less_of_it_does(part in parts()) {
            let mut bytes = Vec::new();
            part.encode(&mut bytes).unwrap();
            assert_eq!(decode(&bytes).as_ref(), Ok(&part));
            for end in 0..bytes.len() {
                assert!(decode(&bytes[..end]).is_err(), "{end}");
            }
        }

        #[test]
        fn a_part_of_the_whole_is_that_part(part in parts()) {
            let whole = SubGraph::default();
            assert_eq!(part.among(&whole), part);
            assert_eq!(whole.among(&part), part);
        }
    }

    #[test]
    fn labels_come_in_order_and_once() {
        let nodes = |labels: &[&str]| {
            let of = labels.iter().map(|label| (name(label), Vec::new()));
            let mut bytes = Vec::new();
            SubGraph::default().of_nodes(of).encode(&mut bytes).unwrap();
            bytes
        };
        let mut two = nodes(&["A", "B"]);
        // One that says which, how many, a length, and then the name.
        let [first, second] = [9, 9 + 1 + 4 + 4];
        assert_eq!([two[first], two[second]], [b'A', b'B']);
        for (one, other) in [(b'B', b'A'), (b'A', b'A')] {
            (two[first], two[second]) = (one, other);
            assert_eq!(decode(&two), Err(DecodeError::Invalid));
        }
        assert_eq!(decode(&[2]), Err(DecodeError::Tag(2)));
    }

    #[test]
    fn two_parts_share_only_labels_that_both_have() {
        let of = |labels: &[&str]| {
            let labels = labels.iter().map(|label| (name(label), Vec::new()));
            SubGraph::default().of_nodes(labels)
        };
        assert_eq!(of(&["A", "B"]).among(&of(&["B", "C"])), of(&["B"]));
        assert_eq!(of(&["A"]).of_nodes([]), of(&[]), "one after the other");
    }

    /// That `age` is less than 18.
    fn young() -> Test {
        Test::new(name("age"), Comparison::Less, &Value::Int64(18)).unwrap()
    }

    /// What `permit` is of that is in the part with the nodes and the edges
    /// `L` that are young.
    fn in_part(permit: Permit) -> Vec<Permit> {
        let those = || [(name("L"), vec![young()])];
        let part = SubGraph::default().of_nodes(those()).of_edges(those());
        let within = part.of(&std::iter::once(permit).collect::<Allowed>());
        within.iter().cloned().collect()
    }

    fn if_young(permit: Permit) -> Permit {
        let young = Proviso::new(vec![young()], None).unwrap();
        permit.when(young).unwrap()
    }

    #[test]
    fn what_is_read_of_a_node_is_of_one_in_the_part() {
        let some = || Extent::Property(name("age"));
        for right in [
            Right::See,
            Right::Read(some()),
            Right::Select(some()),
            Right::Delete,
        ] {
            let labeled = Permit::new(Selected::Nodes(name("L")), right.clone());
            for of in [Selected::AllNodes, Selected::Nodes(name("L"))] {
                let within = in_part(Permit::new(of, right.clone()));
                assert_eq!(within, [if_young(labeled.clone())]);
            }
            let other = Permit::new(Selected::Nodes(name("M")), right);
            assert_eq!(in_part(other), []);
        }
    }

    #[test]
    fn what_is_read_of_an_edge_is_where_one_sees_it() {
        let edge = |right| Permit::new(Selected::Edges(name("L")), right);
        let read = || edge(Right::Read(Extent::Property(name("age"))));
        let select = edge(Right::Select(Extent::Property(name("age"))));
        assert_eq!(in_part(read()), [read()]);
        assert_eq!(in_part(select), [if_young(edge(Right::See)), read()]);
        let all = || edge(Right::Select(Extent::All));
        assert_eq!(in_part(all()), [if_young(all())]);
    }
}
