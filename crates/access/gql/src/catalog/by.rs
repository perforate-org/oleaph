//! What an index goes by.

use oleaph_codec::{DecodeError, Reader};
use oleaph_data::PropertyId;

/// The most that an index goes by.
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

/// Something that an index goes by, a property if nothing says otherwise.
///
/// It says how it was declared that its values are to be read. Entries lie the
/// least first whatever that says, and may be read from either end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_structs, reason = "that is all SQL says of one")]
pub struct Sorted<P = PropertyId> {
    /// What it goes by.
    pub part: P,
    /// Which way round.
    pub direction: Direction,
    /// Where the others come.
    pub nulls: Nulls,
}

impl<P> From<P> for Sorted<P> {
    fn from(part: P) -> Self {
        Self {
            part,
            direction: Direction::Ascending,
            nulls: Nulls::Last,
        }
    }
}

/// The properties that an index goes by, or whatever else it does: what is alike
/// under the first lies in the order of the second, and so on. There is one at
/// least, and none twice.
///
/// An index may be declared to keep what is under some properties besides: it does
/// not go by these. One of words tells some of what it finds from the rest by them;
/// one of values has nothing of them, and only says that they were asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct By<P = PropertyId> {
    sorted: Vec<Sorted<P>>,
    /// The others, as they were declared.
    beside: Vec<PropertyId>,
}

/// What an index may go by, as a catalog keeps it.
pub trait Parted: PartialEq + Sized {
    /// Whether it is what is kept under `property`.
    fn is(&self, property: PropertyId) -> bool;
    /// Appends it.
    fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()>;
    /// Takes what [`Self::encode`] appended off the front of `reader`.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError>;
}

impl Parted for PropertyId {
    fn is(&self, property: PropertyId) -> bool {
        *self == property
    }

    fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        out.extend_from_slice(&self.get().to_le_bytes());
        Ok(())
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        reader.read().map(Self::new)
    }
}

/// Why no index goes by some properties.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("an index goes by 1 to {MOST} columns, none of them twice")]
#[non_exhaustive]
pub struct Unsorted;

impl<P> From<P> for By<P> {
    fn from(part: P) -> Self {
        Self {
            sorted: vec![part.into()],
            beside: Vec::new(),
        }
    }
}

