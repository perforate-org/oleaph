//! Lists: members of a head whose names are their places, so the keys
//! keep the members in list order. A head counts them, as any members'
//! does, and lives as long as they do.
//!
//! Places are `u64`, big endian. The first member goes in the middle, and
//! each pushed at an end goes a [`GAP`] past it, so a member put between
//! two others has room. When an end or a gap runs out, every member gets
//! a new place, [`GAP`] apart around the middle, in the same order.

use super::members::{Act, Head, Members};
use super::{Holding, Left, Overlay, When, member_ran};
use crate::across::Deadline;
use crate::command::txn::KeyRange;
use crate::outcome::{Answer, Failure};

/// How far apart members pushed at an end are placed.
pub(super) const GAP: u64 = 1 << 20;

/// Where the first member of a list goes.
pub(super) const MIDDLE: u64 = 1 << 63;

/// An end of a list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Side {
    /// The front, where `LPUSH` pushes: the lowest place.
    Front,
    /// The back, where `RPUSH` pushes: the highest place.
    Back,
}

const SIDE_FRONT: u8 = 1;
const SIDE_BACK: u8 = 2;

impl Side {
    /// Its tag: front 1, back 2.
    pub(super) const fn tag(self) -> u8 {
        match self {
            Self::Front => SIDE_FRONT,
            Self::Back => SIDE_BACK,
        }
    }

    /// The side `tag` names.
    pub(super) const fn of(tag: u8) -> Option<Self> {
        match tag {
            SIDE_FRONT => Some(Self::Front),
            SIDE_BACK => Some(Self::Back),
            _ => None,
        }
    }
}

/// The key at `side` of `range` that holds a value now.
fn end_of<H: Holding>(
    keys: &mut Overlay<'_, H>,
    range: &KeyRange,
    side: Side,
) -> Result<Option<Vec<u8>>, H::Error> {
    match side {
        Side::Front => keys.first(range),
        Side::Back => keys.last(range),
    }
}

/// The place a member's name spells, if it is one.
fn place(name: &[u8]) -> Option<u64> {
    Some(u64::from_be_bytes(name.try_into().ok()?))
}

/// The place past `edge`, a member's key at `side`, or the middle for
/// the first member: `None` when that end ran out.
fn past(members: &Members, edge: Option<&[u8]>, side: Side) -> Option<u64> {
    let Some(edge) = edge else {
        return Some(MIDDLE);
    };
    let at = place(edge.strip_prefix(members.prefix())?)?;
    match side {
        Side::Front => at.checked_sub(GAP),
        Side::Back => at.checked_add(GAP),
    }
}

/// What an [`Op::Push`](super::Op::Push) pushes, and when.
#[derive(Debug, Clone, Copy)]
pub(super) struct Pushing<'op> {
    /// The end it pushes at.
    side: Side,
    /// The values, pushed first to last.
    values: &'op [Vec<u8>],
    /// When it pushes, by whether the head is there.
    when: When,
}

impl<'op> Pushing<'op> {
    /// `values` pushed at `side` when the head is there as `when` asks.
    pub(super) const fn new(side: Side, values: &'op [Vec<u8>], when: When) -> Self {
        Self { side, values, when }
    }
}

