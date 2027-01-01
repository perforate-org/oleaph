//! What someone is allowed, by name.

mod by_label;
pub(crate) mod condition;
pub(crate) mod criterion;
pub(crate) mod recalled;
pub(crate) mod rule;
pub(in crate::catalog) mod seen;
pub(crate) mod sub_graph;
pub(crate) mod visible;
pub(crate) mod writable;
pub(crate) mod written;

use std::borrow::Cow;
use std::collections::BTreeSet;

use leaph_gql::Value;
use oleaph_codec::{DecodeError, Reader, put_count};

use self::condition::{Kept, Proviso, Test, Unconditional};
use self::recalled::Recall;
use super::Named;
use super::name::Name;

/// What is added to the byte that says a right, where there is a condition.
const WHEN: u8 = 16;

/// What a permit is of.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[expect(clippy::exhaustive_enums, reason = "a graph has nothing else")]
pub enum Selected {
    /// Every vertex, whatever its labels.
    AllNodes,
    /// The vertices that carry a label.
    Nodes(Name),
    /// Every edge.
    AllEdges,
    /// The edges that carry a label.
    Edges(Name),
}

/// Which properties a permit is of.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[expect(clippy::exhaustive_enums, reason = "there is no third")]
pub enum Extent {
    /// All of them, those to come among them.
    All,
    /// This one.
    Property(Name),
}

/// What a permit lets one do.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Right {
    /// See that it is there.
    See,
    /// Read what it has for properties, where one sees that it is there.
    Read(Extent),
    /// Have there be one that has no other properties than these, or give a
    /// vertex that is there the label.
    Create(Extent),
    /// Write these of its properties.
    Update(Extent),
    /// Have it be gone, or take the label off it.
    Delete,
    /// See that it is there, and read these of its properties: one permit, so
    /// that nobody is left with half of it.
    Select(Extent),
}

/// What a right is that is of so much.
type Extended = fn(Extent) -> Right;

impl Right {
    /// How much it is to do that to, and what makes it of that; `None` when it
    /// is of all there is.
    const fn extent(&self) -> Option<(Extended, &Extent)> {
        match self {
            Self::See | Self::Delete => None,
            Self::Read(extent) => Some((Self::Read, extent)),
            Self::Create(extent) => Some((Self::Create, extent)),
            Self::Update(extent) => Some((Self::Update, extent)),
            Self::Select(extent) => Some((Self::Select, extent)),
        }
    }

    /// Appends `u8 (name)?`, the byte greater by `more`.
    fn encode(&self, more: u8, out: &mut Vec<u8>) -> std::io::Result<()> {
        let (tag, one): (u8, _) = match self {
            Self::See => (0, None),
            Self::Read(Extent::All) => (1, None),
            Self::Read(Extent::Property(name)) => (2, Some(name)),
            Self::Create(Extent::All) => (3, None),
            Self::Create(Extent::Property(name)) => (4, Some(name)),
            Self::Update(Extent::All) => (5, None),
            Self::Update(Extent::Property(name)) => (6, Some(name)),
            Self::Delete => (7, None),
            Self::Select(Extent::All) => (8, None),
            Self::Select(Extent::Property(name)) => (9, Some(name)),
        };
        match one {
            None => out.push(tag.saturating_add(more)),
            Some(name) => put(out, tag.saturating_add(more), name)?,
        }
        Ok(())
    }

    /// What `tag`, which says nothing of a condition, and what is ahead in
    /// `reader` say.
    fn decode(tag: u8, reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut one = || Name::decode(reader).map(Extent::Property);
        Ok(match tag {
            0 => Self::See,
            1 => Self::Read(Extent::All),
            2 => Self::Read(one()?),
            3 => Self::Create(Extent::All),
            4 => Self::Create(one()?),
            5 => Self::Update(Extent::All),
            6 => Self::Update(one()?),
            7 => Self::Delete,
            8 => Self::Select(Extent::All),
            9 => Self::Select(one()?),
            other => return Err(DecodeError::Tag(other)),
        })
    }

    /// Whether `other` is some of it: to select is to see and to read, and all
    /// properties are each of them.
    fn covers(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Select(Extent::All) | Self::See, Self::See) | (Self::Delete, Self::Delete) => {
                true
            }
            (Self::Select(all), Self::Select(some) | Self::Read(some))
            | (Self::Read(all), Self::Read(some))
            | (Self::Create(all), Self::Create(some))
            | (Self::Update(all), Self::Update(some)) => *all == Extent::All || all == some,
            (
                Self::See
                | Self::Read(_)
                | Self::Create(_)
                | Self::Update(_)
                | Self::Delete
                | Self::Select(_),
                _,
            ) => false,
        }
    }
}

