//! What numbers rows: the sequence of a column, and those that are there by
//! themselves, which any column or query may count by.
//!
//! A space keeps one whole number of each: 0 before the first is given,
//! and as much more after each as that is greater than the one before.

use std::collections::{BTreeMap, BTreeSet};

use leaph_gql::ast::ValueType;
use leaph_sql::schema::Steps;
use oleaph_codec::{DecodeError, Reader, put_count};
use oleaph_data::PropertyId;

use super::rows::Owner;
use super::{Rows, choice};
use crate::catalog::mark::Mark;
use crate::catalog::name::Name;
use crate::catalog::permit::visible::Visible;
use crate::catalog::source::Source;

/// How many numbers are taken of a sequence at once, at most, while they are
/// used up.
const MOST_AHEAD: u32 = 1024;

/// How many numbers a sequence has at least that leaves some of them out.
const MANY: u64 = 1 << 16;

/// What gives whole numbers, each once and some of them never: from the
/// first on, by the same step each time, to the last. A column has one of
/// its own from when it comes to when it goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Sequence {
    of: Of,
    steps: Steps,
}

/// What a sequence is told from all others by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Of {
    /// It is the own one of a column for this property in the table of these
    /// rows, which came with the catalog of this mark.
    Column(Rows, PropertyId, Mark),
    /// It is there by itself, since the catalog of this version.
    Itself(u64),
}

/// There is no sequence of a name, or no column that one could number.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the sequence {0} does not exist")]
pub struct Unsequenced(String);

impl Unsequenced {
    /// There is none by `name`.
    pub(crate) const fn new(name: String) -> Self {
        Self(name)
    }
}

/// Which number a sequence that is set goes on with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "there is no third")]
pub enum Resume {
    /// The one that it is set to.
    With,
    /// The one after that.
    After,
}

impl Sequence {
    /// That of the column for `property` in the table of `rows`, which came
    /// with the catalog of `since`.
    pub(super) const fn new(
        (rows, property): (Rows, PropertyId),
        steps: Steps,
        since: Mark,
    ) -> Self {
        Self {
            of: Of::Column(rows, property, since),
            steps,
        }
    }

    /// How it counts.
    #[must_use]
    pub const fn steps(&self) -> Steps {
        self.steps
    }

    /// How many of its numbers may be taken at once before they are asked
    /// for. Whoever stops then leaves them out.
    #[must_use]
    pub const fn ahead(&self) -> u32 {
        let width = self.steps.most().abs_diff(self.steps.least());
        // Of the small ones there are too few to leave some out. A step is
        // never 0.
        match width.checked_div(self.steps.by().unsigned_abs()) {
            Some(count) if count >= MANY => MOST_AHEAD,
            _ => 1,
        }
    }

    /// What tells it from every other of the space.
    #[must_use]
    pub fn name(&self) -> Vec<u8> {
        match self.of {
            Of::Column(rows, property, since) => {
                let mut name = vec![rows.tag()];
                name.extend_from_slice(&rows.number().to_be_bytes());
                name.extend_from_slice(&property.get().to_be_bytes());
                name.extend_from_slice(&since.encode());
                name
            }
            Of::Itself(version) => {
                let mut name = vec![Rows::TAGS];
                name.extend_from_slice(&version.to_be_bytes());
                name
            }
        }
    }

    /// The column that it is the own one of.
    pub(crate) const fn column(&self) -> Option<Owner> {
        match self.of {
            Of::Itself(_) => None,
            Of::Column(rows, property, _) => Some((rows, property)),
        }
    }

    /// Whether the space keeps a number of it from the first on, so that
    /// it is gone when none is kept.
    #[must_use]
    pub const fn is_kept(&self) -> bool {
        matches!(self.of, Of::Itself(_))
    }

    /// The version of the catalog that it came with, if it is there by itself.
    #[must_use]
    pub const fn version(&self) -> Option<u64> {
        match self.of {
            Of::Itself(version) => Some(version),
            Of::Column(..) => None,
        }
    }

