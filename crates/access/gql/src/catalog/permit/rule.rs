//! The conditions of what someone is allowed, by the numbers of a graph.

use std::collections::BTreeSet;
use std::io;

use lara_graph::{EdgeLabel, NodeLabel};
use leaph_gql::Value;
use oleaph_codec::{DecodeError, Reader, put_count};
use oleaph_data::PropertyId;
use oleaph_graph::GlobalVertexId;

use super::condition::{Comparison, Heading, Kept, Leg, Proviso, Test, Tip, Trail};
use crate::catalog::layout::Layouts;
use crate::catalog::numbers::Numbers;

/// The names of a graph's vertex labels, edge labels and properties.
pub(super) type Names<'n> = [&'n Numbers; 3];

/// The place of a rule among the [`Rules`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct RuleId(u32);

impl RuleId {
    pub(super) fn encode(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.0.to_le_bytes());
    }

    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        reader.read().map(Self)
    }

    #[cfg(test)]
    pub(super) const fn new(place: u32) -> Self {
        Self(place)
    }
}

/// Something that is to be true of what is under a property: that it compares so
/// with one of some values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fact {
    property: PropertyId,
    comparison: Comparison,
    any: Vec<Kept>,
}

impl Fact {
    /// That what is under `property` compares so with one of `values`; `None` where
    /// nothing has one of them.
    pub(super) fn new(
        property: PropertyId,
        comparison: Comparison,
        values: &[Value],
    ) -> Option<Self> {
        let any = values.iter().map(Kept::of).collect::<Option<_>>()?;
        Some(Self {
            property,
            comparison,
            any,
        })
    }

    /// What `test` asks; `None` when it is true of nothing.
    fn of(test: &Test, properties: &Numbers) -> Option<Self> {
        let (property, comparison, any) = test.wants()?;
        let property = PropertyId::new(properties.number(property)?);
        (!any.is_empty()).then(|| Self {
            property,
            comparison,
            any: any.to_vec(),
        })
    }

    fn all(tests: &[Test], properties: &Numbers) -> Option<Vec<Self>> {
        tests
            .iter()
            .map(|test| Self::of(test, properties))
            .collect()
    }

    /// The property.
    #[must_use]
    pub const fn property(&self) -> PropertyId {
        self.property
    }

    /// How what is there is to compare.
    #[must_use]
    pub const fn comparison(&self) -> Comparison {
        self.comparison
    }

    /// The values with one of which it is to.
    pub fn values(&self) -> impl Iterator<Item = Value> {
        self.any.iter().map(Kept::value)
    }

    /// With one of these.
    pub(crate) fn any(&self) -> &[Kept] {
        &self.any
    }

    /// Appends `property u16 | comparison u8 | count u32 value*`.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&self.property.get().to_le_bytes());
        self.comparison.encode(out);
        put_count(out, self.any.len())?;
        self.any.iter().try_for_each(|kept| kept.encode(out))
    }

    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let property = PropertyId::new(reader.read()?);
        let comparison = Comparison::decode(reader)?;
        let any = (0..reader.read::<u32>()?).map(|_| Kept::decode(reader));
        Ok(Self {
            property,
            comparison,
            any: any.collect::<Result<_, _>>()?,
        })
    }

    fn encode_all(facts: &[Self], out: &mut Vec<u8>) -> io::Result<()> {
        put_count(out, facts.len())?;
        facts.iter().try_for_each(|fact| fact.encode(out))
    }

    fn decode_all(reader: &mut Reader<'_>) -> Result<Vec<Self>, DecodeError> {
        let facts = (0..reader.read::<u32>()?).map(|_| Self::decode(reader));
        facts.collect()
    }
}

/// An edge to take, and where it is to lead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Way {
    /// The label of the edge.
    pub edge: EdgeLabel,
    /// Which way it goes.
    pub heading: Heading,
    /// The label of the vertex that it leads to.
    pub to: NodeLabel,
}

impl Way {
    fn of(leg: &Leg, [nodes, edges, _]: Names<'_>) -> Option<Self> {
        Some(Self {
            edge: EdgeLabel::new(edges.number(&leg.edge)?),
            heading: leg.heading,
            to: NodeLabel::new(nodes.number(&leg.to)?),
        })
    }

    fn encode(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.edge.id().to_le_bytes());
        self.heading.encode(out);
        out.extend_from_slice(&self.to.id().to_le_bytes());
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            edge: EdgeLabel::new(reader.read()?),
            heading: Heading::decode(reader)?,
            to: NodeLabel::new(reader.read()?),
        })
    }
}

/// Where edges are to lead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Lead {
    first: Way,
    then: Option<Way>,
    last: Vec<Fact>,
    /// All the vertices to which the first edge may lead, once that is known.
    near: Option<BTreeSet<GlobalVertexId>>,
}

