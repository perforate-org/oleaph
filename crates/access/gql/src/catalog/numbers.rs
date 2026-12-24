//! The names of one kind, and the number each goes by.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::RangeInclusive;

use oleaph_codec::{DecodeError, Reader, put_bytes};

use super::Unnamed;
use super::name::Name;

/// The numbers names are given in turn. Those below are for the programs
/// that number their labels and properties themselves, as the constants of
/// a typed graph do; the last is the graph's own.
const GIVEN: RangeInclusive<u16> = 1 << 15..=u16::MAX - 1;

/// Whether two names may differ in the case of their letters alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Case {
    /// They may: properties, which a query spells as they were written.
    Tells,
    /// They may not: labels, which SQL reads as tables, and finds without
    /// regard to case.
    Folds,
}

/// Names of one kind, each with a number of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Numbers {
    case: Case,
    /// By name, folded where the case does not tell names apart.
    by_name: BTreeMap<Name, u16>,
    /// By number, each name as it was written first.
    by_number: BTreeMap<u16, Name>,
}

impl Numbers {
    /// No names.
    pub(super) const fn new(case: Case) -> Self {
        Self {
            case,
            by_name: BTreeMap::new(),
            by_number: BTreeMap::new(),
        }
    }

    /// The number `name` goes by, spelled as it was written.
    pub(super) fn number(&self, name: &Name) -> Option<u16> {
        let number = *self.by_name.get(&self.key(name))?;
        (self.by_number.get(&number) == Some(name)).then_some(number)
    }

    /// The name of `number`.
    pub(super) fn name(&self, number: u16) -> Option<&Name> {
        self.by_number.get(&number)
    }

    /// Every number with its name, ascending.
    pub(super) fn iter(&self) -> impl Iterator<Item = (u16, &Name)> {
        self.by_number.iter().map(|(number, name)| (*number, name))
    }

    /// Those of `names` alone.
    pub(super) fn only(&self, names: &BTreeSet<Name>) -> Self {
        let mut only = Self::new(self.case);
        for (number, name) in self.iter().filter(|(_, name)| names.contains(name)) {
            let (_free, _unnamed) = (
                only.by_name.insert(self.key(name), number),
                only.by_number.insert(number, name.clone()),
            );
        }
        only
    }

    /// Gives `name` the next number unless it has one, and whether it had
    /// none.
    pub(super) fn learn(&mut self, name: &Name) -> Result<bool, Unnamed> {
        if self.number(name).is_some() {
            return Ok(false);
        }
        let next = match self.by_number.range(GIVEN).next_back() {
            Some((last, _)) => last.checked_add(1),
            None => Some(*GIVEN.start()),
        };
        let next = next
            .filter(|next| GIVEN.contains(next))
            .ok_or(Unnamed::Full)?;
        self.insert(next, name)?;
        Ok(true)
    }

    /// Names `number`, one a program chose, `name`, and whether it was not
    /// named so.
    pub(super) fn call(&mut self, number: u16, name: &Name) -> Result<bool, Unnamed> {
        if self.number(name) == Some(number) {
            return Ok(false);
        }
        if number >= *GIVEN.start() {
            return Err(Unnamed::Reserved(number));
        }
        self.insert(number, name)?;
        Ok(true)
    }

    /// Puts the two together, neither of which may be taken.
    fn insert(&mut self, number: u16, name: &Name) -> Result<(), Unnamed> {
        let key = self.key(name);
        let named = self.by_name.get(&key).copied().unwrap_or(number);
        if let Some(held) = self.name(named) {
            return Err(Unnamed::Taken {
                number: named,
                name: held.clone(),
            });
        }
        let (_free, _unnamed) = (
            self.by_name.insert(key, number),
            self.by_number.insert(number, name.clone()),
        );
        Ok(())
    }

    fn key(&self, name: &Name) -> Name {
        match self.case {
            Case::Tells => name.clone(),
            Case::Folds => name.folded(),
        }
    }

    /// Appends `count u32 | (number u16 | name) * count`, the numbers
    /// ascending.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        let count = u32::try_from(self.by_number.len()).map_err(std::io::Error::other)?;
        out.extend_from_slice(&count.to_le_bytes());
        for (number, name) in self.iter() {
            out.extend_from_slice(&number.to_le_bytes());
            put_bytes(out, name.as_str().as_bytes())?;
        }
        Ok(())
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    pub(super) fn decode(case: Case, reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut numbers = Self::new(case);
        for _ in 0..reader.read::<u32>()? {
            let number = reader.read::<u16>()?;
            let name = std::str::from_utf8(reader.bytes()?).map_err(|_| DecodeError::Invalid)?;
            let name = Name::new(name).map_err(|_| DecodeError::Invalid)?;
            // One that comes twice is refused below, as taken.
            let ascends = numbers
                .by_number
                .last_key_value()
                .is_none_or(|(last, _)| *last <= number);
            if !ascends || number > *GIVEN.end() {
                return Err(DecodeError::Invalid);
            }
            numbers
                .insert(number, &name)
                .map_err(|_| DecodeError::Invalid)?;
        }
        Ok(numbers)
    }
}

#[cfg(test)]
mod tests {
    use super::{Case, GIVEN, Name, Numbers, Unnamed};

    fn name(text: &str) -> Name {
        Name::new(text).unwrap()
    }

    #[test]
    fn numbers_run_out_and_the_last_is_never_given() {
        let mut numbers = Numbers::new(Case::Tells);
        numbers.insert(*GIVEN.end() - 1, &name("almost")).unwrap();
        assert_eq!(numbers.learn(&name("last")), Ok(true));
        assert_eq!(numbers.number(&name("last")), Some(u16::MAX - 1));
        assert_eq!(numbers.learn(&name("more")), Err(Unnamed::Full));
        assert_eq!(numbers.learn(&name("last")), Ok(false), "one it has");
    }
}
