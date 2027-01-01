//! What can go wrong between typed data and the bytes it is kept as.

use crate::format::Format;

/// Why bytes are not the key or value a map's types say they are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Malformed {
    /// They end before the part they encode does.
    #[error("they end too soon")]
    Truncated,
    /// Bytes are left after the key's last part.
    #[error("bytes are left after the last part")]
    Trailing,
    /// A zero byte in an escaped part is followed by neither the end of
    /// the part nor an escaped zero.
    #[error("a zero byte is escaped wrongly")]
    Escape,
    /// The key does not start with its map's prefix.
    #[error("the key lies outside its map")]
    Outside,
    /// Text that is not UTF-8.
    #[error("text that is not UTF-8")]
    Utf8,
    /// A number that is not one in decimal, or does not fit its type.
    #[error("not an integer in decimal that fits")]
    Integer,
    /// A truth value that is neither 0 nor 1.
    #[error("not a truth value")]
    Truth,
    /// A node's id with a reserved bit set.
    #[error("not a node's id")]
    Node,
    /// A record whose properties are out of order, or whose values do not
    /// lie one after another to its end.
    #[error("not a record")]
    Record,
    /// A value that says its format in a way that no one writes.
    #[error("not the mark of a format")]
    Mark,
    /// A value of a format that its map does not know how to read, or to
    /// write.
    #[error("the map does not know format {0}")]
    Format(Format),
    /// A value of a structure that an app makes, which is of a version that
    /// the app does not bring the structure to.
    #[error("the scope of the structure says no upgrade to the version it is of")]
    Unsaid,
}

/// A record of more properties, or of longer values, than one keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a record keeps 32767 properties and 4 GiB of values at most")]
#[non_exhaustive]
pub struct TooLarge;