/// One thing that someone may do.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Permit {
    of: Selected,
    right: Right,
    /// Of which of them; of all without one.
    when: Option<Proviso>,
}

impl Permit {
    /// To do as `right` says with what is selected by `of`.
    #[must_use]
    pub const fn new(of: Selected, right: Right) -> Self {
        let when = None;
        Self { of, right, when }
    }

    /// It, of nothing but that for which `condition` is true. Another permit
    /// may allow the same of what it is not true for.
    ///
    /// # Errors
    ///
    /// [`Unconditional::Misplaced`], for what is not of one label alone, for
    /// some of the properties of edges, where edges are to lead on from an edge,
    /// and where the ends of an edge are to be something for it to be seen.
    pub fn when(self, condition: Proviso) -> Result<Self, Unconditional> {
        let is_apt = match (&self.of, &self.right) {
            (Selected::Nodes(_), _) => !condition.is_of_ends(),
            (Selected::Edges(_), Right::See | Right::Select(Extent::All)) => {
                condition.trail().is_none() && !condition.is_of_ends()
            }
            (Selected::Edges(_), Right::Create(_) | Right::Update(_) | Right::Delete) => {
                condition.trail().is_none()
            }
            (Selected::Edges(_), Right::Read(_) | Right::Select(Extent::Property(_)))
            | (Selected::AllNodes | Selected::AllEdges, _) => false,
        };
        if !is_apt {
            return Err(Unconditional::Misplaced);
        }
        let when = Some(condition);
        Ok(Self { when, ..self })
    }

    /// What it is of.
    #[must_use]
    pub const fn of(&self) -> &Selected {
        &self.of
    }

    /// What it lets one do.
    #[must_use]
    pub const fn right(&self) -> &Right {
        &self.right
    }

    /// What has to be so of that.
    #[must_use]
    pub const fn condition(&self) -> Option<&Proviso> {
        self.when.as_ref()
    }

    /// It of no more than `of`, some of what it is of, and only where each of
    /// `tests` is true of that.
    fn narrowed(&self, of: &Selected, tests: &[Test]) -> Vec<Self> {
        let with = |right: &Right| Self {
            of: of.clone(),
            right: right.clone(),
            when: self.when.clone(),
        };
        if tests.is_empty() {
            return vec![with(&self.right)];
        }
        let when = self.when.clone().map_or_else(
            || Proviso::new(tests.to_vec(), None).ok(),
            |when| Some(when.and(tests)),
        );
        let tested = |right: &Right| {
            let when = when.clone()?;
            Self::new(of.clone(), right.clone()).when(when).ok()
        };
        // What is read of an edge has no condition of its own: whether the edge
        // is seen has.
        match &self.right {
            Right::Read(_) if matches!(of, Selected::Edges(_)) => vec![with(&self.right)],
            Right::Select(extent @ Extent::Property(_)) if matches!(of, Selected::Edges(_)) => {
                let read = with(&Right::Read(extent.clone()));
                tested(&Right::See).into_iter().chain([read]).collect()
            }
            right @ (Right::See
            | Right::Read(_)
            | Right::Create(_)
            | Right::Update(_)
            | Right::Delete
            | Right::Select(_)) => tested(right).into_iter().collect(),
        }
    }

    /// Whether `other` is of the same, some of its right, and on its condition,
    /// if that has one.
    fn covers(&self, other: &Self) -> bool {
        self.of == other.of
            && self.right.covers(&other.right)
            && (self.when.is_none() || self.when == other.when)
    }

    /// Whether whoever has it may write by `named`, be it that nothing goes by
    /// that yet.
    fn names(&self, named: &Named) -> bool {
        let extent = match &self.right {
            Right::Create(extent) | Right::Update(extent) => extent,
            Right::See | Right::Read(_) | Right::Delete | Right::Select(_) => return false,
        };
        match named {
            Named::Property(name) => match extent {
                Extent::All => true,
                Extent::Property(property) => property == name,
            },
            Named::NodeLabel(name) => match &self.of {
                Selected::AllNodes => true,
                Selected::Nodes(label) => label == name,
                Selected::AllEdges | Selected::Edges(_) => false,
            },
            Named::EdgeLabel(name) => match &self.of {
                Selected::AllEdges => true,
                Selected::Edges(label) => label == name,
                Selected::AllNodes | Selected::Nodes(_) => false,
            },
        }
    }

