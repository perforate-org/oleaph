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
///
/// An index of words may keep what is under some others besides: it does not
/// go by these, but tells some of what it finds from the rest by them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct By {
    sorted: Vec<Sorted>,
    /// The others, in ascending order.
    beside: Vec<PropertyId>,
}

/// Why no index goes by some properties.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("an index goes by 1 to {MOST} properties, none of them twice")]
#[non_exhaustive]
pub struct Unsorted;

impl From<PropertyId> for By {
    fn from(property: PropertyId) -> Self {
        Self {
            sorted: vec![property.into()],
            beside: Vec::new(),
        }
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
            let beside = Vec::new();
            Ok(Self { sorted: by, beside })
        }
    }

    /// It, of an index that keeps what is under `beside` as well.
    ///
    /// # Errors
    ///
    /// [`Unsorted`].
    pub fn keeping(self, beside: impl IntoIterator<Item = PropertyId>) -> Result<Self, Unsorted> {
        let mut all = self.beside.clone();
        for property in beside {
            let is_there = self.has(property) || all.contains(&property);
            if is_there || self.sorted.len().saturating_add(all.len()) >= MOST {
                return Err(Unsorted);
            }
            all.push(property);
        }
        all.sort_unstable();
        Ok(Self {
            beside: all,
            ..self
        })
    }

    /// The properties that it does not go by, and keeps.
    #[must_use]
    pub fn beside(&self) -> &[PropertyId] {
        &self.beside
    }

    /// It, where it keeps only those of them that `is_kept` says.
    pub(super) fn showing(mut self, is_kept: impl Fn(PropertyId) -> bool) -> Self {
        self.beside.retain(|property| is_kept(*property));
        self
    }

    /// Each, in turn.
    #[must_use]
    pub fn sorted(&self) -> &[Sorted] {
        &self.sorted
    }

    /// The property of each, in turn.
    pub fn properties(&self) -> impl Iterator<Item = PropertyId> {
        self.sorted.iter().map(|sorted| sorted.property)
    }

    /// The property, if it is one alone.
    #[must_use]
    pub fn alone(&self) -> Option<PropertyId> {
        if let [sorted] = self.sorted.as_slice() {
            Some(sorted.property)
        } else {
            None
        }
    }

    /// Whether `property` is one of them, or kept besides.
    pub(crate) fn has(&self, property: PropertyId) -> bool {
        self.properties().any(|one| one == property) || self.beside.contains(&property)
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
        self.sorted.len() == other.sorted.len() && self.leads(other)
    }

    /// Whether what has the same under all of `others` lies together by it: it
    /// begins with them, in some order.
    pub(crate) fn leads(&self, others: &Self) -> bool {
        let first = self.properties().take(others.sorted.len());
        self.sorted.len() >= others.sorted.len()
            && first.into_iter().all(|property| others.has(property))
    }

    /// What `record` keeps under each, in turn.
    pub(super) fn kept<'r>(&self, record: &'r Record) -> Vec<Option<&'r [u8]>> {
        self.properties()
            .map(|property| record.get(property))
            .collect()
    }

    /// What `record` keeps under each of those besides that it has.
    pub(super) fn kept_beside<'r>(
        &self,
        record: &'r Record,
    ) -> impl Iterator<Item = (PropertyId, &'r [u8])> {
        let kept = self.beside.iter();
        kept.filter_map(|property| Some((*property, record.get(*property)?)))
    }

    /// Appends `count u8 | (property u16 | direction u8 | nulls u8) * count |
    /// count u8 | property u16 * count`.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) {
        out.push(u8::try_from(self.sorted.len()).unwrap_or(u8::MAX));
        for sorted in &self.sorted {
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
        out.push(u8::try_from(self.beside.len()).unwrap_or(u8::MAX));
        for property in &self.beside {
            out.extend_from_slice(&property.get().to_le_bytes());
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
        let beside = (0..reader.read::<u8>()?).map(|_| reader.read().map(PropertyId::new));
        let beside = beside.collect::<Result<Vec<_>, DecodeError>>()?;
        let is_sorted = beside.is_sorted();
        let by = Self::new(sorted).and_then(|by| by.keeping(beside));
        by.ok().filter(|_| is_sorted).ok_or(DecodeError::Invalid)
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
    fn an_index_keeps_a_few_properties_besides_and_each_once() {
        let numbers = |all: &[u16]| all.iter().copied().map(PropertyId::new).collect::<Vec<_>>();
        let keeping = |all: &[u16]| by([5]).unwrap().keeping(numbers(all));
        let kept = keeping(&[7, 2]).unwrap();
        assert_eq!(kept.beside(), numbers(&[2, 7]));
        assert_eq!(
            kept.alone(),
            Some(PropertyId::new(5)),
            "it goes by no other"
        );
        assert!(kept.has(PropertyId::new(7)) && !kept.has(PropertyId::new(6)));
        assert!(kept.is_as(&PropertyId::new(5).into()));
        let more = kept.clone().keeping(numbers(&[1])).unwrap();
        assert_eq!(more.beside(), numbers(&[1, 2, 7]));
        assert_eq!(kept.clone().keeping(numbers(&[2])), Err(Unsorted));
        let less = kept.showing(|property| property == PropertyId::new(7));
        assert_eq!(less.beside(), numbers(&[7]));
        for twice in [&[5][..], &[7, 7]] {
            assert_eq!(keeping(twice), Err(Unsorted));
        }
        let most = u16::try_from(MOST).unwrap();
        let some: Vec<_> = (10..10 + most).collect();
        assert_eq!(keeping(&some), Err(Unsorted));
        assert!(keeping(&some[1..]).is_ok());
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
        let by = by.unwrap().keeping([4, 3].map(PropertyId::new)).unwrap();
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
        let mut turned = bytes.clone();
        turned.swap(10, 12);
        assert_eq!(decoded(&turned), Err(DecodeError::Invalid), "out of order");
        assert_eq!(decoded(&[0, 0]), Err(DecodeError::Invalid), "by nothing");
    }
}
