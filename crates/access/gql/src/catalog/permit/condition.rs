//! What has to be so of a vertex or an edge for a permit to be of it.

use std::borrow::Cow;

use leaph_gql::Value;
use leaph_gql::ast::CmpOp;
use oleaph_codec::{DecodeError, Reader, put_bytes, put_count};

use crate::catalog::Named;
use crate::catalog::name::Name;

/// The most edges that a [`Trail`] takes.
const LONGEST: usize = 2;

/// How something compares with a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[expect(clippy::exhaustive_enums, reason = "there is no other")]
pub enum Comparison {
    /// `=`.
    Equal,
    /// `<>`.
    Unequal,
    /// `<`.
    Less,
    /// `<=`.
    AtMost,
    /// `>`.
    More,
    /// `>=`.
    AtLeast,
}

impl Comparison {
    const ALL: [Self; 6] = [
        Self::Equal,
        Self::Unequal,
        Self::Less,
        Self::AtMost,
        Self::More,
        Self::AtLeast,
    ];

    /// What is so where this is not, of what can be compared.
    pub(crate) const fn opposite(self) -> Self {
        match self {
            Self::Equal => Self::Unequal,
            Self::Unequal => Self::Equal,
            Self::Less => Self::AtLeast,
            Self::AtMost => Self::More,
            Self::More => Self::AtMost,
            Self::AtLeast => Self::Less,
        }
    }

    /// The same of the two the other way round.
    pub(crate) const fn turned(self) -> Self {
        match self {
            Self::Equal => Self::Equal,
            Self::Unequal => Self::Unequal,
            Self::Less => Self::More,
            Self::AtMost => Self::AtLeast,
            Self::More => Self::Less,
            Self::AtLeast => Self::AtMost,
        }
    }

    /// The operator that says so.
    #[must_use]
    pub const fn op(self) -> CmpOp {
        match self {
            Self::Equal => CmpOp::Eq,
            Self::Unequal => CmpOp::Ne,
            Self::Less => CmpOp::Lt,
            Self::AtMost => CmpOp::Le,
            Self::More => CmpOp::Gt,
            Self::AtLeast => CmpOp::Ge,
        }
    }

    /// That operator, as both languages write it.
    #[must_use]
    pub const fn sign(self) -> &'static str {
        match self {
            Self::Equal => "=",
            Self::Unequal => "<>",
            Self::Less => "<",
            Self::AtMost => "<=",
            Self::More => ">",
            Self::AtLeast => ">=",
        }
    }

    const fn tag(self) -> u8 {
        match self {
            Self::Equal => 0,
            Self::Unequal => 1,
            Self::Less => 2,
            Self::AtMost => 3,
            Self::More => 4,
            Self::AtLeast => 5,
        }
    }

    pub(super) fn encode(self, out: &mut Vec<u8>) {
        out.push(self.tag());
    }

    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let tag = reader.read::<u8>()?;
        let mut all = Self::ALL.into_iter();
        all.find(|one| one.tag() == tag)
            .ok_or(DecodeError::Tag(tag))
    }
}

impl From<CmpOp> for Comparison {
    fn from(op: CmpOp) -> Self {
        match op {
            CmpOp::Eq => Self::Equal,
            CmpOp::Ne => Self::Unequal,
            CmpOp::Lt => Self::Less,
            CmpOp::Le => Self::AtMost,
            CmpOp::Gt => Self::More,
            CmpOp::Ge => Self::AtLeast,
        }
    }
}

/// A value as a graph keeps it, so that two that are written alike are one.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Kept(Vec<u8>);

impl Kept {
    /// `value`, unless it is of a kind that nothing keeps. An integer is as
    /// wide as it is written, whatever it was reckoned in.
    pub(crate) fn of(value: &Value) -> Option<Self> {
        let whole = value
            .as_i128()
            .and_then(|number| i64::try_from(number).ok());
        let whole = whole.map(Value::Int64);
        whole
            .as_ref()
            .unwrap_or(value)
            .to_binary_bytes()
            .ok()
            .map(Self)
    }

    /// The value.
    pub(crate) fn value(&self) -> Value {
        // It was one when it came to be.
        Value::from_binary_bytes(&self.0).unwrap_or(Value::Null)
    }

    pub(super) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        put_bytes(out, &self.0)
    }

    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let bytes = reader.bytes()?;
        match Value::from_binary_bytes(bytes) {
            Ok(_) => Ok(Self(bytes.to_vec())),
            Err(_) => Err(DecodeError::Invalid),
        }
    }
}

