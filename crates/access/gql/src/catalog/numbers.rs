//! The names of one kind, and the number each goes by.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::RangeInclusive;

use lara_graph::EdgeLabel;
use oleaph_codec::{DecodeError, Reader, put_count};
use oleaph_graph::FIRST_NAMED;

use super::name::Name;

/// A label or a property by its name, as a query writes it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Named {
    /// A label of nodes.
    NodeLabel(Name),
    /// A label of edges.
    EdgeLabel(Name),
    /// A property.
    Property(Name),
}

/// Why a name was given no number. The catalog is as it was.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unnamed {
    /// Every number there is to give is given.
    #[error("every number is taken")]
    Full,
    /// The number is one a catalog gives, not a program.
    #[error("a program numbers its labels and properties below 32768, not {0}")]
    Reserved(u16),
    /// The number has another name, or the name, or one that differs in
    /// case alone, has another number.
    #[error("{number} is called {name}")]
    Taken {
        /// The number.
        number: u16,
        /// What it is called.
        name: Name,
    },
}

/// The numbers names are given in turn, after those that programs choose; the
/// last is the graph's own.
const GIVEN: RangeInclusive<u16> = FIRST_NAMED..=u16::MAX - 1;

/// What names are of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    NodeLabel,
    /// Each of these is given four numbers in a row, one for each [`Form`] and
    /// one to spare: all edges that go by one number carry as much.
    EdgeLabel,
    Property,
}

