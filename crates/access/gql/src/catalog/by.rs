//! What an index goes by.

use oleaph_codec::{DecodeError, Reader};
use oleaph_data::{PropertyId, Record};

/// The most properties that an index goes by.
const MOST: usize = 32;

/// Which way round someone wants to read the values under a property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "there is no third")]
pub enum Direction {
    /// The least first.
    Ascending,
    /// The greatest first.
    Descending,
}

/// Where someone wants to read what has nothing under a property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "there is no third")]
pub enum Nulls {
    /// Before all that has something.
    First,
    /// After it.
    Last,
}

/// A property that an index goes by, and how it was declared that its values
/// are to be read. Entries lie the least first whatever that says, and may be
/// read from either end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_structs, reason = "that is all SQL says of one")]
pub struct Sorted {
    /// The property.
    pub property: PropertyId,
    /// Which way round.
    pub direction: Direction,
    /// Where the others come.
    pub nulls: Nulls,
}

impl From<PropertyId> for Sorted {
    fn from(property: PropertyId) -> Self {
        Self {
            property,
            direction: Direction::Ascending,
            nulls: Nulls::Last,
        }
    }
}

/// The properties that an index goes by: what is alike under the first lies in
/// the order of the second, and so on. There is one at least, and none twice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct By(Vec<Sorted>);

/// Why no index goes by some properties.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("an index goes by 1 to {MOST} properties, none of them twice")]
#[non_exhaustive]
pub struct Unsorted;

impl From<PropertyId> for By {
    fn from(property: PropertyId) -> Self {
        Self(vec![property.into()])
    }
}

impl By {
    /// All of `sorted`, in turn.
    ///
    /// # Errors
    ///
    /// [`Unsorted`].
    pub fn new(sorted: impl IntoIterator<Item = Sorted>) -> Result<Self, Unsorted> {
        let mut by = Vec::new();
        for one in sorted {
            if by.len() >= MOST || by.iter().any(|by: &Sorted| by.property == one.property) {
                return Err(Unsorted);
            }
            by.push(one);
        }
        if by.is_empty() {
            Err(Unsorted)
        } else {
            Ok(Self(by))
        }
    }

    /// Each, in turn.
    #[must_use]
    pub fn sorted(&self) -> &[Sorted] {
        &self.0
    }

    /// The property of each, in turn.
    pub fn properties(&self) -> impl Iterator<Item = PropertyId> {
        self.0.iter().map(|sorted| sorted.property)
    }

    /// The property, if it is one alone.
    #[must_use]
    pub fn alone(&self) -> Option<PropertyId> {
        if let [sorted] = self.0.as_slice() {
            Some(sorted.property)
        } else {
            None
        }
    }

    /// Whether `property` is one of them.
    pub(crate) fn has(&self, property: PropertyId) -> bool {
        self.properties().any(|one| one == property)
    }

    /// Whether `other` goes by the same properties in the same order, however
    /// they are to be read.
    #[must_use]
    pub fn is_as(&self, other: &Self) -> bool {
        self.properties().eq(other.properties())
    }

    /// Whether it goes by the same properties as `other`, in whichever order.
    #[must_use]
    pub fn has_all_of(&self, other: &Self) -> bool {
        self.0.len() == other.0.len() && self.leads(other)
    }

    /// Whether what has the same under all of `others` lies together by it: it
    /// begins with them, in some order.
    pub(crate) fn leads(&self, others: &Self) -> bool {
        let first = self.properties().take(others.0.len());
        self.0.len() >= others.0.len() && first.into_iter().all(|property| others.has(property))
    }

    /// What `record` keeps under each, in turn.
    pub(super) fn kept<'r>(&self, record: &'r Record) -> Vec<Option<&'r [u8]>> {
        self.properties()
            .map(|property| record.get(property))
            .collect()
    }

    /// Appends `count u8 | (property u16 | direction u8 | nulls u8) * count`.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) {
        out.push(u8::try_from(self.0.len()).unwrap_or(u8::MAX));
        for sorted in &self.0 {
            out.extend_from_slice(&sorted.property.get().to_le_bytes());
            out.push(match sorted.direction {
                Direction::Ascending => 0,
                Direction::Descending => 1,
            });
            out.push(match sorted.nulls {
                Nulls::First => 0,
                Nulls::Last => 1,
            });
        }
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let sorted = (0..reader.read::<u8>()?).map(|_| {
            Ok(Sorted {
                property: PropertyId::new(reader.read()?),
                direction: match reader.read::<u8>()? {
                    0 => Direction::Ascending,
                    1 => Direction::Descending,
                    _ => return Err(DecodeError::Invalid),
                },
                nulls: match reader.read::<u8>()? {
                    0 => Nulls::First,
                    1 => Nulls::Last,
                    _ => return Err(DecodeError::Invalid),
                },
            })
        });
        let sorted = sorted.collect::<Result<Vec<_>, DecodeError>>()?;
        Self::new(sorted).map_err(|_| DecodeError::Invalid)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader};
    use oleaph_data::PropertyId;

    use super::{By, Direction, MOST, Nulls, Sorted, Unsorted};

    fn by(properties: impl IntoIterator<Item = u16>) -> Result<By, Unsorted> {
        let sorted = properties.into_iter().map(PropertyId::new);
        By::new(sorted.map(Sorted::from))
    }

    #[test]
    fn an_index_goes_by_a_few_properties_and_each_once() {
        let most = u16::try_from(MOST).unwrap();
        assert!(by(0..most).is_ok());
        for refused in [by(0..=most), by([]), by([1, 2, 1])] {
            assert_eq!(refused, Err(Unsorted));
        }
        let [one, two, turned] = [vec![1], vec![1, 2], vec![2, 1]].map(|all| by(all).unwrap());
        assert_eq!(one, PropertyId::new(1).into());
        assert_eq!(one.alone(), Some(PropertyId::new(1)));
        assert_eq!(two.alone(), None);
        assert!(!two.is_as(&turned) && !one.is_as(&two));
        assert!(turned.has(PropertyId::new(1)) && !one.has(PropertyId::new(2)));
        assert!(turned.has_all_of(&two) && !two.has_all_of(&one));
        assert!(!one.has_all_of(&PropertyId::new(2).into()));
    }

    #[test]
    fn what_an_index_goes_by_is_kept_as_bytes() {
        let sorted = |property, direction, nulls| Sorted {
            property: PropertyId::new(property),
            direction,
            nulls,
        };
        let by = By::new([
            sorted(1, Direction::Ascending, Nulls::First),
            sorted(2, Direction::Descending, Nulls::Last),
        ]);
        let by = by.unwrap();
        let mut bytes = Vec::new();
        by.encode(&mut bytes);
        let decoded = |kept: &[u8]| By::decode(&mut Reader::new(kept));
        assert_eq!(decoded(&bytes), Ok(by.clone()));
        let other = By::new(by.properties().map(Sorted::from)).unwrap();
        assert!(by.is_as(&other), "however it is to be read");
        for end in 0..bytes.len() {
            assert!(decoded(&bytes[..end]).is_err());
        }
        for place in [3, 4] {
            let mut unknown = bytes.clone();
            unknown[place] = 9;
            assert_eq!(decoded(&unknown), Err(DecodeError::Invalid));
        }
        assert_eq!(decoded(&[0]), Err(DecodeError::Invalid), "by nothing");
    }
}