/// What a property is compared with.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum With {
    /// Whoever asks: with nothing until it is said who that is.
    Asker,
    /// These: it is enough that it compares so with one of them.
    Any(Vec<Kept>),
}

/// Something that is to be true of what is under a property. It is not where
/// there is nothing, nor what cannot be compared.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Test {
    property: Name,
    comparison: Comparison,
    with: With,
}

/// Why there is no such condition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unconditional {
    /// It asks nothing.
    #[error("a condition is to ask something")]
    Nothing,
    /// A value that nothing keeps.
    #[error("nothing has such a value under a property")]
    Unkept,
    /// No edge, or too many.
    #[error("EXISTS takes one or {LONGEST} edges, and is to say something of where they lead")]
    Length,
    /// What it is of has no label to know it by, or is a property of edges, or
    /// edges are to lead somewhere from an edge.
    #[error("such a permit cannot have this condition")]
    Misplaced,
}

impl Test {
    /// `tests` of properties that are called as `now` says; `None` when that says
    /// nothing of one.
    fn renamed(tests: &[Self], now: impl Fn(&Name) -> Option<Name>) -> Option<Vec<Self>> {
        let mut tests = tests.to_vec();
        for test in &mut tests {
            test.property = now(&test.property)?;
        }
        Some(tests)
    }

    /// That what is under `property` compares so with `value`.
    ///
    /// # Errors
    ///
    /// [`Unconditional::Unkept`].
    pub fn new(
        property: Name,
        comparison: Comparison,
        value: &Value,
    ) -> Result<Self, Unconditional> {
        Self::any(property, comparison, std::slice::from_ref(value))
    }

    /// That what is under `property` compares so with one of `values`.
    ///
    /// # Errors
    ///
    /// [`Unconditional::Unkept`].
    pub(crate) fn any(
        property: Name,
        comparison: Comparison,
        values: &[Value],
    ) -> Result<Self, Unconditional> {
        let kept = values.iter().map(Kept::of).collect::<Option<_>>();
        Ok(Self {
            property,
            comparison,
            with: With::Any(kept.ok_or(Unconditional::Unkept)?),
        })
    }

    /// That whoever asks is who `property` says, by the text of a principal or
    /// by its bytes.
    #[must_use]
    pub const fn asker(property: Name) -> Self {
        Self {
            property,
            comparison: Comparison::Equal,
            with: With::Asker,
        }
    }

    /// What it is true of.
    #[must_use]
    pub const fn property(&self) -> &Name {
        &self.property
    }

    /// How that is to compare.
    #[must_use]
    pub const fn comparison(&self) -> Comparison {
        self.comparison
    }

    /// The values with one of which it is to compare so; `None` for whoever
    /// asks.
    #[must_use]
    pub fn values(&self) -> Option<Vec<Value>> {
        match &self.with {
            With::Asker => None,
            With::Any(any) => Some(any.iter().map(Kept::value).collect()),
        }
    }

    /// What is under which property, how it is to compare, and with which;
    /// `None` when nobody asks who could be told.
    pub(super) fn wants(&self) -> Option<(&Name, Comparison, &[Kept])> {
        match &self.with {
            With::Asker => None,
            With::Any(any) => Some((&self.property, self.comparison, any)),
        }
    }

    fn asked_by(self, names: &[Kept]) -> Self {
        let with = match self.with {
            With::Asker => With::Any(names.to_vec()),
            with @ With::Any(_) => with,
        };
        Self { with, ..self }
    }

    /// Appends `property | comparison u8 | (0 | 1 count u32 value*)`.
    fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        self.property.encode(out)?;
        self.comparison.encode(out);
        match &self.with {
            With::Asker => out.push(0),
            With::Any(any) => {
                out.push(1);
                put_count(out, any.len())?;
                any.iter().try_for_each(|kept| kept.encode(out))?;
            }
        }
        Ok(())
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let property = Name::decode(reader)?;
        let comparison = Comparison::decode(reader)?;
        let with = match reader.read::<u8>()? {
            0 if comparison == Comparison::Equal => With::Asker,
            1 => {
                let any = (0..reader.read::<u32>()?).map(|_| Kept::decode(reader));
                With::Any(any.collect::<Result<_, _>>()?)
            }
            _ => return Err(DecodeError::Invalid),
        };
        Ok(Self {
            property,
            comparison,
            with,
        })
    }
}