impl Kind {
    /// How many numbers a name is given.
    const fn width(self) -> u16 {
        match self {
            Self::EdgeLabel => 4,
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
pub(crate) const fn is_given(number: u16) -> bool {
    *GIVEN.start() <= number && number <= *GIVEN.end()
}

/// What the edges of a label that a catalog numbered carry. The graph has
/// those of each form under a number of their own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Form {
    /// Nothing, for they have no properties.
    Bare,
    /// A number, by which their properties are kept.
    Numbered,
    /// Their properties, as one number
    /// ([`Layout`](super::layout::Layout)).
    Packed,
}

impl Form {
    /// Each of them.
    pub(crate) const ALL: [Self; 3] = [Self::Bare, Self::Numbered, Self::Packed];

    /// That of the edges that the graph has under `label`; `None` for a label
    /// that a program numbered, whose edges carry what the program says.
    pub(crate) const fn of(label: EdgeLabel) -> Option<Self> {
        if !is_given(label.id()) {
            return None;
        }
        match label.id() & 3 {
            0 => Some(Self::Bare),
            1 => Some(Self::Numbered),
            2 => Some(Self::Packed),
            _ => None,
        }
    }

    /// The number that the edges of this form go by among those of `label`,
    /// as queries know it; `None` for a label that a program numbered.
    pub(crate) fn label(self, label: EdgeLabel) -> Option<EdgeLabel> {
        let past = match self {
            Self::Bare => 0,
            Self::Numbered => 1,
            Self::Packed => 2,
        };
        let named = is_given(label.id()).then(|| as_named(label))?;
        Some(EdgeLabel::new(named.id().checked_add(past)?))
    }
}

/// The number that the edges of `label` go by in a query, whatever they
/// carry.
pub(crate) const fn as_named(label: EdgeLabel) -> EdgeLabel {
    if is_given(label.id()) {
        EdgeLabel::new(label.id() & !3)
    } else {
        label
    }
}

/// How many numbers are kept to be given again, at most: as many labels as someone
/// is likely to name before others are gone.
const SPARE: usize = 256;

/// Names of one kind, each with a number of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Numbers {
    kind: Kind,
    /// By name, folded where the case does not tell names apart.
    by_name: BTreeMap<Name, u16>,
    /// By number, each name as it was written first.
    by_number: BTreeMap<u16, Name>,
    /// The last number that was given to a name, which may have it no more.
    last: Option<u16>,
    /// Those without a name that something goes by still, which is to go, each
    /// with the version of the catalog that took the name off it.
    discarded: BTreeMap<u16, u64>,
    /// Some of those that were discarded and that nothing goes by any more. They
    /// are given again only once there is no other: by then whoever heard of the
    /// names when one was of another has long been told since.
    spare: BTreeSet<u16>,
}

impl Numbers {
    /// No names.
    pub(super) const fn new(kind: Kind) -> Self {
        Self {
            kind,
            by_name: BTreeMap::new(),
            by_number: BTreeMap::new(),
            last: None,
            discarded: BTreeMap::new(),
            spare: BTreeSet::new(),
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

    /// What has each number, as `of` makes it, with its name, ascending.
    pub(super) fn called<T>(&self, of: impl Fn(u16) -> T) -> impl Iterator<Item = (T, &Name)> {
        self.iter().map(move |(number, name)| (of(number), name))
    }

    /// Those of `names` alone.
    pub(super) fn only(&self, names: &BTreeSet<Name>) -> Self {
        let mut only = Self {
            last: self.last,
            ..Self::new(self.kind)
        };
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
        let next = self.last.map_or(Some(*GIVEN.start()), |last| {
            last.checked_add(self.kind.width())
        });
        if let Some(next) = next.filter(|next| self.kind.has(*next)) {
            self.insert(next, name)?;
            self.last = Some(next);
            return Ok(true);
        }
        let again = self.spare.pop_first().ok_or(Unnamed::Full)?;
        self.insert(again, name)?;
        Ok(true)
    }

    /// Takes the name off `number` in the catalog of version `at`, though
    /// something goes by it, which is to go.
    pub(super) fn discard(&mut self, number: u16, at: u64) {
        self.retire(number);
        let _new = self.discarded.insert(number, at);
    }

    /// Gives `name` another number than the one it has, which is discarded as in
    /// [`Self::discard`].
    pub(super) fn renew(&mut self, of: (u16, u64), name: &Name) -> Result<u16, Unnamed> {
        self.discard(of.0, of.1);
        let _new = self.learn(name)?;
        self.number(name).ok_or(Unnamed::Full)
    }

    /// Notes that nothing goes by `number` any more, which had been discarded
    /// `at` that version: whether it was, and had no other name since.
    pub(super) fn clear(&mut self, (number, at): (u16, u64)) -> bool {
        if self.discarded.get(&number) != Some(&at) {
            return false;
        }
        if self.spare.len() < SPARE {
            let _new = self.spare.insert(number);
        }
        self.discarded.remove(&number).is_some()
    }

    /// The numbers that were discarded and are not clear yet, ascending, each with
    /// when.
    pub(super) fn discarded(&self) -> impl Iterator<Item = (u16, u64)> {
        self.discarded.iter().map(|(number, at)| (*number, *at))
    }

    /// Takes the name off `number`, which nothing goes by from now on.
    pub(super) fn retire(&mut self, number: u16) {
        if let Some(name) = self.by_number.remove(&number) {
            let _number = self.by_name.remove(&self.key(&name));
        }
    }

    /// The number of the name that nothing but its spelling tells from `name`.
    pub(super) fn alike(&self, name: &Name) -> Option<u16> {
        self.by_name.get(&self.key(name)).copied()
    }

    /// Has `number`, which has a name, go by `name` instead. Nothing goes from
    /// now on by a number that had it.
    pub(super) fn recall(&mut self, number: u16, name: &Name) {
        if let Some(other) = self.alike(name) {
            self.retire(other);
        }
        self.retire(number);
        let key = self.key(name);
        let (_free, _unnamed) = (
            self.by_name.insert(key, number),
            self.by_number.insert(number, name.clone()),
        );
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

    /// Whether `number` had a name and has none.
    fn is_unnamed(&self, number: u16) -> bool {
        let was_given = !is_given(number) || self.last.is_some_and(|last| number <= last);
        self.kind.has(number) && was_given && !self.by_number.contains_key(&number)
    }

    fn key(&self, name: &Name) -> Name {
        self.kind.key(name)
    }

    /// Appends `last u16 | count u32 | (number u16 | name) * count`, the
    /// numbers ascending; the last is 0 when none was given. Then those that were
    /// discarded, `count u32 | (number u16 | version u64) * count`, and those to
    /// spare, `count u32 | number u16 * count`, likewise.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        out.extend_from_slice(&self.last.unwrap_or_default().to_le_bytes());
        put_count(out, self.by_number.len())?;
        for (number, name) in self.iter() {
            out.extend_from_slice(&number.to_le_bytes());
            name.encode(out)?;
        }
        put_count(out, self.discarded.len())?;
        for (number, at) in self.discarded() {
            out.extend_from_slice(&number.to_le_bytes());
            out.extend_from_slice(&at.to_le_bytes());
        }
        put_count(out, self.spare.len())?;
        out.extend(self.spare.iter().flat_map(|number| number.to_le_bytes()));
        Ok(())
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    pub(super) fn decode(kind: Kind, reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let last = reader.read::<u16>()?;
        let mut numbers = Self {
            last: (last != 0).then_some(last),
            ..Self::new(kind)
        };
        if numbers
            .last
            .is_some_and(|number| !is_given(number) || !kind.has(number))
        {
            return Err(DecodeError::Invalid);
        }
        for _ in 0..reader.read::<u32>()? {
            let number = reader.read::<u16>()?;
            let name = Name::decode(reader)?;
            // One that comes twice is refused below, as taken.
            let ascends = numbers
                .by_number
                .last_key_value()
                .is_none_or(|(before, _)| *before <= number);
            let was_given = !is_given(number) || number <= last;
            if !ascends || !kind.has(number) || !was_given {
                return Err(DecodeError::Invalid);
            }
            numbers
                .insert(number, &name)
                .map_err(|_| DecodeError::Invalid)?;
        }
        for _ in 0..reader.read::<u32>()? {
            let number = reader.read::<u16>()?;
            let before = numbers.discarded.last_key_value();
            let ascends = before.is_none_or(|(before, _)| *before < number);
            if !ascends || !numbers.is_unnamed(number) {
                return Err(DecodeError::Invalid);
            }
            let _new = numbers.discarded.insert(number, reader.read()?);
        }
        for _ in 0..reader.read::<u32>()? {
            let number = reader.read::<u16>()?;
            let ascends = numbers.spare.last().is_none_or(|before| *before < number);
            let is_gone = !numbers.discarded.contains_key(&number);
            if !ascends || !is_gone || !numbers.is_unnamed(number) {
                return Err(DecodeError::Invalid);
            }
            let _new = numbers.spare.insert(number);
        }
        Ok(numbers)
    }
}

#[cfg(test)]
mod tests {
    use lara_graph::{EdgeLabel, NodeLabel};
    use oleaph_codec::{DecodeError, Reader};
    use oleaph_data::PropertyId;

    use super::{Form, GIVEN, Kind, Name, Named, Numbers, Unnamed, as_named};
    use crate::catalog::Catalog;

    fn name(text: &str) -> Name {
        Name::new(text).unwrap()
    }

    #[test]
    fn numbers_run_out_and_the_last_is_never_given() {
        let mut numbers = Numbers::new(Kind::Property);
        numbers.last = Some(*GIVEN.end() - 1);
        assert_eq!(numbers.learn(&name("last")), Ok(true));
        assert_eq!(numbers.number(&name("last")), Some(u16::MAX - 1));
        assert_eq!(numbers.learn(&name("more")), Err(Unnamed::Full));
        assert_eq!(numbers.learn(&name("last")), Ok(false), "one it has");
    }

    #[test]
    fn labels_of_edges_are_given_four_numbers_each() {
        let mut numbers = Numbers::new(Kind::EdgeLabel);
        assert_eq!(numbers.learn(&name("one")), Ok(true));
        assert_eq!(numbers.learn(&name("two")), Ok(true));
        assert_eq!(numbers.number(&name("one")), Some(0x8000));
        assert_eq!(numbers.number(&name("two")), Some(0x8004));
        numbers.last = Some(0xFFF4);
        assert_eq!(numbers.learn(&name("last")), Ok(true));
        assert_eq!(numbers.number(&name("last")), Some(0xFFF8));
        assert_eq!(numbers.learn(&name("more")), Err(Unnamed::Full));
    }

    #[test]
    fn the_edges_of_a_label_go_by_one_number_whatever_they_carry() {
        for label in [0x8000, 0xFFF8] {
            let label = EdgeLabel::new(label);
            for (form, past) in Form::ALL.into_iter().zip(0..) {
                let own = EdgeLabel::new(label.id() + past);
                assert_eq!(form.label(label), Some(own));
                assert_eq!(form.label(own), Some(own), "whichever is asked");
                assert_eq!(Form::of(own), Some(form));
                assert_eq!(as_named(own), label);
            }
            assert_eq!(Form::of(EdgeLabel::new(label.id() + 3)), None, "to spare");
        }
        for label in [0, 2, 0x7FFF].map(EdgeLabel::new) {
            assert_eq!(Form::of(label), None);
            assert_eq!(Form::Numbered.label(label), None);
            assert_eq!(as_named(label), label);
        }
    }

    #[test]
    fn a_number_that_was_given_is_never_given_again() {
        let mut numbers = Numbers::new(Kind::EdgeLabel);
        assert_eq!(numbers.learn(&name("one")), Ok(true));
        numbers.retire(0x8000);
        assert_eq!(numbers.number(&name("one")), None);
        assert_eq!(numbers.name(0x8000), None);
        let mut bytes = Vec::new();
        numbers.encode(&mut bytes).unwrap();
        let mut read = Numbers::decode(Kind::EdgeLabel, &mut Reader::new(&bytes)).unwrap();
        assert_eq!(read, numbers);
        assert_eq!(read.only(&[].into()), numbers, "also by a part of them");
        assert_eq!(read.learn(&name("one")), Ok(true));
        assert_eq!(read.number(&name("one")), Some(0x8004));
    }

    #[test]
    fn a_number_is_given_again_once_nothing_goes_by_it_and_there_is_no_other() {
        let mut numbers = Numbers::new(Kind::EdgeLabel);
        for (one, number) in [("a", 0x8000), ("b", 0x8004), ("c", 0x8008)] {
            assert_eq!(numbers.learn(&name(one)), Ok(true));
            numbers.discard(number, 7);
        }
        assert_eq!(numbers.number(&name("a")), None);
        assert!(!numbers.clear((0x8000, 6)), "that was another");
        assert!(!numbers.clear((0x800C, 7)), "it never had a name");
        assert!(numbers.clear((0x8004, 7)) && numbers.clear((0x8000, 7)));
        assert!(!numbers.clear((0x8000, 7)), "it is clear");
        let left: Vec<_> = numbers.discarded().collect();
        assert_eq!(left, [(0x8008, 7)]);

        let mut bytes = Vec::new();
        numbers.encode(&mut bytes).unwrap();
        let read = |held: &[u8]| Numbers::decode(Kind::EdgeLabel, &mut Reader::new(held));
        assert_eq!(read(&bytes), Ok(numbers.clone()));
        // The last two are to spare.
        let at = bytes.len() - 4;
        for (first, why) in [
            (0x8004_u16, "one twice"),
            (0x8008, "one that something goes by"),
            (0x8001, "no number of a label"),
        ] {
            let mut other = bytes.clone();
            other[at..at + 2].copy_from_slice(&first.to_le_bytes());
            assert_eq!(read(&other), Err(DecodeError::Invalid), "{why}");
        }

        assert_eq!(numbers.learn(&name("d")), Ok(true));
        assert_eq!(numbers.number(&name("d")), Some(0x800C), "a new one first");
        numbers.last = Some(0xFFF8);
        for (one, number) in [("e", 0x8000), ("f", 0x8004)] {
            assert_eq!(numbers.learn(&name(one)), Ok(true));
            assert_eq!(numbers.number(&name(one)), Some(number));
        }
        assert_eq!(numbers.learn(&name("g")), Err(Unnamed::Full));
    }

    #[test]
    fn only_numbers_that_had_a_name_are_discarded_and_each_once() {
        let mut numbers = Numbers::new(Kind::EdgeLabel);
        for one in ["a", "b", "c"] {
            assert_eq!(numbers.learn(&name(one)), Ok(true));
        }
        numbers.discard(0x8000, 7);
        numbers.discard(0x8004, 7);
        let mut bytes = Vec::new();
        numbers.encode(&mut bytes).unwrap();
        let read = |held: &[u8]| Numbers::decode(Kind::EdgeLabel, &mut Reader::new(held));
        assert_eq!(read(&bytes), Ok(numbers));
        // None is to spare, and each is followed by when it was discarded.
        let at = bytes.len() - 14;
        for (second, why) in [
            (0x8000_u16, "one twice"),
            (0x8008, "one that has a name"),
            (0x800C, "one that was not given yet"),
        ] {
            let mut other = bytes.clone();
            other[at..at + 2].copy_from_slice(&second.to_le_bytes());
            assert_eq!(read(&other), Err(DecodeError::Invalid), "{why}");
        }
    }

    #[test]
    fn only_some_numbers_are_kept_to_be_given_again() {
        let mut numbers = Numbers::new(Kind::NodeLabel);
        for number in 0..300 {
            assert_eq!(numbers.learn(&name(&format!("n{number}"))), Ok(true));
            numbers.discard(0x8000 + number, 1);
            assert!(numbers.clear((0x8000 + number, 1)));
        }
        assert_eq!(numbers.spare.len(), 256);
        assert_eq!(numbers.discarded().count(), 0);
    }

    #[test]
    fn a_number_that_was_not_given_yet_is_nobodys() {
        let mut numbers = Numbers::new(Kind::EdgeLabel);
        assert_eq!(numbers.learn(&name("one")), Ok(true));
        let mut bytes = Vec::new();
        numbers.encode(&mut bytes).unwrap();
        let read = |last: u16| {
            let mut bytes = bytes.clone();
            bytes[..2].copy_from_slice(&last.to_le_bytes());
            Numbers::decode(Kind::EdgeLabel, &mut Reader::new(&bytes))
        };
        assert_eq!(read(0x8000), Ok(numbers));
        assert!(read(0x8004).is_ok(), "one is given no more");
        for last in [0, 4, 0x8001, 0xFFFC] {
            assert_eq!(read(last), Err(DecodeError::Invalid), "{last}");
        }
    }

    #[test]
    fn names_are_given_numbers_from_the_upper_half() {
        let person = Named::NodeLabel(name("Person"));
        let city = Named::NodeLabel(name("City"));
        let knows = Named::EdgeLabel(name("knows"));
        let age = Named::Property(name("age"));
        let catalog = Catalog::default()
            .learn([&person, &city, &knows, &age])
            .unwrap();
        assert_eq!(catalog.version(), 1, "one change");
        assert_eq!(
            catalog.node_label(&name("Person")).map(NodeLabel::id),
            Some(0x8000)
        );
        assert_eq!(
            catalog.node_label(&name("City")).map(NodeLabel::id),
            Some(0x8001)
        );
        assert_eq!(
            catalog.edge_label(&name("knows")).map(EdgeLabel::id),
            Some(0x8000),
            "a kind apart"
        );
        assert_eq!(
            catalog.property(&name("age")).map(PropertyId::get),
            Some(0x8000)
        );
        let labels: Vec<_> = catalog.node_labels().collect();
        assert_eq!(
            labels,
            [
                (NodeLabel::new(0x8000), &name("Person")),
                (NodeLabel::new(0x8001), &name("City"))
            ]
        );
        let edges: Vec<_> = catalog.edge_labels().collect();
        assert_eq!(edges, [(EdgeLabel::new(0x8000), &name("knows"))]);
        assert_eq!(
            catalog.node_label_name(NodeLabel::new(0x8001)),
            Some(&name("City"))
        );
        assert_eq!(
            catalog.edge_label_name(EdgeLabel::new(0x8000)),
            Some(&name("knows"))
        );
        assert_eq!(
            catalog.property_name(PropertyId::new(0x8000)),
            Some(&name("age"))
        );
        assert_eq!(catalog.property_name(PropertyId::new(1)), None);
        assert_eq!(catalog.learn([&person, &age]), Ok(catalog.clone()));
    }

    #[test]
    fn a_programs_number_can_be_called_something() {
        let follows = Named::EdgeLabel(name("follows"));
        let catalog = Catalog::default().call(0, &follows).unwrap();
        assert_eq!(
            catalog.edge_label(&name("follows")),
            Some(EdgeLabel::new(0))
        );
        assert_eq!(catalog.learn([&follows]), Ok(catalog.clone()), "known");
        let taken = Err(Unnamed::Taken {
            number: 0,
            name: name("follows"),
        });
        assert_eq!(catalog.call(1, &follows), taken, "it has a number");
        let blocks = Named::EdgeLabel(name("blocks"));
        assert_eq!(catalog.call(0, &blocks), taken, "the number has a name");
        assert!(catalog.call(0x7FFF, &blocks).is_ok(), "the last to choose");
        assert_eq!(
            catalog.call(0x8000, &blocks),
            Err(Unnamed::Reserved(0x8000))
        );
    }

    #[test]
    fn labels_never_differ_in_case_alone_and_properties_may() {
        let catalog = Catalog::default()
            .learn([
                &Named::NodeLabel(name("Person")),
                &Named::Property(name("Age")),
            ])
            .unwrap();
        assert_eq!(catalog.node_label(&name("person")), None, "as written");
        assert_eq!(
            catalog.learn([&Named::NodeLabel(name("PERSON"))]),
            Err(Unnamed::Taken {
                number: 0x8000,
                name: name("Person"),
            })
        );
        let catalog = catalog.learn([&Named::Property(name("age"))]).unwrap();
        assert_eq!(
            catalog.property(&name("age")),
            Some(PropertyId::new(0x8001))
        );
        assert_eq!(
            catalog.property(&name("Age")),
            Some(PropertyId::new(0x8000))
        );
    }
}