    /// How much more is kept once `count` more are given; `None` when it
    /// never has that many.
    #[must_use]
    pub fn stretch(&self, count: usize) -> Option<i64> {
        self.steps.by().checked_mul(i64::try_from(count).ok()?)
    }

    /// What is to be kept where this is `kept`, once `count` more are given;
    /// `None` when there are fewer left.
    #[must_use]
    pub fn after(&self, kept: i64, count: usize) -> Option<i64> {
        let (least, most) = self.bounds();
        let next = kept.checked_add(self.stretch(count)?)?;
        (least <= next && next <= most).then_some(next)
    }

    /// The least and the most that may be kept.
    #[must_use]
    pub fn bounds(&self) -> (i64, i64) {
        let kept = |number| self.kept(number, Resume::After);
        (kept(self.steps.least()), kept(self.steps.most()))
    }

    /// What is kept where it was set to `number` and goes on as `resume`
    /// says.
    #[must_use]
    pub fn kept(&self, number: i64, resume: Resume) -> i64 {
        let before = i128::from(number).saturating_sub(self.steps.start().into());
        let kept = match resume {
            Resume::With => before,
            Resume::After => before.saturating_add(self.steps.by().into()),
        };
        narrowed(kept)
    }

    /// The last `count` numbers that were given where this is `kept`, in
    /// their order.
    #[must_use]
    pub fn given(&self, kept: i64, count: usize) -> Vec<i64> {
        let (start, by) = (i128::from(self.steps.start()), i128::from(self.steps.by()));
        let last = i128::from(kept).saturating_add(start).saturating_sub(by);
        let back = (0..count)
            .rev()
            .filter_map(|back| i128::try_from(back).ok());
        let numbers = back.map(|back| last.saturating_sub(back.saturating_mul(by)));
        numbers.map(narrowed).collect()
    }

    /// How much more is to be kept where none was given yet, for all numbers
    /// to come after `number`; `None` when they do anyway.
    #[must_use]
    pub fn past(&self, number: i64) -> Option<i64> {
        let by = i128::from(self.steps.by());
        let ahead = i128::from(number).saturating_sub(self.steps.start().into());
        let whole = ahead.checked_div(by)?;
        let is_between = ahead.checked_rem(by)? != 0;
        let is_ahead = ahead.signum() == by.signum() || ahead == 0;
        let given = whole.saturating_add(if is_between { 2 } else { 1 });
        is_ahead.then(|| narrowed(given.saturating_mul(by)))
    }

    /// What is to be kept of it where this was `kept`, for the numbers after the last that was
    /// given to go on by the steps of `now` instead. The number that `kept` has last, when `now`
    /// never has that.
    pub(crate) fn onto(&self, now: &Self, kept: i64) -> Result<i64, i64> {
        let next = i128::from(kept).saturating_add(self.steps.start().into());
        let last = next.saturating_sub(self.steps.by().into());
        let (last, next) = if kept == 0 || !self.admits(narrowed(last)) {
            // None was given yet, or it began anew.
            (next, next)
        } else {
            (last, last.saturating_add(now.steps.by().into()))
        };
        let last = narrowed(last);
        if !now.admits(last) {
            return Err(last);
        }
        Ok(narrowed(next.saturating_sub(now.steps.start().into())))
    }

    /// The one of `numbers` that it comes to last.
    #[must_use]
    pub fn last_of(&self, numbers: impl Iterator<Item = i64>) -> Option<i64> {
        if self.steps.by().is_negative() {
            numbers.min()
        } else {
            numbers.max()
        }
    }

    /// Whether it may be set to `number`.
    #[must_use]
    pub const fn admits(&self, number: i64) -> bool {
        self.steps.least() <= number && number <= self.steps.most()
    }

