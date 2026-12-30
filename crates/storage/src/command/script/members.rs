//! Keys counted under a head, as a Redis hash's fields are: each member
//! is a key of its own under a common prefix, and the head holds how
//! many there are and how long they live.
//!
//! A member reads as nothing unless the head is there, so a head that
//! expires or is removed takes its members with it at once, whatever
//! keys they leave behind; a write that brings the head back clears
//! those first. A write to a member writes the head too, so a script
//! that watches the head sees every change to the members.

pub(super) mod list;
pub(super) mod pick;
pub(super) mod scores;

use oleaph_codec::{DecodeError, Reader, put_bytes};

use super::{Bounds, Left, When, integer, put_add, read_add, read_when, when_tag};
use crate::across::Deadline;
use crate::command::txn::KeyRange;
use crate::error::{Error, Result};
use crate::lifetime::Lifetime;
use crate::outcome::Failure;
use crate::span::Prefix;

/// The keys counted under a head: those that start with the head and a
/// zero byte, so they lie just after it, one per name.
///
/// ```
/// use oleaph_storage::Members;
///
/// let fields = Members::new("player:1");
/// assert_eq!(fields.member(b"gold").key(), b"player:1\0gold");
/// assert_eq!(fields.end(), b"player:1\x01");
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Members {
    head: Vec<u8>,
    prefix: Vec<u8>,
}

/// What follows the head in every member's key.
const BELOW: u8 = 0x00;

impl Members {
    /// The keys counted in `head`.
    #[must_use]
    pub fn new(head: impl Into<Vec<u8>>) -> Self {
        let head = head.into();
        let prefix = [head.as_slice(), &[BELOW]].concat();
        Self { head, prefix }
    }

    /// The key that holds the count.
    #[must_use]
    pub fn head(&self) -> &[u8] {
        &self.head
    }

    /// What every member's key starts with.
    #[must_use]
    pub fn prefix(&self) -> &[u8] {
        &self.prefix
    }

    /// The member named `name`.
    #[must_use]
    pub fn member(&self, name: &[u8]) -> Member {
        Member {
            key: [self.prefix.as_slice(), name].concat(),
            members: self.clone(),
        }
    }

    /// The first key after every member's.
    #[must_use]
    pub fn end(&self) -> Vec<u8> {
        [self.head.as_slice(), &[BELOW.saturating_add(1)]].concat()
    }

    /// Every member's key, as a range.
    pub(crate) fn range(&self) -> KeyRange {
        KeyRange::new(
            std::ops::Bound::Included(&self.prefix),
            std::ops::Bound::Excluded(&self.end()),
        )
    }

    /// The same, of `area`.
    pub(super) fn under(&self, area: &Prefix) -> Self {
        Self::new(area.key(self.head()))
    }

    /// Appends the head, length prefixed.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        put_bytes(out, &self.head).map_err(Error::too_large)
    }

    /// Reads what [`Members::encode`] wrote.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self::new(reader.bytes()?))
    }

    /// Reads what [`Members::encode`] wrote, which must have `head`.
    pub(super) fn decode_headed(reader: &mut Reader<'_>, head: &[u8]) -> Result<Self, DecodeError> {
        let members = Self::decode(reader)?;
        if members.head != head {
            return Err(DecodeError::Invalid);
        }
        Ok(members)
    }
}

/// One member of [`Members`]: its key, which starts with their prefix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    members: Members,
    key: Vec<u8>,
}

impl Member {
    /// The members it is one of.
    #[must_use]
    pub const fn members(&self) -> &Members {
        &self.members
    }

    /// Its key.
    #[must_use]
    pub fn key(&self) -> &[u8] {
        &self.key
    }

    /// Its name: the key past the prefix.
    #[must_use]
    pub fn name(&self) -> &[u8] {
        self.key
            .get(self.members.prefix.len()..)
            .unwrap_or_default()
    }

    /// The same, of `area`.
    pub(super) fn under(&self, area: &Prefix) -> Self {
        self.members().under(area).member(self.name())
    }