/// Which way an edge is to go.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[expect(clippy::exhaustive_enums, reason = "there is no other")]
pub enum Heading {
    /// `-[]->`: on from the vertex before.
    Onward,
    /// `<-[]-`: back to it.
    Backward,
    /// `-[]-`: whichever.
    Either,
}

impl Heading {
    /// The same edge from its other end.
    pub(crate) const fn reversed(self) -> Self {
        match self {
            Self::Onward => Self::Backward,
            Self::Backward => Self::Onward,
            Self::Either => Self::Either,
        }
    }

    pub(super) fn encode(self, out: &mut Vec<u8>) {
        out.push(match self {
            Self::Onward => 0,
            Self::Backward => 1,
            Self::Either => 2,
        });
    }

    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            0 => Ok(Self::Onward),
            1 => Ok(Self::Backward),
            2 => Ok(Self::Either),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// An edge to take, and where it is to lead.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[expect(clippy::exhaustive_structs, reason = "that is all there is to it")]
pub struct Leg {
    /// The label of the edge.
    pub edge: Name,
    /// Which way it goes.
    pub heading: Heading,
    /// The label of the vertex that it leads to.
    pub to: Name,
}

/// Edges that are to lead from a vertex to another of which something is true.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Trail {
    legs: Vec<Leg>,
    last: Vec<Test>,
}

impl Trail {
    /// That `legs`, one after another, lead to a vertex for which each of
    /// `last` is true.
    ///
    /// # Errors
    ///
    /// [`Unconditional::Length`].
    pub fn new(legs: Vec<Leg>, last: Vec<Test>) -> Result<Self, Unconditional> {
        if (1..=LONGEST).contains(&legs.len()) && !last.is_empty() {
            Ok(Self { legs, last })
        } else {
            Err(Unconditional::Length)
        }
    }

    /// It along `legs`, as many as it has, where the properties of what they lead
    /// to are called as `now` says; `None` when that says nothing of one.
    pub(super) fn renamed(
        &self,
        legs: Vec<Leg>,
        now: impl Fn(&Name) -> Option<Name>,
    ) -> Option<Self> {
        let last = Test::renamed(&self.last, now)?;
        Some(Self { legs, last })
    }

    /// The edges.
    #[must_use]
    pub fn legs(&self) -> &[Leg] {
        &self.legs
    }

    /// What is true of where they lead.
    #[must_use]
    pub fn last(&self) -> &[Test] {
        &self.last
    }

    /// Appends `count u32 | (edge | heading u8 | to)* | tests`.
    fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        put_count(out, self.legs.len())?;
        for Leg { edge, heading, to } in &self.legs {
            edge.encode(out)?;
            heading.encode(out);
            to.encode(out)?;
        }
        encode_tests(&self.last, out)
    }

    /// Reads what [`Self::encode`] wrote, of so many legs.
    fn decode(count: u32, reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let legs = (0..count).map(|_| {
            Ok(Leg {
                edge: Name::decode(reader)?,
                heading: Heading::decode(reader)?,
                to: Name::decode(reader)?,
            })
        });
        let legs = legs.collect::<Result<_, DecodeError>>()?;
        Self::new(legs, decode_tests(reader)?).map_err(|_| DecodeError::Invalid)
    }
}

/// What has to be so of a vertex at an end of an edge.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[expect(clippy::exhaustive_structs, reason = "that is all there is to it")]
pub struct Tip {
    /// A label that it carries.
    pub label: Name,
    /// What is true of it besides, which may be nothing.
    pub tests: Vec<Test>,
}

impl Tip {
    /// It, where the label is called `label` and properties as `now` says; `None`
    /// when one says nothing.
    pub(super) fn renamed(&self, label: Name, now: impl Fn(&Name) -> Option<Name>) -> Option<Self> {
        let tests = Test::renamed(&self.tests, now)?;
        Some(Self { label, tests })
    }

    /// Appends `label | tests`.
    fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        self.label.encode(out)?;
        encode_tests(&self.tests, out)
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            label: Name::decode(reader)?,
            tests: decode_tests(reader)?,
        })
    }
}

/// What has to be so of a vertex or an edge: all of it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Proviso {
    own: Vec<Test>,
    trail: Option<Trail>,
    /// Of the vertex that an edge leaves, and of the one that it enters.
    ends: [Option<Tip>; 2],
}