    /// Appends `is_kept u8 | (version u64 | owner since u64) | steps`.
    pub(super) fn encode(&self, out: &mut Vec<u8>) {
        out.push(u8::from(self.is_kept()));
        match self.of {
            Of::Itself(version) => out.extend_from_slice(&version.to_le_bytes()),
            Of::Column(rows, property, since) => {
                encode_owner((rows, property), out);
                out.extend_from_slice(&since.encode());
            }
        }
        encode_steps(self.steps, out);
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let of = if choice(reader, [false, true])? {
            Of::Itself(reader.read()?)
        } else {
            let (rows, property) = decode_owner(reader)?;
            Of::Column(rows, property, Mark::read(reader)?)
        };
        let steps = decode_steps(reader)?;
        Ok(Self { of, steps })
    }
}

/// Appends `rows u8 | label u16 | property u16`.
fn encode_owner((rows, property): Owner, out: &mut Vec<u8>) {
    out.push(rows.tag());
    out.extend_from_slice(&rows.number().to_le_bytes());
    out.extend_from_slice(&property.get().to_le_bytes());
}

/// Takes what [`encode_owner`] appended off the front of `reader`.
fn decode_owner(reader: &mut Reader<'_>) -> Result<Owner, DecodeError> {
    let rows = Rows::of(reader.read()?, reader.read()?);
    let property = PropertyId::new(reader.read()?);
    Ok((rows.ok_or(DecodeError::Invalid)?, property))
}

/// `number`, or the nearest that there is of 64 bits.
fn narrowed(number: i128) -> i64 {
    let end = if number.is_negative() {
        i64::MIN
    } else {
        i64::MAX
    };
    i64::try_from(number).unwrap_or(end)
}

/// Appends `start i64 | by i64 | least i64 | most i64`.
pub(super) fn encode_steps(steps: Steps, out: &mut Vec<u8>) {
    for number in [steps.start(), steps.by(), steps.least(), steps.most()] {
        out.extend_from_slice(&number.to_le_bytes());
    }
}

/// Takes what [`encode_steps`] appended off the front of `reader`.
pub(super) fn decode_steps(reader: &mut Reader<'_>) -> Result<Steps, DecodeError> {
    let mut number = || reader.read::<u64>().map(u64::cast_signed);
    let (start, by) = (number()?, number()?);
    let steps = Steps::new(start, by, number()?, number()?);
    steps.map_err(|_| DecodeError::Invalid)
}

/// A sequence that is there by itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Separate {
    kind: Source<ValueType>,
    sequence: Sequence,
    owner: Option<Owner>,
}

impl Separate {
    /// One of numbers of `kind` that counts by `steps`, which is to belong to
    /// `owner`.
    pub(crate) const fn new(kind: Source<ValueType>, steps: Steps, owner: Option<Owner>) -> Self {
        let of = Of::Itself(0);
        Self {
            kind,
            sequence: Sequence { of, steps },
            owner,
        }
    }

    /// It, where it counts by `steps`, numbers of the type `kind` if that is given.
    pub(super) fn stepping(&self, kind: Option<&Source<ValueType>>, steps: Steps) -> Self {
        let kind = kind.unwrap_or(&self.kind);
        Self::new(kind.clone(), steps, self.owner)
    }

    /// The type of its numbers.
    #[must_use]
    pub fn kind(&self) -> &ValueType {
        &self.kind
    }

    /// What gives them.
    #[must_use]
    pub const fn sequence(&self) -> Sequence {
        self.sequence
    }

    /// The column that it belongs to.
    #[must_use]
    pub const fn owner(&self) -> Option<Owner> {
        self.owner
    }

    /// Whether it goes with `property` of the table of `rows`, or with that
    /// without one.
    fn goes_with(&self, rows: Rows, property: Option<PropertyId>) -> bool {
        self.owner.is_some_and(|(of, column)| {
            of == rows && property.is_none_or(|property| property == column)
        })
    }
}

/// The sequences that are there by themselves, no two of names that differ in
/// the case of their ASCII letters alone.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Sequences(BTreeMap<Name, Separate>);

impl Sequences {
    /// Each, with its name.
    pub(super) fn iter(&self) -> impl Iterator<Item = (&Name, &Separate)> {
        self.0.iter()
    }

    /// The one called `name`.
    pub(super) fn named(&self, name: &Name) -> Option<(&Name, &Separate)> {
        let folded = name.folded();
        self.iter().find(|(other, _)| other.folded() == folded)
    }