    /// Each name in it.
    fn named(&self) -> impl Iterator<Item = Named> {
        let label = match &self.of {
            Selected::AllNodes | Selected::AllEdges => None,
            Selected::Nodes(label) => Some(Named::NodeLabel(label.clone())),
            Selected::Edges(label) => Some(Named::EdgeLabel(label.clone())),
        };
        let property = match &self.right {
            Right::Read(Extent::Property(property))
            | Right::Create(Extent::Property(property))
            | Right::Update(Extent::Property(property))
            | Right::Select(Extent::Property(property)) => Some(Named::Property(property.clone())),
            Right::Read(Extent::All)
            | Right::Create(Extent::All)
            | Right::Update(Extent::All)
            | Right::Select(Extent::All)
            | Right::See
            | Right::Delete => None,
        };
        let when = self.when.iter().flat_map(Proviso::named);
        label.into_iter().chain(property).chain(when)
    }

    /// It for the one who goes by `names`.
    fn asked_by(&self, names: &[Kept]) -> Cow<'_, Self> {
        match self.when.as_ref().map(|when| when.asked_by(names)) {
            None | Some(Cow::Borrowed(_)) => Cow::Borrowed(self),
            Some(Cow::Owned(when)) => Cow::Owned(Self {
                of: self.of.clone(),
                right: self.right.clone(),
                when: Some(when),
            }),
        }
    }
}

/// All that someone may do: nothing, until they are permitted to. A permit
/// only ever adds to what others allow.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Allowed(BTreeSet<Permit>);

impl Allowed {
    /// Adds `permit`, and whether it was not there.
    pub fn allow(&mut self, permit: Permit) -> bool {
        self.0.insert(permit)
    }

    /// Takes `permit` back, and whether it was there. What others allow
    /// stays.
    pub fn withdraw(&mut self, permit: &Permit) -> bool {
        self.0.remove(permit)
    }

    /// Takes back what `permit` covers, if anything: of the same, some of its
    /// right, on whichever condition where `permit` has none.
    pub fn clear(&mut self, permit: &Permit) {
        self.0.retain(|held| !permit.covers(held));
    }

    /// Whether nothing is allowed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The permits, in one order.
    pub fn iter(&self) -> impl Iterator<Item = &Permit> {
        self.0.iter()
    }

    /// What it is once something is called otherwise, as `recall` says: it goes
    /// with what it is of.
    #[must_use]
    pub fn recalled(&self, recall: &Recall) -> Self {
        recall.all(self)
    }

    /// To see and read all there is, and change nothing.
    #[must_use]
    pub fn to_read() -> Self {
        let all = [Selected::AllNodes, Selected::AllEdges].into_iter();
        let rights = |of: Selected| {
            let rights = [Right::See, Right::Read(Extent::All)];
            rights.map(|right| Permit::new(of.clone(), right))
        };
        all.flat_map(rights).collect()
    }

    /// Whether it lets change anything.
    #[must_use]
    pub fn may_write(&self) -> bool {
        self.iter().any(|permit| match permit.right() {
            Right::See | Right::Read(_) | Right::Select(_) => false,
            Right::Create(_) | Right::Update(_) | Right::Delete => true,
        })
    }

    /// Whether it lets create or update something by the name of `named`, which
    /// nothing may go by yet.
    #[must_use]
    pub fn names(&self, named: &Named) -> bool {
        self.iter().any(|permit| permit.names(named))
    }

    /// Each name in it, as often as there is one: where a catalog has nothing
    /// by it, one that is newer may let see more.
    pub(super) fn named(&self) -> impl Iterator<Item = Named> {
        self.iter().flat_map(Permit::named)
    }