impl Proviso {
    /// That each of `own` is true of it, and that `trail`, if there is one, is
    /// to be had from it.
    ///
    /// # Errors
    ///
    /// [`Unconditional::Nothing`].
    pub fn new(own: Vec<Test>, trail: Option<Trail>) -> Result<Self, Unconditional> {
        if own.is_empty() && trail.is_none() {
            Err(Unconditional::Nothing)
        } else {
            let ends = [None, None];
            Ok(Self { own, trail, ends })
        }
    }

    /// It, where its properties are called as `now` says, and with what `trail`
    /// makes of where its edges lead and `tip` of the vertices that it joins;
    /// `None` when one says nothing.
    pub(super) fn renamed(
        &self,
        now: impl Fn(&Name) -> Option<Name>,
        trail: impl Fn(&Trail) -> Option<Trail>,
        tip: impl Fn(&Tip) -> Option<Tip>,
    ) -> Option<Self> {
        let own = Test::renamed(&self.own, now)?;
        let trail = match &self.trail {
            Some(before) => Some(trail(before)?),
            None => None,
        };
        let mut ends = self.ends.clone();
        for end in ends.iter_mut().flatten() {
            *end = tip(end)?;
        }
        Some(Self { own, trail, ends })
    }

    /// That each of `own` is true of an edge, and that the vertices that it
    /// leaves and enters are as `ends` say.
    ///
    /// # Errors
    ///
    /// [`Unconditional::Nothing`].
    pub fn between(own: Vec<Test>, ends: [Option<Tip>; 2]) -> Result<Self, Unconditional> {
        if own.is_empty() && ends.iter().all(Option::is_none) {
            return Err(Unconditional::Nothing);
        }
        let trail = None;
        Ok(Self { own, trail, ends })
    }

    /// It, where each of `tests` is to be true of the same as well.
    pub(super) fn and(mut self, tests: &[Test]) -> Self {
        self.own.extend_from_slice(tests);
        self
    }

    /// What is to be so of the vertices that an edge leaves and enters.
    #[must_use]
    pub const fn ends(&self) -> &[Option<Tip>; 2] {
        &self.ends
    }

    /// Whether something is to be so of them.
    pub(super) fn is_of_ends(&self) -> bool {
        self.ends.iter().any(Option::is_some)
    }

    /// What is to be true of itself.
    #[must_use]
    pub fn own(&self) -> &[Test] {
        &self.own
    }

    /// Where its edges are to lead.
    #[must_use]
    pub const fn trail(&self) -> Option<&Trail> {
        self.trail.as_ref()
    }

    /// Each name in it.
    pub(super) fn named(&self) -> impl Iterator<Item = Named> {
        let last = self.trail.iter().flat_map(Trail::last);
        let legs = self.trail.iter().flat_map(|trail| &trail.legs);
        let ends = || self.ends.iter().flatten();
        let tests = self.own.iter().chain(last);
        let tests = tests.chain(ends().flat_map(|end| &end.tests));
        let passed = legs.flat_map(|leg| {
            let edge = Named::EdgeLabel(leg.edge.clone());
            [edge, Named::NodeLabel(leg.to.clone())]
        });
        tests
            .map(|test| Named::Property(test.property.clone()))
            .chain(passed)
            .chain(ends().map(|end| Named::NodeLabel(end.label.clone())))
    }

    /// Whether it is another for each who asks.
    fn asks_who(&self) -> bool {
        let last = self.trail.iter().flat_map(Trail::last);
        let ends = self.ends.iter().flatten().flat_map(|end| &end.tests);
        let mut tests = self.own.iter().chain(last).chain(ends);
        tests.any(|test| test.with == With::Asker)
    }