    /// What is said of `sequence`, if it is one of these.
    pub(super) fn found(&self, sequence: Sequence) -> Option<&Separate> {
        let mut all = self.0.values();
        all.find(|separate| separate.sequence == sequence)
    }

    /// Those among `sequences` alone.
    pub(super) fn only(&self, sequences: &BTreeSet<Sequence>) -> Self {
        let mut fewer = self.clone();
        fewer
            .0
            .retain(|_, separate| sequences.contains(&separate.sequence));
        fewer
    }

    /// The rows that `sequences` number, whether these are among them or are
    /// each the own one of a column.
    pub(super) fn rows_of(&self, sequences: &BTreeSet<Sequence>) -> BTreeSet<Rows> {
        let owner = |sequence: &Sequence| match sequence.of {
            Of::Column(rows, ..) => Some(rows),
            Of::Itself(_) => self.found(*sequence)?.owner.map(|(rows, _)| rows),
        };
        sequences.iter().filter_map(owner).collect()
    }

    /// These without those that go with `property` of the table of `rows`, or
    /// with all of that without one.
    pub(super) fn without_those_of(&self, rows: Rows, property: Option<PropertyId>) -> Self {
        let mut fewer = self.clone();
        fewer
            .0
            .retain(|_, separate| !separate.goes_with(rows, property));
        fewer
    }

    /// These and `separate`, called `name`, of the catalog of `version`.
    pub(super) fn with(&self, name: &Name, separate: &Separate, version: u64) -> Self {
        let mut more = self.clone();
        let mut separate = separate.clone();
        separate.sequence.of = Of::Itself(version);
        let _none = more.0.insert(name.clone(), separate);
        more
    }

    /// These, where the one called `name` belongs to `owner`; `None` when it is not
    /// there.
    pub(super) fn owned(&self, name: &Name, owner: Option<Owner>) -> Option<Self> {
        let (name, _) = self.named(name)?;
        let mut next = self.clone();
        if let Some(separate) = next.0.get_mut(name) {
            separate.owner = owner;
        }
        Some(next)
    }

    /// These, where the one called `name` is called `now`.
    pub(super) fn recalled(&self, name: &Name, now: &Name) -> Self {
        let mut next = self.clone();
        if let Some(separate) = next.0.remove(name) {
            let _none = next.0.insert(now.clone(), separate);
        }
        next
    }

    /// These, where those that belong to the first column belong to the second.
    pub(super) fn handed(&self, [before, now]: [Owner; 2]) -> Self {
        let mut next = self.clone();
        for separate in next.0.values_mut() {
            if separate.owner == Some(before) {
                separate.owner = Some(now);
            }
        }
        next
    }

    /// These without the one called `name`.
    pub(super) fn without(&self, name: &Name) -> Self {
        let mut fewer = self.clone();
        fewer.0.retain(|other, _| other != name);
        fewer
    }

    /// Those that go with `property` of the table of `rows`, or with all of
    /// that without one.
    pub(super) fn going_with(
        &self,
        rows: Rows,
        property: Option<PropertyId>,
    ) -> impl Iterator<Item = (&Name, &Separate)> {
        self.iter()
            .filter(move |(_, separate)| separate.goes_with(rows, property))
    }

    /// Those that belong to a column that is `visible`.
    pub(super) fn seen(&self, visible: &Visible) -> Self {
        let is_seen = |separate: &Separate| {
            separate.owner.is_some_and(|(rows, property)| {
                rows.are_seen(visible) && rows.are_shown(visible, property)
            })
        };
        let seen = self.iter().filter(|(_, separate)| is_seen(separate));
        Self(
            seen.map(|(name, separate)| (name.clone(), separate.clone()))
                .collect(),
        )
    }