impl Lead {
    fn of(trail: &Trail, names: Names<'_>) -> Option<Self> {
        let [_, _, properties] = names;
        let mut legs = trail.legs().iter().map(|leg| Way::of(leg, names));
        Some(Self {
            first: legs.next()??,
            then: match legs.next() {
                None => None,
                Some(way) => Some(way?),
            },
            last: Fact::all(trail.last(), properties)?,
            near: None,
        })
    }

    /// The edge that leaves the vertex the rule is of.
    pub(crate) const fn first(&self) -> Way {
        self.first
    }

    /// The one after it, if there is one.
    pub(crate) const fn then(&self) -> Option<Way> {
        self.then
    }

    /// The last of them.
    pub(crate) fn last_way(&self) -> Way {
        self.then.unwrap_or(self.first)
    }

    /// What is true of the vertex that the last leads to.
    pub(crate) fn last(&self) -> &[Fact] {
        &self.last
    }

    /// All the vertices to which the first may lead, if they are known.
    pub(crate) const fn near(&self) -> Option<&BTreeSet<GlobalVertexId>> {
        self.near.as_ref()
    }

    /// Appends `first | (0 | 1 then) | facts | (0 | 1 count u32 u64(vertex)*)`.
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        self.first.encode(out);
        out.push(u8::from(self.then.is_some()));
        if let Some(then) = self.then {
            then.encode(out);
        }
        Fact::encode_all(&self.last, out)?;
        out.push(u8::from(self.near.is_some()));
        if let Some(near) = &self.near {
            put_count(out, near.len())?;
            out.extend(
                near.iter()
                    .flat_map(|vertex| vertex.to_bits().to_le_bytes()),
            );
        }
        Ok(())
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            first: Way::decode(reader)?,
            then: there(reader, Way::decode)?,
            last: Fact::decode_all(reader)?,
            near: there(reader, |reader| {
                let near = (0..reader.read::<u32>()?).map(|_| {
                    let vertex = GlobalVertexId::from_bits(reader.read()?);
                    vertex.ok_or(DecodeError::Invalid)
                });
                near.collect()
            })?,
        })
    }
}

/// What `read` reads, if it is said that it is there.
fn there<T>(
    reader: &mut Reader<'_>,
    read: impl FnOnce(&mut Reader<'_>) -> Result<T, DecodeError>,
) -> Result<Option<T>, DecodeError> {
    match reader.read::<u8>()? {
        0 => Ok(None),
        1 => read(reader).map(Some),
        other => Err(DecodeError::Tag(other)),
    }
}

/// What has to be so of the vertex at an end of an edge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Holder {
    /// A label that it carries.
    pub label: NodeLabel,
    /// What is true of it besides.
    pub facts: Vec<Fact>,
}

impl Holder {
    fn of(end: &Tip, [nodes, _, properties]: Names<'_>) -> Option<Self> {
        Some(Self {
            label: NodeLabel::new(nodes.number(&end.label)?),
            facts: Fact::all(&end.tests, properties)?,
        })
    }

    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&self.label.id().to_le_bytes());
        Fact::encode_all(&self.facts, out)
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            label: NodeLabel::new(reader.read()?),
            facts: Fact::decode_all(reader)?,
        })
    }
}

/// What has to be so of a vertex or an edge for some permits to be of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Rule {
    own: Vec<Fact>,
    lead: Option<Lead>,
    /// Of the vertex that an edge leaves, and of the one that it enters.
    ends: [Option<Holder>; 2],
}

impl Rule {
    /// What `condition` says by `names`; `None` when it is so of nothing: it
    /// asks for a name that nothing goes by, or for whoever asks when nobody
    /// says who they are.
    pub(super) fn of(condition: &Proviso, names: Names<'_>) -> Option<Self> {
        let [_, _, properties] = names;
        let end = |end: &Option<Tip>| {
            let holder = end.as_ref().map(|end| Holder::of(end, names));
            holder.map_or(Some(None), |holder| holder.map(Some))
        };
        let [from, to] = condition.ends();
        Some(Self {
            ends: [end(from)?, end(to)?],
            own: Fact::all(condition.own(), properties)?,
            lead: match condition.trail() {
                None => None,
                Some(trail) => Some(Lead::of(trail, names)?),
            },
        })
    }

    /// What is true of itself.
    pub(crate) fn own(&self) -> &[Fact] {
        &self.own
    }

    /// Where its edges are to lead.
    pub(crate) const fn lead(&self) -> Option<&Lead> {
        self.lead.as_ref()
    }

    /// What is so of the vertices that it, an edge, leaves and enters.
    pub(crate) const fn ends(&self) -> &[Option<Holder>; 2] {
        &self.ends
    }

    /// It, where all the vertices to which the first edge may lead are `near`.
    fn approached(mut self, near: BTreeSet<GlobalVertexId>) -> Self {
        if let Some(lead) = &mut self.lead {
            lead.near = Some(near);
        }
        self
    }