    /// What it is where the one who asks may be called by any of `names`. What
    /// is allowed to whoever a property says is allowed to nobody before.
    #[must_use]
    pub fn asked_by(&self, names: &[Value]) -> Cow<'_, Self> {
        let names: Vec<_> = names.iter().filter_map(Kept::of).collect();
        let asked: Vec<_> = self
            .0
            .iter()
            .map(|permit| permit.asked_by(&names))
            .collect();
        if asked
            .iter()
            .all(|permit| matches!(permit, Cow::Borrowed(_)))
        {
            return Cow::Borrowed(self);
        }
        Cow::Owned(asked.into_iter().map(Cow::into_owned).collect())
    }

    /// Appends `count u32 | (of u8 (name)? | right u8 (name)? | condition?)*`,
    /// the permits ascending. That there is a condition, `right` says.
    ///
    /// # Errors
    ///
    /// When there are more than a length can say.
    pub fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        put_count(out, self.0.len())?;
        for Permit { of, right, when } in &self.0 {
            match of {
                Selected::AllNodes => out.push(0),
                Selected::Nodes(name) => put(out, 1, name)?,
                Selected::AllEdges => out.push(2),
                Selected::Edges(name) => put(out, 3, name)?,
            }
            right.encode(if when.is_some() { WHEN } else { 0 }, out)?;
            when.iter().try_for_each(|when| when.encode(out))?;
        }
        Ok(())
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    ///
    /// # Errors
    ///
    /// [`DecodeError`] when it is no such thing, or in another order.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut allowed = BTreeSet::new();
        for _ in 0..reader.read::<u32>()? {
            let of = match reader.read::<u8>()? {
                0 => Selected::AllNodes,
                1 => Selected::Nodes(Name::decode(reader)?),
                2 => Selected::AllEdges,
                3 => Selected::Edges(Name::decode(reader)?),
                other => return Err(DecodeError::Tag(other)),
            };
            let tag = reader.read::<u8>()?;
            let mut permit = Permit::new(of, Right::decode(tag & !WHEN, reader)?);
            if tag & WHEN != 0 {
                let when = Proviso::decode(reader)?;
                permit = permit.when(when).map_err(|_| DecodeError::Invalid)?;
            }
            if allowed.last().is_some_and(|last| *last >= permit) {
                return Err(DecodeError::Invalid);
            }
            let _new = allowed.insert(permit);
        }
        Ok(Self(allowed))
    }
}

impl Extend<Permit> for Allowed {
    fn extend<T: IntoIterator<Item = Permit>>(&mut self, iter: T) {
        self.0.extend(iter);
    }
}

impl FromIterator<Permit> for Allowed {
    fn from_iter<T: IntoIterator<Item = Permit>>(iter: T) -> Self {
        Self(iter.into_iter().collect())
    }
}