    /// Appends `count u32 | (name | type | sequence | has_owner u8 owner?)*`, the
    /// names ascending.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        put_count(out, self.0.len())?;
        for (name, separate) in self.iter() {
            name.encode(out)?;
            separate.kind.encode(out)?;
            separate.sequence.encode(out);
            out.push(u8::from(separate.owner.is_some()));
            if let Some(owner) = separate.owner {
                encode_owner(owner, out);
            }
        }
        Ok(())
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut sequences = Self::default();
        for _ in 0..reader.read::<u32>()? {
            let name = Name::decode(reader)?;
            let separate = Separate {
                kind: Source::decode(reader)?,
                sequence: Sequence::decode(reader)?,
                owner: if choice(reader, [false, true])? {
                    Some(decode_owner(reader)?)
                } else {
                    None
                },
            };
            let last = sequences.0.last_key_value();
            let is_sorted = last.is_none_or(|(last, _)| *last < name);
            if !(is_sorted && separate.sequence.is_kept()) {
                return Err(DecodeError::Invalid);
            }
            let _none = sequences.0.insert(name, separate);
        }
        Ok(sequences)
    }
}

#[cfg(test)]
mod tests {
    use leaph_sql::schema::Steps;

    use super::{Of, Resume, Sequence};

    fn counting(start: i64, by: i64) -> Sequence {
        Sequence {
            of: Of::Itself(1),
            steps: Steps::new(start, by, -100, 100).unwrap(),
        }
    }

    #[test]
    fn a_sequence_passes_the_numbers_that_are_there() {
        for (start, by, number, wanted) in [
            (1, 1, 5, Some(5)),
            (1, 1, 1, Some(1)),
            (1, 1, 0, None),
            (1, 3, 4, Some(6)),
            (1, 3, 5, Some(9)),
            (1, 3, -5, None),
            (10, -5, 5, Some(-10)),
            (10, -5, 4, Some(-15)),
            (10, -5, 10, Some(-5)),
            (10, -5, 11, None),
        ] {
            let past = counting(start, by).past(number);
            assert_eq!(past, wanted, "{start} by {by} past {number}");
        }
    }

    #[test]
    fn a_sequence_of_other_steps_goes_on_from_the_last_number() {
        let given = |of: Sequence, number| of.kept(number, Resume::With) + of.steps().by();
        for (before, now, last, wanted) in [
            ((1, 1), (1, 5), Some(3), 8),
            ((1, 1), (50, 5), Some(3), 8),
            ((7, -2), (7, 3), Some(1), 4),
            ((1, 1), (1, 5), None, 1),
            ((4, 1), (50, 5), None, 4),
            ((1, 1), (1, 1), Some(100), 101),
            // As if it had given the one before the least.
            ((1, 7), (1, 5), Some(-105), -98),
        ] {
            let [before, now] = [before, now].map(|(start, by)| counting(start, by));
            let kept = last.map_or(0, |last| given(before, last));
            let onto = before.onto(&now, kept);
            let next = onto.map(|goes_on| goes_on + now.steps().start());
            assert_eq!(next, Ok(wanted), "{before:?} to {now:?} after {last:?}");
        }
        // What was given last is more than it may ever give now.
        let less = Steps::new(1, 5, -100, 50).map(|steps| Sequence {
            of: Of::Itself(1),
            steps,
        });
        let before = counting(1, 1);
        assert_eq!(before.onto(&less.unwrap(), given(before, 51)), Err(51));
    }

    #[test]
    fn the_last_number_is_the_farthest_on_the_way() {
        let numbers = || [4, -9, 12].into_iter();
        assert_eq!(counting(1, 2).last_of(numbers()), Some(12));
        assert_eq!(counting(1, -2).last_of(numbers()), Some(-9));
        assert_eq!(counting(1, 2).last_of(std::iter::empty()), None);
    }

    #[test]
    fn what_is_kept_goes_no_farther_than_there_are_numbers() {
        for (start, number, wanted) in [
            (-5, i64::MAX, i64::MAX),
            (5, i64::MIN, i64::MIN),
            (5, 2, -3),
            (5, 5, 0),
        ] {
            let kept = counting(start, 1).kept(number, Resume::With);
            assert_eq!(kept, wanted, "{number} from {start}");
        }
    }
}