impl<P: PartialEq> By<P> {
    /// All of `sorted`, in turn.
    ///
    /// # Errors
    ///
    /// [`Unsorted`].
    pub fn new(sorted: impl IntoIterator<Item = Sorted<P>>) -> Result<Self, Unsorted> {
        let mut by = Vec::new();
        for one in sorted {
            if by.len() >= MOST || by.iter().any(|by: &Sorted<P>| by.part == one.part) {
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

    /// Each, in turn.
    #[must_use]
    pub fn sorted(&self) -> &[Sorted<P>] {
        &self.sorted
    }

    /// What it goes by, in turn.
    pub fn parts(&self) -> impl Iterator<Item = &P> {
        self.sorted.iter().map(|sorted| &sorted.part)
    }

    /// It by what `under` makes of each of `by`, which is never the same of two.
    pub(in crate::catalog) fn over<Q>(by: &By<Q>, under: impl Fn(&Q) -> P) -> Self {
        let sorted = by.sorted.iter().map(|sorted| Sorted {
            part: under(&sorted.part),
            direction: sorted.direction,
            nulls: sorted.nulls,
        });
        Self {
            sorted: sorted.collect(),
            beside: by.beside.clone(),
        }
    }

    /// It by what `under` makes of each, which is never the same of two; `None`
    /// where it makes nothing of one.
    pub(super) fn by<Q>(&self, under: impl Fn(&P) -> Option<Q>) -> Option<By<Q>> {
        let sorted = self.sorted.iter().map(|sorted| {
            Some(Sorted {
                part: under(&sorted.part)?,
                direction: sorted.direction,
                nulls: sorted.nulls,
            })
        });
        Some(By {
            sorted: sorted.collect::<Option<_>>()?,
            beside: self.beside.clone(),
        })
    }

    /// The properties that it does not go by, and keeps.
    #[must_use]
    pub fn beside(&self) -> &[PropertyId] {
        &self.beside
    }

    /// It, where it keeps what `under` makes of each of them, which is never the same
    /// of two.
    pub(super) fn besides(mut self, under: impl Fn(PropertyId) -> PropertyId) -> Self {
        for property in &mut self.beside {
            *property = under(*property);
        }
        self
    }

    /// It, where it keeps only those of them that `is_kept` says.
    pub(super) fn showing(mut self, is_kept: impl Fn(PropertyId) -> bool) -> Self {
        self.beside.retain(|property| is_kept(*property));
        self
    }

    /// Whether `other` goes by the same in the same order, however they are to
    /// be read.
    #[must_use]
    pub fn is_as(&self, other: &Self) -> bool {
        self.parts().eq(other.parts())
    }

    /// Whether it goes by the same as `other`, in whichever order.
    #[must_use]
    pub fn has_all_of(&self, other: &Self) -> bool {
        self.sorted.len() == other.sorted.len() && self.leads(other)
    }

    /// Whether what has the same under all of `others` lies together by it: it
    /// begins with them, in some order.
    pub(crate) fn leads(&self, others: &Self) -> bool {
        let mut first = self.parts().take(others.sorted.len());
        self.sorted.len() >= others.sorted.len()
            && first.all(|part| others.parts().any(|other| other == part))
    }
}

impl By {
    /// The properties, in turn.
    pub fn properties(&self) -> impl Iterator<Item = PropertyId> {
        self.parts().copied()
    }

    /// The property, if it is one alone.
    #[must_use]
    pub fn alone(&self) -> Option<PropertyId> {
        if let [sorted] = self.sorted.as_slice() {
            Some(sorted.part)
        } else {
            None
        }
    }

    /// Whether `property` is one of them, or kept besides.
    pub(crate) fn has(&self, property: PropertyId) -> bool {
        self.properties().any(|one| one == property) || self.beside.contains(&property)
    }
}

impl<P: Parted> By<P> {
    /// Whether an index by `other` has just what one by it has.
    pub(super) fn is_like(&self, other: &Self) -> bool {
        self.is_as(other)
            && self.beside.len() == other.beside.len()
            && self.beside.iter().all(|one| other.beside.contains(one))
    }

    /// It, of an index that keeps what is under `beside` as well.
    ///
    /// # Errors
    ///
    /// [`Unsorted`].
    pub fn keeping(self, beside: impl IntoIterator<Item = PropertyId>) -> Result<Self, Unsorted> {
        let mut all = self.beside.clone();
        for property in beside {
            let is_there = self.parts().any(|part| part.is(property)) || all.contains(&property);
            if is_there || self.sorted.len().saturating_add(all.len()) >= MOST {
                return Err(Unsorted);
            }
            all.push(property);
        }
        Ok(Self {
            beside: all,
            ..self
        })
    }

    /// Appends `count u8 | (part | direction u8 | nulls u8) * count | count u8 |
    /// property u16 * count`.
    pub(in crate::catalog) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        out.push(u8::try_from(self.sorted.len()).unwrap_or(u8::MAX));
        for sorted in &self.sorted {
            sorted.part.encode(out)?;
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
            property.encode(out)?;
        }
        Ok(())
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    pub(in crate::catalog) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let sorted = (0..reader.read::<u8>()?).map(|_| {
            Ok(Sorted {
                part: P::decode(reader)?,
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
        let by = Self::new(sorted).and_then(|by| by.keeping(beside));
        by.map_err(|_| DecodeError::Invalid)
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
        assert_eq!(kept.beside(), numbers(&[7, 2]));
        assert!(kept.is_like(&keeping(&[2, 7]).unwrap()));
        assert!(
            !kept.is_like(&keeping(&[2, 6]).unwrap()) && !kept.is_like(&keeping(&[2]).unwrap())
        );
        let elsewhere = kept
            .clone()
            .besides(|property| PropertyId::new(property.get() + 1));
        assert_eq!(elsewhere.beside(), numbers(&[8, 3]));
        assert_eq!(
            kept.alone(),
            Some(PropertyId::new(5)),
            "it goes by no other"
        );
        assert!(kept.has(PropertyId::new(7)) && !kept.has(PropertyId::new(6)));
        assert!(kept.is_as(&PropertyId::new(5).into()));
        let more = kept.clone().keeping(numbers(&[1])).unwrap();
        assert_eq!(more.beside(), numbers(&[7, 2, 1]));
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
            part: PropertyId::new(property),
            direction,
            nulls,
        };
        let by = By::new([
            sorted(1, Direction::Ascending, Nulls::First),
            sorted(2, Direction::Descending, Nulls::Last),
        ]);
        let by = by.unwrap().keeping([4, 3].map(PropertyId::new)).unwrap();
        let mut bytes = Vec::new();
        by.encode(&mut bytes).unwrap();
        let decoded = |kept: &[u8]| By::<PropertyId>::decode(&mut Reader::new(kept));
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
        let mut twice = bytes.clone();
        twice[10] = twice[12];
        assert_eq!(decoded(&twice), Err(DecodeError::Invalid), "one twice");
        assert_eq!(decoded(&[0, 0]), Err(DecodeError::Invalid), "by nothing");
    }
}