    /// Appends the members and the name.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        self.members.encode(out)?;
        put_bytes(out, self.name()).map_err(Error::too_large)
    }

    /// Reads what [`Member::encode`] wrote, which must have `key`.
    pub(super) fn decode(reader: &mut Reader<'_>, key: &[u8]) -> Result<Self, DecodeError> {
        let members = Members::decode(reader)?;
        let member = members.member(reader.bytes()?);
        if member.key != key {
            return Err(DecodeError::Invalid);
        }
        Ok(member)
    }
}

/// What an [`Op::Member`](super::Op::Member) does to its member, as the
/// operation of the same name does to a key: it answers as that one does.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Act {
    /// Reads it: [`Op::Get`](super::Op::Get).
    Get,
    /// Writes `value` to it when it holds what `when` asks:
    /// [`Op::Put`](super::Op::Put), lasting.
    Put {
        /// The new value.
        value: Vec<u8>,
        /// When it writes.
        when: When,
    },
    /// Removes it: [`Op::Take`](super::Op::Take).
    Take,
    /// Adds `by` to the integer it holds: [`Op::Add`](super::Op::Add).
    Add {
        /// How much to add.
        by: i64,
        /// The range the sum must stay in.
        within: Bounds,
    },
}

const ACT_GET: u8 = 1;
const ACT_PUT: u8 = 2;
const ACT_TAKE: u8 = 3;
const ACT_ADD: u8 = 4;

impl Act {
    /// Appends `get 1 | put 2 when u8 value | take 3 | add 4 by least most`.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        match self {
            Self::Get => out.push(ACT_GET),
            Self::Put { value, when } => {
                out.push(ACT_PUT);
                out.push(when_tag(*when));
                put_bytes(out, value).map_err(Error::too_large)?;
            }
            Self::Take => out.push(ACT_TAKE),
            Self::Add { by, within } => {
                out.push(ACT_ADD);
                put_add(out, *by, *within);
            }
        }
        Ok(())
    }

    /// Reads what [`Act::encode`] wrote.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(match reader.read::<u8>()? {
            ACT_GET => Self::Get,
            ACT_PUT => {
                let when = read_when(reader)?;
                Self::Put {
                    value: reader.bytes()?.to_vec(),
                    when,
                }
            }
            ACT_TAKE => Self::Take,
            ACT_ADD => {
                let (by, within) = read_add(reader)?;
                Self::Add { by, within }
            }
            other => return Err(DecodeError::Tag(other)),
        })
    }
}

/// The head of members, as a script finds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Head {
    /// There, counting this many members and living so long.
    Alive(u64, Lifetime),
    /// Not there, maybe leaving keys of members behind.
    Gone,
}

impl Head {
    /// How long it lives, and so its members: lasting when it is not
    /// there, as a head a write brings back.
    pub(super) const fn lifetime(self) -> Lifetime {
        match self {
            Self::Alive(_, lifetime) => lifetime,
            Self::Gone => Lifetime::Lasting,
        }
    }

    /// The head `held` at `now`: [`Failure::NotInteger`] when what it
    /// holds is not a count.
    pub(super) fn of(
        key: &[u8],
        held: Option<&(Vec<u8>, Lifetime)>,
        now: Deadline,
    ) -> Result<Self, Failure> {
        match held.filter(|(_, lifetime)| lifetime.lives_at(now)) {
            None => Ok(Self::Gone),
            Some((value, lifetime)) => integer(value)
                .and_then(|count| u64::try_from(count).ok())
                .map(|count| Self::Alive(count, *lifetime))
                .ok_or_else(|| Failure::NotInteger(key.to_vec())),
        }
    }

