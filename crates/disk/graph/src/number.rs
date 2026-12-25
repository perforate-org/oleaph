//! Who chooses the numbers of labels and properties.
//!
//! A graph knows a label or a property by its number alone. The numbers below
//! [`FIRST_NAMED`] are for the programs that number theirs themselves, as the
//! constants of a typed graph do. Those from there on go to names, and what
//! goes by a name may have a record, an entry in an index or a table beside
//! the graph: only who keeps those too changes what has one.

/// The first number of a label or a property that goes by a name.
pub const FIRST_NAMED: u16 = 1 << 15;

/// Whether what goes by `number` has a name, or may be given one that no
/// program chose.
#[must_use]
pub const fn is_named(number: u16) -> bool {
    number >= FIRST_NAMED
}
