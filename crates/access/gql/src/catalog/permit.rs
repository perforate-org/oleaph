//! What someone is allowed, by name.

use std::collections::BTreeSet;

use oleaph_codec::{DecodeError, Reader, put_bytes};

use super::name::Name;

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
}

impl Permit {
    /// To do as `right` says with what is selected by `of`.
    #[must_use]
    pub const fn new(of: Selected, right: Right) -> Self {
        Self { of, right }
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

    /// Appends `count u32 | (of u8 (name)? | right u8 (name)?)*`, the permits
    /// ascending.
    ///
    /// # Errors
    ///
    /// When there are more than a length can say.
    pub fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        let count = u32::try_from(self.0.len()).map_err(std::io::Error::other)?;
        out.extend_from_slice(&count.to_le_bytes());
        for Permit { of, right } in &self.0 {
            match of {
                Selected::AllNodes => out.push(0),
                Selected::Nodes(name) => put(out, 1, name)?,
                Selected::AllEdges => out.push(2),
                Selected::Edges(name) => put(out, 3, name)?,
            }
            match right {
                Right::See => out.push(0),
                Right::Read(Extent::All) => out.push(1),
                Right::Read(Extent::Property(name)) => put(out, 2, name)?,
            }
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
            let right = match reader.read::<u8>()? {
                0 => Right::See,
                1 => Right::Read(Extent::All),
                2 => Right::Read(Extent::Property(name(reader)?)),
                other => return Err(DecodeError::Tag(other)),
            };
            let permit = Permit { of, right };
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

    use super::{Allowed, Extent, Permit, Right, Selected};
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
        (of, right).prop_map(|(of, right)| Permit::new(of, right))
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
        fn any_bytes_are_permits_or_none(bytes in vec(0_u8..5, 0..48)) {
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
    fn the_same_permit_twice_is_none() {
        let twice = [2, 0, 0, 0, 0, 0, 0, 0];
        let decoded = Allowed::decode(&mut Reader::new(&twice));
        assert_eq!(decoded, Err(DecodeError::Invalid));
    }
}
