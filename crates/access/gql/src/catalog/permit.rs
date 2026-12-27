//! What someone is allowed, by name.

pub(crate) mod condition;
pub(crate) mod rule;
pub(crate) mod visible;

use std::borrow::Cow;
use std::collections::BTreeSet;

use leaph_gql::Value;
use oleaph_codec::{DecodeError, Reader, put_bytes, put_count};

use self::condition::{Kept, Proviso, Unconditional};
use super::name::Name;

/// What says to see, to read all and to read one property, of whatever is
/// selected; and the same where there is a condition.
const ALWAYS: [u8; 3] = [0, 1, 2];
const WHEN: [u8; 3] = [3, 4, 5];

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
    /// the properties of edges, and where edges are to lead on from an edge.
    pub fn when(self, condition: Proviso) -> Result<Self, Unconditional> {
        let is_apt = match (&self.of, &self.right) {
            (Selected::Nodes(_), Right::See | Right::Read(_)) => true,
            (Selected::Edges(_), Right::See) => condition.trail().is_none(),
            (Selected::Edges(_), Right::Read(_)) | (Selected::AllNodes | Selected::AllEdges, _) => {
                false
            }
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

    /// Whether nothing is allowed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The permits, in one order.
    pub fn iter(&self) -> impl Iterator<Item = &Permit> {
        self.0.iter()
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
            let [see, all, one] = if when.is_some() { WHEN } else { ALWAYS };
            match right {
                Right::See => out.push(see),
                Right::Read(Extent::All) => out.push(all),
                Right::Read(Extent::Property(name)) => put(out, one, name)?,
            }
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
                1 => Selected::Nodes(name(reader)?),
                2 => Selected::AllEdges,
                3 => Selected::Edges(name(reader)?),
                other => return Err(DecodeError::Tag(other)),
            };
            let tag = reader.read::<u8>()?;
            let right = match tag {
                0 | 3 => Right::See,
                1 | 4 => Right::Read(Extent::All),
                2 | 5 => Right::Read(Extent::Property(name(reader)?)),
                other => return Err(DecodeError::Tag(other)),
            };
            let mut permit = Permit::new(of, right);
            if WHEN.contains(&tag) {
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
    put_name(out, name)
}

fn put_name(out: &mut Vec<u8>, name: &Name) -> std::io::Result<()> {
    put_bytes(out, name.as_str().as_bytes())
}

fn name(reader: &mut Reader<'_>) -> Result<Name, DecodeError> {
    let name = std::str::from_utf8(reader.bytes()?).map_err(|_| DecodeError::Invalid)?;
    Name::new(name).map_err(|_| DecodeError::Invalid)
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

    fn names() -> impl Strategy<Value = Name> {
        "[ab]{1,2}".prop_map(|text| Name::new(&text).unwrap())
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
            Just(Right::Read(Extent::All)),
            names().prop_map(|name| Right::Read(Extent::Property(name))),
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
        fn any_bytes_are_permits_or_none(bytes in vec(0_u8..6, 0..48)) {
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
            (edges, read(), [false, false]),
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