fn put(out: &mut Vec<u8>, tag: u8, name: &Name) -> std::io::Result<()> {
    out.push(tag);
    name.encode(out)
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader};
    use proptest::collection::vec;
    use proptest::prelude::*;

    use super::condition::tests::conditions;
    use super::condition::{Proviso, Test};
    use super::{Allowed, Extent, Permit, Right, Selected, Value};
    use crate::catalog::name::Name;
    use crate::catalog::{Catalog, Named};

    #[test]
    fn a_catalog_knows_what_has_each_of_its_names() {
        let name = |text| Name::new(text).unwrap();
        let to = |of, right| std::iter::once(Permit::new(of, right)).collect::<Allowed>();
        let node = || Selected::Nodes(name("N"));
        let edge = || Selected::Edges(name("N"));
        let age = Right::Read(Extent::Property(name("age")));
        let new = Catalog::default();
        assert!(new.knows(&Allowed::to_read()), "names nothing");
        assert!(!new.knows(&to(node(), Right::See)));
        assert!(!new.knows(&to(edge(), Right::See)));
        let labeled = new.learn([&Named::NodeLabel(name("N"))]).unwrap();
        assert!(labeled.knows(&to(node(), Right::See)));
        assert!(!labeled.knows(&to(edge(), Right::See)));
        assert!(!labeled.knows(&to(node(), age.clone())));
        let all = labeled.learn([&Named::Property(name("age"))]).unwrap();
        assert!(all.knows(&to(node(), age)));
    }

    fn names() -> impl Strategy<Value = Name> {
        "[ab]{1,2}".prop_map(|text| Name::new(&text).unwrap())
    }

    fn extents() -> impl Strategy<Value = Extent> {
        prop_oneof![Just(Extent::All), names().prop_map(Extent::Property)]
    }

    fn permits() -> impl Strategy<Value = Permit> {
        let of = prop_oneof![
            Just(Selected::AllNodes),
            names().prop_map(Selected::Nodes),
            Just(Selected::AllEdges),
            names().prop_map(Selected::Edges),
        ];
        let right = prop_oneof![
            Just(Right::See),
            extents().prop_map(Right::Read),
            extents().prop_map(Right::Create),
            extents().prop_map(Right::Update),
            Just(Right::Delete),
            extents().prop_map(Right::Select),
        ];
        let when = prop::option::of(conditions());
        (of, right, when).prop_map(|(of, right, when)| {
            let permit = Permit::new(of, right);
            let given = when.and_then(|when| permit.clone().when(when).ok());
            given.unwrap_or(permit)
        })
    }

    proptest! {
        #[test]
        fn what_is_allowed_comes_back_from_its_bytes(permits in vec(permits(), 0..8)) {
            let allowed: Allowed = permits.into_iter().collect();
            let mut bytes = Vec::new();
            allowed.encode(&mut bytes).unwrap();
            let mut reader = Reader::new(&bytes);
            prop_assert_eq!(Allowed::decode(&mut reader), Ok(allowed));
            prop_assert_eq!(reader.finish(), Ok(()));
        }

        #[test]
        fn any_bytes_are_permits_or_none(bytes in vec(0_u8..32, 0..48)) {
            let mut reader = Reader::new(&bytes);
            if let Ok(allowed) = Allowed::decode(&mut reader) {
                let mut again = Vec::new();
                allowed.encode(&mut again).unwrap();
                prop_assert!(bytes.starts_with(&again), "one way to write it");
            }
        }
    }

    #[test]
    fn a_permit_is_there_until_it_is_withdrawn() {
        let see = Permit::new(Selected::AllNodes, Right::See);
        let mut allowed = Allowed::default();
        assert!(allowed.is_empty());
        assert!(allowed.allow(see.clone()));
        assert!(!allowed.allow(see.clone()), "it is there");
        assert!(!allowed.is_empty());
        assert!(allowed.withdraw(&see));
        assert!(!allowed.withdraw(&see), "it is not");
        assert_eq!(allowed, Allowed::default());
        allowed.extend([see.clone(), see.clone()]);
        assert_eq!(allowed, Allowed::from_iter([see]));
    }

    #[test]
    fn what_a_right_covers_is_cleared_with_it() {
        let name = |text| Name::new(text).unwrap();
        let some = |text| Extent::Property(name(text));
        let all = || Extent::All;
        let rights = [
            Right::See,
            Right::Read(all()),
            Right::Read(some("a")),
            Right::Create(all()),
            Right::Create(some("a")),
            Right::Update(all()),
            Right::Update(some("a")),
            Right::Delete,
            Right::Select(all()),
            Right::Select(some("a")),
            Right::Select(some("b")),
        ];
        let of = || Selected::Nodes(name("a"));
        for (cleared, covered) in [
            (Right::See, vec![0]),
            (Right::Read(all()), vec![1, 2]),
            (Right::Create(all()), vec![3, 4]),
            (Right::Create(some("a")), vec![4]),
            (Right::Create(some("b")), vec![]),
            (Right::Update(all()), vec![5, 6]),
            (Right::Delete, vec![7]),
            (Right::Select(all()), vec![0, 1, 2, 8, 9, 10]),
            (Right::Select(some("a")), vec![2, 9]),
        ] {
            let held = rights.iter().map(|right| Permit::new(of(), right.clone()));
            let mut allowed: Allowed = held.collect();
            allowed.clear(&Permit::new(of(), cleared.clone()));
            let left = rights.iter().enumerate();
            let left = left.filter(|(place, _)| !covered.contains(place));
            let left = left.map(|(_, right)| Permit::new(of(), right.clone()));
            assert_eq!(allowed, left.collect(), "{cleared:?}");
        }
    }

    #[test]
    fn what_is_cleared_is_of_the_same_and_on_its_condition() {
        let name = |text| Name::new(text).unwrap();
        let of = |label| Permit::new(Selected::Nodes(name(label)), Right::Delete);
        let when = |property| {
            let mine = Proviso::new(vec![Test::asker(name(property))], None);
            of("a").when(mine.unwrap()).unwrap()
        };
        let held = || Allowed::from_iter([of("a"), when("a"), when("b"), of("b")]);
        let after = |permit| {
            let mut allowed = held();
            allowed.clear(&permit);
            allowed
        };
        assert_eq!(after(of("a")), Allowed::from_iter([of("b")]));
        let left = Allowed::from_iter([of("a"), when("b"), of("b")]);
        assert_eq!(after(when("a")), left);
    }

    #[test]
    fn who_may_write_may_do_so_by_what_their_permits_name() {
        let name = |text| Name::new(text).unwrap();
        let one = |text| Extent::Property(name(text));
        let [nodes, edges] = [Selected::Nodes(name("a")), Selected::Edges(name("a"))];
        let every = [
            Named::NodeLabel(name("a")),
            Named::NodeLabel(name("b")),
            Named::EdgeLabel(name("a")),
            Named::EdgeLabel(name("b")),
            Named::Property(name("a")),
            Named::Property(name("b")),
        ];
        let of = |of: &Selected, right| Allowed::from_iter([Permit::new(of.clone(), right)]);
        let all = || Extent::All;
        for (allowed, may_write, names) in [
            (Allowed::to_read(), false, vec![]),
            (of(&nodes, Right::Delete), true, vec![]),
            (of(&nodes, Right::Create(one("a"))), true, vec![0, 4]),
            (of(&edges, Right::Update(one("b"))), true, vec![2, 5]),
            (
                of(&Selected::AllNodes, Right::Update(all())),
                true,
                vec![0, 1, 4, 5],
            ),
            (
                of(&Selected::AllEdges, Right::Create(all())),
                true,
                vec![2, 3, 4, 5],
            ),
        ] {
            assert_eq!(allowed.may_write(), may_write, "{allowed:?}");
            let named = every.iter().enumerate();
            let named = named.filter(|(_, named)| allowed.names(named));
            let named: Vec<_> = named.map(|(place, _)| place).collect();
            assert_eq!(named, names, "{allowed:?}");
        }
        let read = Allowed::to_read();
        assert_eq!(read.iter().count(), 4);
        let is_all = |right| read.iter().filter(|held| *held.right() == right).count() == 2;
        assert!(is_all(Right::See) && is_all(Right::Read(all())));
    }

    #[test]
    fn a_condition_is_of_what_a_label_tells_apart() {
        let name = |text| Name::new(text).unwrap();
        let mine = || Proviso::new(vec![Test::asker(name("a"))], None).unwrap();
        let leads = {
            let leg = super::condition::Leg {
                edge: name("e"),
                heading: super::condition::Heading::Onward,
                to: name("b"),
            };
            let trail = super::condition::Trail::new(vec![leg], vec![Test::asker(name("a"))]);
            Proviso::new(Vec::new(), Some(trail.unwrap())).unwrap()
        };
        let read = || Right::Read(Extent::All);
        let [nodes, edges] = [Selected::Nodes(name("a")), Selected::Edges(name("a"))];
        for (of, right, fit) in [
            (nodes.clone(), Right::See, [true, true]),
            (nodes, read(), [true, true]),
            (edges.clone(), Right::See, [true, false]),
            (edges.clone(), read(), [false, false]),
            (edges.clone(), Right::Select(Extent::All), [true, false]),
            (
                edges,
                Right::Select(Extent::Property(name("a"))),
                [false, false],
            ),
            (Selected::AllNodes, Right::See, [false, false]),
            (Selected::AllEdges, Right::See, [false, false]),
        ] {
            let is_fit = |when| Permit::new(of.clone(), right.clone()).when(when).is_ok();
            assert_eq!([mine(), leads.clone()].map(is_fit), fit, "{of:?} {right:?}");
        }
    }

    #[test]
    fn whoever_asks_is_put_in_the_place_that_is_theirs() {
        let name = |text| Name::new(text).unwrap();
        let of = || Permit::new(Selected::Nodes(name("a")), Right::See);
        let mine = Proviso::new(vec![Test::asker(name("a"))], None).unwrap();
        let allowed = Allowed::from_iter([of().when(mine).unwrap()]);
        let asked = |by: &str| allowed.asked_by(&[Value::Text(by.into())]).into_owned();
        assert_ne!(asked("ann"), allowed);
        assert_ne!(asked("ann"), asked("bob"));
        let everyone = Allowed::from_iter([of()]);
        let same = everyone.asked_by(&[Value::Text("ann".into())]);
        assert!(matches!(same, std::borrow::Cow::Borrowed(_)));
    }

    #[test]
    fn the_same_permit_twice_is_none() {
        let twice = [2, 0, 0, 0, 0, 0, 0, 0];
        let decoded = Allowed::decode(&mut Reader::new(&twice));
        assert_eq!(decoded, Err(DecodeError::Invalid));
    }
}
