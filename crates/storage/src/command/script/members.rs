//! Keys counted under a head, as a Redis hash's fields are: each member
//! is a key of its own under a common prefix, and the head holds how
//! many there are and how long they live.
//!
//! A member reads as nothing unless the head is there, so a head that
//! expires or is removed takes its members with it at once, whatever
//! keys they leave behind; a write that brings the head back clears
//! those first. A write to a member writes the head too, so a script
//! that watches the head sees every change to the members.

use oleaph_codec::{DecodeError, Reader, put_bytes};

use super::{Bounds, Left, When, integer, put_add, read_add, read_when, when_tag};
use crate::across::Deadline;
use crate::command::txn::KeyRange;
use crate::error::{Error, Result};
use crate::lifetime::Lifetime;
use crate::outcome::Failure;

/// The keys counted under a head: those that start with a prefix the
/// head does not.
///
/// ```
/// use oleaph_storage::Members;
///
/// let fields = Members::new("h:player", "f:player:").unwrap();
/// assert_eq!(fields.member(b"gold").key(), b"f:player:gold");
/// assert!(Members::new("f:player:head", "f:player:").is_none());
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Members {
    head: Vec<u8>,
    prefix: Vec<u8>,
}

impl Members {
    /// The keys that start with `prefix`, counted in `head`; `None` when
    /// the prefix is empty or the head starts with it.
    #[must_use]
    pub fn new(head: impl Into<Vec<u8>>, prefix: impl Into<Vec<u8>>) -> Option<Self> {
        let (head, prefix) = (head.into(), prefix.into());
        (!prefix.is_empty() && !head.starts_with(&prefix)).then_some(Self { head, prefix })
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

    /// The first key after every member's, or `None` when none comes
    /// after them.
    #[must_use]
    pub fn end(&self) -> Option<Vec<u8>> {
        let last = self.prefix.iter().rposition(|&byte| byte != u8::MAX)?;
        let mut end = self.prefix.get(..=last)?.to_vec();
        let byte = end.last_mut()?;
        *byte = byte.checked_add(1)?;
        Some(end)
    }

    /// Every member's key, as a range.
    pub(crate) fn range(&self) -> KeyRange {
        let end = self.end();
        KeyRange::new(
            std::ops::Bound::Included(&self.prefix),
            end.as_deref()
                .map_or(std::ops::Bound::Unbounded, std::ops::Bound::Excluded),
        )
    }

    /// Appends the head and the prefix, length prefixed.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        put_bytes(out, &self.head).map_err(Error::too_large)?;
        put_bytes(out, &self.prefix).map_err(Error::too_large)
    }

    /// Reads what [`Members::encode`] wrote.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let head = reader.bytes()?.to_vec();
        let prefix = reader.bytes()?.to_vec();
        Self::new(head, prefix).ok_or(DecodeError::Invalid)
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
    fn members_end_after_their_prefix() {
        let members = |prefix: &[u8]| Members::new(b"h".to_vec(), prefix.to_vec()).unwrap();
        assert_eq!(members(b"f:").end(), Some(b"f;".to_vec()));
        assert_eq!(members(&[b'f', 0xFF, 0xFF]).end(), Some(b"g".to_vec()));
        assert_eq!(members(&[0xFF, 0xFF]).end(), None);
        assert!(Members::new("h", "").is_none(), "an empty prefix");
    }

    #[test]
    fn a_member_knows_its_name() {
        let member = Members::new("h", "f:").unwrap().member(b"gold");
        assert_eq!(member.name(), b"gold");
        assert_eq!(member.members().head(), b"h");
        assert_eq!(member.members().prefix(), b"f:");
    }

    #[test]
    fn a_head_counts_what_its_members_hold() {
        let now = Deadline::new(5);
        let held = |value: &str, ends: u64| {
            (
                value.as_bytes().to_vec(),
                Lifetime::Until(Deadline::new(ends)),
            )
        };
        assert_eq!(Head::of(b"h", None, now), Ok(Head::Gone));
        assert_eq!(
            Head::of(b"h", Some(&held("2", 5)), now),
            Ok(Head::Gone),
            "expired"
        );
        let alive = Head::of(b"h", Some(&held("2", 6)), now).unwrap();
        assert_eq!(alive, Head::Alive(2, Lifetime::Until(Deadline::new(6))));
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
