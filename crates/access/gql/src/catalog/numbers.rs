//! The names of one kind, and the number each goes by.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::RangeInclusive;

use lara_graph::EdgeLabel;
use oleaph_codec::{DecodeError, Reader, put_bytes};

use super::Unnamed;
use super::name::Name;

/// The numbers names are given in turn. Those below are for the programs
/// that number their labels and properties themselves, as the constants of
/// a typed graph do; the last is the graph's own.
const GIVEN: RangeInclusive<u16> = 1 << 15..=u16::MAX - 1;

/// What names are of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    NodeLabel,
    /// Each of these is given two numbers, an even one and the next: the
    /// graph keeps edges that have properties apart from those that have
    /// none, for all that go by one number carry as much.
    EdgeLabel,
    Property,
}

impl Kind {
    /// How many numbers a name is given.
    const fn width(self) -> u16 {
        match self {
            Self::EdgeLabel => 2,
            Self::NodeLabel | Self::Property => 1,
        }
    }

    /// What tells `name` from others. Properties are spelled as they were
    /// written; of labels, which SQL reads as tables and finds without
    /// regard to case, no two differ in that alone.
    fn key(self, name: &Name) -> Name {
        match self {
            Self::Property => name.clone(),
            Self::NodeLabel | Self::EdgeLabel => name.folded(),
        }
    }

    /// Whether a name may go by `number`, the first of those it is given.
    fn has(self, number: u16) -> bool {
        let last = number.checked_add(self.width().saturating_sub(1));
        (0..*GIVEN.start()).contains(&number)
            || number.is_multiple_of(self.width()) && last.is_some_and(|last| GIVEN.contains(&last))
    }
}

/// Whether a catalog gave `number`, and no program chose it.
pub(super) const fn is_given(number: u16) -> bool {
    *GIVEN.start() <= number && number <= *GIVEN.end()
}

/// The number of the edges that have properties among those that go by
/// `label`; `None` for a label that a program numbered, whose edges carry
/// what the program says.
pub(crate) fn with_properties(label: EdgeLabel) -> Option<EdgeLabel> {
    is_given(label.id()).then(|| EdgeLabel::new(label.id() | 1))
}

/// The number that the edges of `label` go by in a query, whether they have
/// properties or not.
pub(crate) const fn as_named(label: EdgeLabel) -> EdgeLabel {
    if is_given(label.id()) {
        EdgeLabel::new(label.id() & !1)
    } else {
        label
    }
}

/// Names of one kind, each with a number of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Numbers {
    kind: Kind,
    /// By name, folded where the case does not tell names apart.
    by_name: BTreeMap<Name, u16>,
    /// By number, each name as it was written first.
    by_number: BTreeMap<u16, Name>,
}

impl Numbers {
    /// No names.
    pub(super) const fn new(kind: Kind) -> Self {
        Self {
            kind,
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
        let mut only = Self::new(self.kind);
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
            Some((last, _)) => last.checked_add(self.kind.width()),
            None => Some(*GIVEN.start()),
        };
        let next = next
            .filter(|next| self.kind.has(*next))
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
        self.kind.key(name)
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
    pub(super) fn decode(kind: Kind, reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut numbers = Self::new(kind);
        for _ in 0..reader.read::<u32>()? {
            let number = reader.read::<u16>()?;
            let name = std::str::from_utf8(reader.bytes()?).map_err(|_| DecodeError::Invalid)?;
            let name = Name::new(name).map_err(|_| DecodeError::Invalid)?;
            // One that comes twice is refused below, as taken.
            let ascends = numbers
                .by_number
                .last_key_value()
                .is_none_or(|(last, _)| *last <= number);
            if !ascends || !kind.has(number) {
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
    use lara_graph::EdgeLabel;

    use super::{GIVEN, Kind, Name, Numbers, Unnamed, as_named, with_properties};

    fn name(text: &str) -> Name {
        Name::new(text).unwrap()
    }

    #[test]
    fn numbers_run_out_and_the_last_is_never_given() {
        let mut numbers = Numbers::new(Kind::Property);
        numbers.insert(*GIVEN.end() - 1, &name("almost")).unwrap();
        assert_eq!(numbers.learn(&name("last")), Ok(true));
        assert_eq!(numbers.number(&name("last")), Some(u16::MAX - 1));
        assert_eq!(numbers.learn(&name("more")), Err(Unnamed::Full));
        assert_eq!(numbers.learn(&name("last")), Ok(false), "one it has");
    }

    #[test]
    fn labels_of_edges_are_given_two_numbers_each() {
        let mut numbers = Numbers::new(Kind::EdgeLabel);
        assert_eq!(numbers.learn(&name("one")), Ok(true));
        assert_eq!(numbers.learn(&name("two")), Ok(true));
        assert_eq!(numbers.number(&name("one")), Some(0x8000));
        assert_eq!(numbers.number(&name("two")), Some(0x8002));
        numbers.insert(0xFFFA, &name("almost")).unwrap();
        assert_eq!(numbers.learn(&name("last")), Ok(true));
        assert_eq!(numbers.number(&name("last")), Some(0xFFFC));
        assert_eq!(numbers.learn(&name("more")), Err(Unnamed::Full));
    }

    #[test]
    fn the_edges_of_a_label_go_by_one_number_with_properties_and_without() {
        for (label, with) in [
            (0, None),
            (0x7FFF, None),
            (0x8000, Some(0x8001)),
            (0xFFFC, Some(0xFFFD)),
        ] {
            let (label, with) = (EdgeLabel::new(label), with.map(EdgeLabel::new));
            assert_eq!(with_properties(label), with);
            assert_eq!(as_named(label), label);
            assert_eq!(with.map(as_named), with.map(|_| label));
        }
    }
}