    /// What the head is left as once a member went from `was` to `left`:
    /// `None` when that leaves it as it is.
    pub(super) fn after(
        self,
        was: Presence,
        left: &Left,
        key: &[u8],
    ) -> Result<Option<Left>, Failure> {
        let now = match left {
            Left::Untouched => return Ok(None),
            Left::Set(..) => Presence::Here,
            Left::Removed => Presence::Missing,
        };
        let (count, lifetime) = match self {
            Self::Alive(count, lifetime) => (count, lifetime),
            Self::Gone => (0, Lifetime::Lasting),
        };
        let count = match (was, now) {
            (Presence::Missing, Presence::Here) => count.checked_add(1),
            (Presence::Here, Presence::Missing) => count.checked_sub(1),
            (Presence::Here, Presence::Here) | (Presence::Missing, Presence::Missing) => {
                Some(count)
            }
        }
        .ok_or_else(|| Failure::Overflow(key.to_vec()))?;
        Ok(Some(match (count, self) {
            (0, Self::Alive(..)) => Left::Removed,
            (0, Self::Gone) => return Ok(None),
            (count, _) => Left::Set(count.to_string().into_bytes(), lifetime),
        }))
    }
}

/// Whether a member holds a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Presence {
    /// It does.
    Here,
    /// It does not.
    Missing,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn members_lie_just_after_their_head() {
        let members = Members::new("h");
        let member = members.member(b"gold");
        assert_eq!(member.key(), b"h\0gold");
        assert_eq!(member.name(), b"gold");
        assert_eq!(member.members().head(), b"h");
        assert_eq!(members.prefix(), b"h\0");
        assert_eq!(members.end(), b"h\x01");
        let range = members.range();
        assert!(range.contains(b"h\0") && range.contains(b"h\0\xff\xff"));
        assert!(!range.contains(b"h") && !range.contains(b"h\x01"));
    }

    #[test]
    fn a_head_counts_what_its_members_hold() {
        let now = Deadline::from_millis(5);
        let held = |value: &str, ends: u64| {
            (
                value.as_bytes().to_vec(),
                Lifetime::Until(Deadline::from_millis(ends)),
            )
        };
        assert_eq!(Head::of(b"h", None, now), Ok(Head::Gone));
        assert_eq!(
            Head::of(b"h", Some(&held("2", 5)), now),
            Ok(Head::Gone),
            "expired"
        );
        let alive = Head::of(b"h", Some(&held("2", 6)), now).unwrap();
        assert_eq!(
            alive,
            Head::Alive(2, Lifetime::Until(Deadline::from_millis(6)))
        );
        assert_eq!(
            Head::of(b"h", Some(&held("-1", 6)), now),
            Err(Failure::NotInteger(b"h".to_vec()))
        );
        let set = Left::Set(Vec::new(), Lifetime::Lasting);
        let count = |left: Option<Left>| match left {
            Some(Left::Set(value, _)) => Some(value),
            Some(Left::Removed) => Some(b"none".to_vec()),
            Some(Left::Untouched) | None => None,
        };
        assert_eq!(
            count(alive.after(Presence::Missing, &set, b"h").unwrap()),
            Some(b"3".to_vec())
        );
        assert_eq!(
            count(alive.after(Presence::Here, &set, b"h").unwrap()),
            Some(b"2".to_vec())
        );
        assert_eq!(
            count(alive.after(Presence::Here, &Left::Removed, b"h").unwrap()),
            Some(b"1".to_vec())
        );
        assert_eq!(
            count(alive.after(Presence::Here, &Left::Untouched, b"h").unwrap()),
            None
        );
        let one = Head::Alive(1, Lifetime::Lasting);
        assert_eq!(
            count(one.after(Presence::Here, &Left::Removed, b"h").unwrap()),
            Some(b"none".to_vec())
        );
        assert_eq!(
            count(Head::Gone.after(Presence::Missing, &set, b"h").unwrap()),
            Some(b"1".to_vec())
        );
        assert_eq!(
            count(
                Head::Gone
                    .after(Presence::Missing, &Left::Removed, b"h")
                    .unwrap()
            ),
            None
        );
        assert_eq!(
            Head::Alive(0, Lifetime::Lasting)
                .after(Presence::Here, &Left::Removed, b"h")
                .map(count),
            Err(Failure::Overflow(b"h".to_vec()))
        );
    }
}