    /// It for the one who goes by `names`: `self` when that says nothing of it.
    pub(super) fn asked_by(&self, names: &[Kept]) -> Cow<'_, Self> {
        if !self.asks_who() {
            return Cow::Borrowed(self);
        }
        let asked = |tests: Vec<Test>| {
            let tests = tests.into_iter();
            tests.map(|test| test.asked_by(names)).collect()
        };
        let Self { own, trail, ends } = self.clone();
        Cow::Owned(Self {
            own: asked(own),
            trail: trail.map(|Trail { legs, last }| Trail {
                legs,
                last: asked(last),
            }),
            ends: ends.map(|end| {
                end.map(|Tip { label, tests }| Tip {
                    label,
                    tests: asked(tests),
                })
            }),
        })
    }

    /// Appends `tests | legs u32 (leg* tests)? | (0 | 1 end) (0 | 1 end)`, where
    /// `tests` is `count u32 | test*`.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        encode_tests(&self.own, out)?;
        match &self.trail {
            None => put_count(out, 0)?,
            Some(trail) => trail.encode(out)?,
        }
        for end in &self.ends {
            out.push(u8::from(end.is_some()));
            end.iter().try_for_each(|end| end.encode(out))?;
        }
        Ok(())
    }

    /// Reads what [`Self::encode`] wrote.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let own = decode_tests(reader)?;
        let trail = match reader.read::<u32>()? {
            0 => None,
            count => Some(Trail::decode(count, reader)?),
        };
        let mut end = || match reader.read::<u8>()? {
            0 => Ok(None),
            1 => Tip::decode(reader).map(Some),
            other => Err(DecodeError::Tag(other)),
        };
        let ends = [end()?, end()?];
        let proviso = match (trail, &ends) {
            (trail, [None, None]) => Self::new(own, trail),
            (None, _) => Self::between(own, ends),
            (Some(_), _) => Err(Unconditional::Misplaced),
        };
        proviso.map_err(|_| DecodeError::Invalid)
    }
}

pub(super) fn encode_tests(tests: &[Test], out: &mut Vec<u8>) -> std::io::Result<()> {
    put_count(out, tests.len())?;
    tests.iter().try_for_each(|test| test.encode(out))
}

pub(super) fn decode_tests(reader: &mut Reader<'_>) -> Result<Vec<Test>, DecodeError> {
    let tests = (0..reader.read::<u32>()?).map(|_| Test::decode(reader));
    tests.collect()
}

#[cfg(test)]
pub(super) mod tests {
    use std::borrow::Cow;

    use leaph_gql::Value;
    use leaph_gql::ast::CmpOp;
    use oleaph_codec::Reader;
    use proptest::collection::vec;
    use proptest::option;
    use proptest::prelude::*;

    use super::{Comparison, Heading, Kept, Leg, Named, Proviso, Test, Tip, Trail, Unconditional};
    use crate::catalog::name::Name;

    fn names() -> impl Strategy<Value = Name> {
        "[ab]{1,2}".prop_map(|text| Name::new(&text).unwrap())
    }

    fn tests() -> impl Strategy<Value = Test> {
        let comparison = proptest::sample::select(Comparison::ALL.to_vec());
        let compared = (names(), comparison, any::<i64>());
        prop_oneof![
            names().prop_map(Test::asker),
            compared
                .prop_map(|(of, how, with)| { Test::new(of, how, &Value::Int64(with)).unwrap() }),
        ]
    }

    fn trails() -> impl Strategy<Value = Trail> {
        let ways = prop_oneof![
            Just(Heading::Onward),
            Just(Heading::Backward),
            Just(Heading::Either),
        ];
        let leg = (names(), ways, names());
        let leg = leg.prop_map(|(edge, heading, to)| Leg { edge, heading, to });
        let trail = (vec(leg, 1..=2), vec(tests(), 1..3));
        trail.prop_map(|(legs, last)| Trail::new(legs, last).unwrap())
    }

    pub(in crate::catalog::permit) fn conditions() -> impl Strategy<Value = Proviso> {
        let alone = (vec(tests(), 1..3), Just(None));
        let led = (vec(tests(), 0..3), trails().prop_map(Some));
        let both = prop_oneof![alone, led];
        let both = both.prop_map(|(own, trail)| Proviso::new(own, trail).unwrap());
        let end = || (names(), vec(tests(), 0..2)).prop_map(|(label, tests)| Tip { label, tests });
        let ends = (vec(tests(), 0..2), option::of(end()), option::of(end()));
        let ends = ends.prop_filter_map("of nothing", |(own, from, to)| {
            Proviso::between(own, [from, to]).ok()
        });
        prop_oneof![both, ends]
    }

    #[test]
    fn a_comparison_is_the_operator_it_is_of() {
        let ops = [
            CmpOp::Eq,
            CmpOp::Ne,
            CmpOp::Lt,
            CmpOp::Le,
            CmpOp::Gt,
            CmpOp::Ge,
        ];
        assert_eq!(ops.map(Comparison::from), Comparison::ALL);
        assert_eq!(Comparison::ALL.map(Comparison::op), ops);
        let signs = ["=", "<>", "<", "<=", ">", ">="];
        assert_eq!(Comparison::ALL.map(Comparison::sign), signs);
    }

