//! The numbers that objects are known by.
//!
//! What a catalog declares has a number of its own there, and is known by
//! that: whoever asks, and whenever, is told the same.

use std::collections::BTreeSet;

use oleaph_gql::{IndexId, Rows, Value};

use crate::cell::Cell;

/// An `oid`, by which `PostgreSQL` knows an object.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Oid(u32);

/// What is declared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sort {
    /// A table.
    Table,
    /// The type of the rows of a table, and that of arrays of them.
    Row,
    /// What sees to it that no two rows have the same in a column.
    Constraint,
    /// What a column has where a row says nothing of it.
    Filling,
    /// What numbers the rows of a table.
    Sequence,
    /// What has the ends of an edge be rows of other tables.
    Reference,
    /// What each row of a table meets.
    Condition,
    /// What is done before a row of a table is written.
    Trigger,
}

impl Sort {
    /// What the numbers of the sort begin with: 3 is for indexes, which are
    /// known by their own numbers.
    const fn tag(self) -> u32 {
        match self {
            Self::Table => 1,
            Self::Row => 2,
            Self::Constraint => 4,
            Self::Filling => 5,
            Self::Sequence => 6,
            Self::Reference => 7,
            Self::Condition => 8,
            Self::Trigger => 11,
        }
    }
}

/// What sequences that are there by themselves, views and types begin
/// with: `PostgreSQL` has none of these for its own.
const SINCE: u32 = 1 << 27;

/// How many of those there may be. The types of arrays of the last come after
/// them all.
const MOST: u32 = 1 << 26;

/// What labels begin with.
const LABEL: u32 = 9 << 28;

/// What indexes begin with.
const INDEX: u32 = 3;

/// What policies begin with.
const POLICY: u32 = 9;

/// What the rules of domains begin with.
const RULE: u32 = 10;

/// What the numbers of roles begin at, which are below those of all sorts and
/// above those that `PostgreSQL` gives by itself.
const ROLES: u32 = 1 << 27;

/// The numbers of an enumerated type and of the type of its arrays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Labelled(Oid);

impl Labelled {
    /// Those of the type that is there since the catalog of `version`; `None` when
    /// there have been too many changes to tell it from others.
    #[must_use]
    pub fn since(version: u64) -> Option<Self> {
        Oid::since(version).map(Self)
    }

    /// That of the type itself.
    #[must_use]
    pub const fn one(self) -> u32 {
        self.0.0
    }

    /// That of the type of its arrays.
    #[must_use]
    pub const fn many(self) -> u32 {
        self.0.0.saturating_add(MOST)
    }

    /// Those where `number` is one of the two.
    #[must_use]
    pub fn having(number: u32) -> Option<Self> {
        let nth = number.checked_sub(SINCE)?;
        (nth < 2 * MOST).then(|| Self(Oid(SINCE.saturating_add(nth % MOST))))
    }
}

impl Oid {
    /// None.
    pub(crate) const NONE: Self = Self(0);

    /// `record`: the type of rows of which nothing is known before a statement says it.
    pub(crate) const RECORD: Self = Self(2249);

    /// `trigger`: what a function returns that triggers call.
    pub(crate) const TRIGGER: Self = Self(2279);

    /// The one that `PostgreSQL` knows something by itself.
    pub(crate) const fn new(number: u32) -> Self {
        Self(number)
    }

    /// That of the `nth` of `sort` that the table of `rows` has: four bits
    /// that say the sort, 17 for the table and 11 for which it is. `None`
    /// when there are more than that.
    pub(crate) fn of(sort: Sort, rows: Rows, nth: usize) -> Option<Self> {
        let nth = u32::try_from(nth).ok().filter(|nth| *nth < 1 << 11)?;
        let table = match rows {
            Rows::Nodes(label) => u32::from(label.id()),
            Rows::Edges(label) => u32::from(label.id()).saturating_add(1 << 16),
        };
        let table = (table << 11).saturating_add(nth);
        Some(Self((sort.tag() << 28).saturating_add(table)))
    }

    /// That of the index `id`; `None` when there have been too many.
    pub(crate) fn of_index(id: IndexId) -> Option<Self> {
        Self::numbered(INDEX, id.get())
    }

    /// That of the `nth` policy of all that there are; `None` when that are too
    /// many.
    pub(crate) fn of_policy(nth: usize) -> Option<Self> {
        Self::numbered(POLICY, u32::try_from(nth).ok()?)
    }

    /// That of the `nth` rule of all that domains have; `None` when that are too many.
    pub(crate) fn of_rule(nth: usize) -> Option<Self> {
        Self::numbered(RULE, u32::try_from(nth).ok()?)
    }

    /// That of what has `number` among all that begin with `tag`.
    fn numbered(tag: u32, number: u32) -> Option<Self> {
        (number < 1 << 28).then(|| Self((tag << 28).saturating_add(number)))
    }