    /// Appends `facts | (0 | 1 lead) | (0 | 1 holder) (0 | 1 holder)`.
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        Fact::encode_all(&self.own, out)?;
        out.push(u8::from(self.lead.is_some()));
        self.lead.iter().try_for_each(|lead| lead.encode(out))?;
        for end in &self.ends {
            out.push(u8::from(end.is_some()));
            end.iter().try_for_each(|end| end.encode(out))?;
        }
        Ok(())
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            own: Fact::decode_all(reader)?,
            lead: there(reader, Lead::decode)?,
            ends: [
                there(reader, Holder::decode)?,
                there(reader, Holder::decode)?,
            ],
        })
    }
}

/// All the rules that someone's permits go by, and where the graph has the
/// properties that these read: they are of the graph as it is, whatever is
/// hidden from whom.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Rules {
    each: Vec<Rule>,
    layouts: Layouts,
}

impl Rules {
    /// The place of `rule`, which is there from now on.
    pub(super) fn place(&mut self, rule: Rule) -> Option<RuleId> {
        let there = self.each.iter().position(|one| *one == rule);
        let place = there.unwrap_or(self.each.len());
        if there.is_none() {
            self.each.push(rule);
        }
        u32::try_from(place).ok().map(RuleId)
    }

    /// These, by a catalog that has `layouts`.
    pub(super) fn with(self, layouts: impl FnOnce() -> Layouts) -> Self {
        if self.each.is_empty() {
            return self;
        }
        let layouts = layouts();
        Self { layouts, ..self }
    }

    /// Each, and its place.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (RuleId, &Rule)> {
        (0..).map(RuleId).zip(&self.each)
    }

    /// The one at `place`.
    pub(crate) fn get(&self, place: RuleId) -> Option<&Rule> {
        self.each.get(usize::try_from(place.0).ok()?)
    }

    /// These, where all the vertices to which the first edge of a rule may
    /// lead are those that go with it in `near`.
    pub(crate) fn approached(
        &self,
        near: impl IntoIterator<Item = (RuleId, BTreeSet<GlobalVertexId>)>,
    ) -> Self {
        let mut rules = self.clone();
        for (id, vertices) in near {
            let place = usize::try_from(id.0).ok();
            if let Some(rule) = place.and_then(|place| rules.each.get_mut(place)) {
                *rule = rule.clone().approached(vertices);
            }
        }
        rules
    }

    /// Where the graph has properties, for whoever is to read them.
    pub(crate) fn laid(&self) -> Layouts {
        self.layouts.clone()
    }

    /// Appends `count u32 | rule*`, and `layouts | mark` where there are any.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_count(out, self.each.len())?;
        self.each.iter().try_for_each(|rule| rule.encode(out))?;
        if self.each.is_empty() {
            return Ok(());
        }
        self.layouts.encode_marked(out)
    }

    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let each = (0..reader.read::<u32>()?).map(|_| Rule::decode(reader));
        let each: Vec<_> = each.collect::<Result<_, _>>()?;
        if each.is_empty() {
            return Ok(Self::default());
        }
        let layouts = Layouts::decode_marked(reader)?;
        Ok(Self { each, layouts })
    }
}

#[cfg(test)]
mod tests {
    use leaph_gql::Value;
    use oleaph_codec::Reader;

    use super::super::condition::{Comparison, Proviso, Test, Tip};
    use super::Rule;
    use crate::catalog::name::Name;
    use crate::catalog::numbers::{Kind, Numbers};

    fn name(text: &str) -> Name {
        Name::new(text).unwrap()
    }

    #[test]
    fn what_is_so_of_the_ends_of_an_edge_comes_back_as_it_was() {
        let learned = |kind, names: &[&str]| {
            let mut numbers = Numbers::new(kind);
            for one in names {
                let _is_new = numbers.learn(&name(one)).unwrap();
            }
            numbers
        };
        let nodes = learned(Kind::NodeLabel, &["a", "b"]);
        let edges = learned(Kind::EdgeLabel, &[]);
        let properties = learned(Kind::Property, &["x"]);
        let test = || Test::new(name("x"), Comparison::Less, &Value::Int64(3)).unwrap();
        let tip = |label, tests| Tip {
            label: name(label),
            tests,
        };
        let ends = [Some(tip("a", Vec::new())), Some(tip("b", vec![test()]))];
        let condition = Proviso::between(vec![test()], ends).unwrap();
        let rule = Rule::of(&condition, [&nodes, &edges, &properties]).unwrap();
        let mut bytes = Vec::new();
        rule.encode(&mut bytes).unwrap();
        let mut reader = Reader::new(&bytes);
        assert_eq!(Rule::decode(&mut reader), Ok(rule));
        assert_eq!(reader.finish(), Ok(()));
    }
}