    #[test]
    fn a_test_tells_with_which_values() {
        let name = || Name::new("a").unwrap();
        assert_eq!(Test::asker(name()).values(), None);
        let two = [1, 2].map(Value::Int64);
        let any = Test::any(name(), Comparison::Equal, &two).unwrap();
        assert_eq!(any.values(), Some(two.to_vec()));
    }

    #[test]
    fn a_condition_asks_something() {
        assert_eq!(Proviso::new(Vec::new(), None), Err(Unconditional::Nothing));
        let name = |text| Name::new(text).unwrap();
        let test = || Test::asker(name("a"));
        let leg = || Leg {
            edge: name("e"),
            heading: Heading::Onward,
            to: name("b"),
        };
        let trail = |legs, tests| Trail::new(vec![leg(); legs], vec![test(); tests]).is_ok();
        let fit = [(0, 1), (1, 0), (1, 1), (2, 1), (3, 1)].map(|(legs, tests)| trail(legs, tests));
        assert_eq!(fit, [false, false, true, true, false]);
    }

    #[test]
    fn every_name_in_a_condition_is_told() {
        let name = |text| Name::new(text).unwrap();
        let test = |property| Test::asker(name(property));
        let told = |when: Proviso| when.named().collect::<Vec<_>>();
        let leg = Leg {
            edge: name("e"),
            heading: Heading::Onward,
            to: name("n"),
        };
        let trail = Trail::new(vec![leg], vec![test("far")]).unwrap();
        let along = [
            Named::Property(name("near")),
            Named::Property(name("far")),
            Named::EdgeLabel(name("e")),
            Named::NodeLabel(name("n")),
        ];
        let led = Proviso::new(vec![test("near")], Some(trail)).unwrap();
        assert_eq!(told(led), along);

        let tip = Tip {
            label: name("n"),
            tests: vec![test("far")],
        };
        let of_edge = [
            Named::Property(name("near")),
            Named::Property(name("far")),
            Named::NodeLabel(name("n")),
        ];
        let between = Proviso::between(vec![test("near")], [None, Some(tip)]).unwrap();
        assert_eq!(told(between), of_edge);
    }

    #[test]
    fn a_condition_of_an_edge_leads_nowhere_else() {
        let test = Test::asker(Name::new("a").unwrap());
        let name = |text| Name::new(text).unwrap();
        let leg = Leg {
            edge: name("e"),
            heading: Heading::Onward,
            to: name("b"),
        };
        let trail = Trail::new(vec![leg], vec![test.clone()]).unwrap();
        let tip = Tip {
            label: name("b"),
            tests: vec![test.clone()],
        };
        let is_read = |led, ends| {
            let when = Proviso {
                own: vec![test.clone()],
                trail: led,
                ends,
            };
            let mut bytes = Vec::new();
            when.encode(&mut bytes).unwrap();
            Proviso::decode(&mut Reader::new(&bytes)) == Ok(when)
        };
        assert!(is_read(Some(trail.clone()), [None, None]));
        assert!(is_read(None, [None, Some(tip.clone())]));
        assert!(!is_read(Some(trail), [None, Some(tip)]));
    }

    #[test]
    fn whoever_asks_is_compared_by_equality_alone() {
        let with_asker = |comparison| {
            let property = Name::new("a").unwrap();
            let mut bytes = Vec::new();
            let test = Test {
                comparison,
                ..Test::asker(property)
            };
            test.encode(&mut bytes).unwrap();
            Test::decode(&mut Reader::new(&bytes)).is_ok()
        };
        let fit = Comparison::ALL.map(with_asker);
        assert_eq!(fit, [true, false, false, false, false, false]);
    }

    #[test]
    fn a_condition_is_another_only_where_it_depends_on_who_asks() {
        let name = |text| Name::new(text).unwrap();
        let ada = [Kept::of(&Value::Text("ada".to_owned())).unwrap()];
        let is_another = |test| {
            let when = Proviso::new(vec![test], None).unwrap();
            matches!(when.asked_by(&ada), Cow::Owned(_))
        };
        assert!(is_another(Test::asker(name("a"))));
        let one = Test::new(name("a"), Comparison::Equal, &Value::Int64(1));
        assert!(!is_another(one.unwrap()));
    }

    #[test]
    fn a_heading_is_reversed_from_the_other_end() {
        let all = [Heading::Onward, Heading::Backward, Heading::Either];
        let back = [Heading::Backward, Heading::Onward, Heading::Either];
        assert_eq!(all.map(Heading::reversed), back);
    }
}