    /// That of the role called `name`, which is none of `others`.
    ///
    /// It is made of the name, so that another who comes or goes changes it
    /// as good as never.
    pub(crate) fn of_role(name: &str, others: &BTreeSet<Self>) -> Self {
        // FNV-1a.
        let hash = name.bytes().fold(0x811c_9dc5_u32, |hash, byte| {
            (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
        });
        let within = |more| hash.wrapping_add(more) & (ROLES - 1);
        let numbers = (0..ROLES).map(|more| Self(ROLES.saturating_add(within(more))));
        let mut free = numbers.filter(|number| !others.contains(number));
        // There are never as many.
        free.next().unwrap_or(Self::NONE)
    }

    /// That of the sequence that is there by itself, of the view, or of the
    /// enumerated type, since the catalog of `version`, which had nothing else
    /// new; `None` when there have been too many of those.
    pub(crate) fn since(version: u64) -> Option<Self> {
        let version = u32::try_from(version).ok()?;
        (version < MOST).then(|| Self(SINCE.saturating_add(version)))
    }

    /// That of the type of arrays of the enumerated type since the catalog of
    /// `version`.
    pub(crate) fn arrays(version: u64) -> Option<Self> {
        Labelled::since(version).map(|of| Self(of.many()))
    }

    /// Those of all labels, one after another. A label is known by its text, and
    /// nothing else tells of its number: that may be another later.
    pub(crate) fn labels() -> impl Iterator<Item = Self> {
        (LABEL..).map(Self)
    }

    /// It as a number.
    pub(crate) const fn get(self) -> u32 {
        self.0
    }
}

impl Cell for Oid {
    fn cell(self) -> Value {
        Value::Uint32(self.0)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use lara_graph::{EdgeLabel, NodeLabel};
    use oleaph_gql::Rows;

    use super::{Labelled, Oid, Sort};

    #[test]
    fn an_index_has_the_number_of_no_other_sort() {
        let most = (1 << 28) - 1;
        let numbered = |number| Oid::numbered(super::INDEX, number);
        assert_eq!(numbered(0), Some(Oid::new(0x3000_0000)));
        assert_eq!(numbered(most), Some(Oid::new(0x3fff_ffff)));
        assert_eq!(numbered(most + 1), None);
        assert_eq!(Oid::of_policy(1), Some(Oid::new(0x9000_0001)));
        assert_eq!(Oid::of_rule(1), Some(Oid::new(0xa000_0001)));
    }

    #[test]
    fn a_role_has_a_number_of_its_own() {
        let mut taken = BTreeSet::new();
        let ann = Oid::of_role("ann", &taken);
        assert_eq!(ann, Oid::of_role("ann", &taken), "it stays");
        assert_ne!(ann, Oid::of_role("bob", &taken));
        assert_eq!(ann, Oid::new(0x0d29_cc18), "by the hash of its name");
        let _new = taken.insert(ann);
        let next = Oid::of_role("ann", &taken);
        assert_eq!(next.get() >> 27, 1, "{next:?}");
        assert_ne!(next, ann);
    }

    #[test]
    fn a_view_has_the_number_of_no_other_sort() {
        assert_eq!(Oid::since(0), Some(Oid::new(0x0800_0000)));
        let most = (1 << 26) - 1;
        assert_eq!(Oid::since(most), Some(Oid::new(0x0bff_ffff)));
        assert_eq!(Oid::since(most + 1), None);
        assert_eq!(Oid::arrays(0), Some(Oid::new(0x0c00_0000)));
        assert_eq!(Oid::arrays(most), Some(Oid::new(0x0fff_ffff)));
        assert_eq!(Oid::arrays(most + 1), None);
        assert_eq!(Oid::labels().next(), Some(Oid::new(0x9000_0000)));
    }

    #[test]
    fn an_enumerated_type_is_known_by_either_of_its_numbers() {
        let most = (1 << 26) - 1;
        for version in [0, 7, most] {
            let of = Labelled::since(version).unwrap();
            assert_eq!(Some(Oid::new(of.one())), Oid::since(version));
            assert_eq!(Some(Oid::new(of.many())), Oid::arrays(version));
            for number in [of.one(), of.many()] {
                assert_eq!(Labelled::having(number), Some(of), "{version}");
            }
        }
        for number in [0, 25, 0x07ff_ffff, 0x1000_0000] {
            assert_eq!(Labelled::having(number), None, "{number}");
        }
    }

    #[test]
    fn no_two_objects_have_the_same_number() {
        let sorts = [
            Sort::Table,
            Sort::Row,
            Sort::Constraint,
            Sort::Filling,
            Sort::Sequence,
            Sort::Reference,
        ];
        let tables = [0, 1, u16::MAX].map(|label| {
            [
                Rows::Nodes(NodeLabel::new(label)),
                Rows::Edges(EdgeLabel::new(label)),
            ]
        });
        let tables = tables.as_flattened();
        let each = sorts.iter().flat_map(|sort| {
            let tables = tables.iter();
            tables.flat_map(move |rows| [0, 1, 2047].map(|nth| Oid::of(*sort, *rows, nth)))
        });
        let all: Vec<_> = each.map(Option::unwrap).collect();
        // Clients read it as a number that has a sign, too.
        assert!(all.iter().all(|oid| i32::try_from(oid.get()).is_ok()));
        assert!(all.iter().all(|oid| oid.get() >> 28 != super::INDEX));
        let own: BTreeSet<_> = all.iter().collect();
        assert_eq!(own.len(), all.len());
        assert_eq!(Oid::of(Sort::Table, tables[0], 2048), None);
    }
}