/// Runs [`Op::Push`](super::Op::Push) at `now`: each value pushed in
/// turn, if the head is there as asked. Answers how many members the list
/// holds after, or 0 when it pushed nothing.
pub(super) fn push<H: Holding>(
    members: &Members,
    pushing: Pushing<'_>,
    keys: &mut Overlay<'_, H>,
    now: Deadline,
) -> Result<Result<Answer, Failure>, H::Error> {
    let Pushing { side, values, when } = pushing;
    let head = match Head::of(members.head(), keys.held(members.head())?.as_ref(), now) {
        Ok(head) => head,
        Err(failure) => return Ok(Err(failure)),
    };
    let there = match head {
        Head::Alive(..) => Some(&[][..]),
        Head::Gone => None,
    };
    if !when.admits(there) {
        return Ok(Ok(Answer::Integer(0)));
    }
    let range = members.range();
    for value in values {
        // What a list that is gone left behind is cleared as its first
        // member goes in.
        let edge = match Head::of(members.head(), keys.held(members.head())?.as_ref(), now) {
            Ok(Head::Alive(..)) => end_of(keys, &range, side)?,
            Ok(Head::Gone) => None,
            Err(failure) => return Ok(Err(failure)),
        };
        let at = if let Some(at) = past(members, edge.as_deref(), side) {
            at
        } else {
            respace(members, keys)?;
            let spaced = end_of(keys, &range, side)?;
            let Some(at) = past(members, spaced.as_deref(), side) else {
                return Ok(Err(Failure::Overflow(members.head().to_vec())));
            };
            at
        };
        let put = Act::Put {
            value: value.clone(),
            when: When::Always,
        };
        if let Err(failure) = member_ran(&members.member(&at.to_be_bytes()), &put, keys, now)? {
            return Ok(Err(failure));
        }
    }
    counted(members, keys, now)
}

/// Runs [`Op::Pop`](super::Op::Pop) at `now`: takes `count` members from
/// `side`, or every one if there are fewer. Answers their values, in the
/// order it took them.
pub(super) fn pop<H: Holding>(
    members: &Members,
    side: Side,
    count: u64,
    keys: &mut Overlay<'_, H>,
    now: Deadline,
) -> Result<Result<Answer, Failure>, H::Error> {
    let head = match Head::of(members.head(), keys.held(members.head())?.as_ref(), now) {
        Ok(head) => head,
        Err(failure) => return Ok(Err(failure)),
    };
    let Head::Alive(length, _) = head else {
        return Ok(Ok(Answer::Values(Vec::new())));
    };
    let range = members.range();
    let mut values = Vec::new();
    for _ in 0..length.min(count) {
        let Some(key) = end_of(keys, &range, side)? else {
            break;
        };
        let Some(name) = key.strip_prefix(members.prefix()) else {
            break;
        };
        match member_ran(&members.member(name), &Act::Take, keys, now)? {
            Ok(Answer::Value(Some(value))) => values.push(value),
            Ok(_) => break,
            Err(failure) => return Ok(Err(failure)),
        }
    }
    Ok(Ok(Answer::Values(values)))
}

/// How many members the head of `members` counts now.
fn counted<H: Holding>(
    members: &Members,
    keys: &mut Overlay<'_, H>,
    now: Deadline,
) -> Result<Result<Answer, Failure>, H::Error> {
    Ok(
        Head::of(members.head(), keys.held(members.head())?.as_ref(), now).map(|head| {
            Answer::Integer(match head {
                Head::Alive(count, _) => i64::try_from(count).unwrap_or(i64::MAX),
                Head::Gone => 0,
            })
        }),
    )
}

/// Gives every member of `members` a new place, [`GAP`] apart around
/// [`MIDDLE`], in the order they are in: their head counts as many.
pub(super) fn respace<H: Holding>(
    members: &Members,
    keys: &mut Overlay<'_, H>,
) -> Result<(), H::Error> {
    let old = keys.keys_between(&members.range())?;
    let count = u64::try_from(old.len()).unwrap_or(u64::MAX);
    let first = MIDDLE.saturating_sub(count.saturating_div(2).saturating_mul(GAP));
    let mut held = Vec::with_capacity(old.len());
    for key in &old {
        held.push(keys.held(key)?);
        keys.leave(key, Left::Removed);
    }
    let mut at = first;
    for value in held.into_iter().flatten() {
        let (value, lifetime) = value;
        keys.leave(
            members.member(&at.to_be_bytes()).key(),
            Left::Set(value, lifetime),
        );
        at = at.saturating_add(GAP);
    }
    Ok(())
}
