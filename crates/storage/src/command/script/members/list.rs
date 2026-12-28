//! Lists: members of a head whose names are their places, so the keys
//! keep the members in list order. A head counts them, as any members'
//! does, and lives as long as they do.
//!
//! Places are `u64`, big endian. The first member goes in the middle, and
//! each pushed at an end goes a [`GAP`] past it, so a member put between
//! two others has room. When an end or a gap runs out, every member gets
//! a new place, [`GAP`] apart around the middle, in the same order.

use oleaph_codec::{DecodeError, Order, Reader, put_bytes};

use super::{Act, Head, Members};
use crate::across::Deadline;
use crate::command::script::{Holding, Left, Overlay, When, member_ran, read_when, when_tag};
use crate::command::txn::KeyRange;
use crate::error::{Error, Result as Written};
use crate::outcome::{Answer, Failure};

/// How far apart members pushed at an end are placed.
pub(in crate::command::script) const GAP: u64 = 1 << 20;

/// Where the first member of a list goes.
pub(in crate::command::script) const MIDDLE: u64 = 1 << 63;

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
    pub(in crate::command::script) const fn tag(self) -> u8 {
        match self {
            Self::Front => SIDE_FRONT,
            Self::Back => SIDE_BACK,
        }
    }

    /// The side `tag` names.
    pub(in crate::command::script) const fn of(tag: u8) -> Option<Self> {
        match tag {
            SIDE_FRONT => Some(Self::Front),
            SIDE_BACK => Some(Self::Back),
            _ => None,
        }
    }
}

/// What an [`Op::List`](crate::command::script::Op::List) does to its list, and what it
/// answers. An index counts from the front, or back from the end when
/// negative, as Redis counts.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Edit {
    /// Pushes each of `values` in turn at `side`, when the head is there
    /// as `when` asks: answers how many members the list holds after, or
    /// 0 when it pushed nothing.
    Push {
        /// The end it pushes at.
        side: Side,
        /// The values, pushed first to last.
        values: Vec<Vec<u8>>,
        /// When it pushes, by whether the head is there.
        when: When,
    },
    /// Takes `count` members from `side`, or every one if there are
    /// fewer: answers their values, in the order it took them
    /// ([`Answer::Values`]).
    Pop {
        /// The end it takes from.
        side: Side,
        /// How many to take.
        count: u64,
    },
    /// Writes `value` to the member at `index`: answers 1 when it wrote,
    /// 0 when the index is past the list, -1 when there is no list.
    Overwrite {
        /// Where the member stands.
        index: i64,
        /// Its new value.
        value: Vec<u8>,
    },
    /// Puts `value` next to the first member that holds `pivot`: before
    /// it at [`Side::Front`], after it at [`Side::Back`]. Answers how many
    /// members the list holds after, -1 when no member holds `pivot`, 0
    /// when there is no list.
    Insert {
        /// Which side of the pivot it goes.
        side: Side,
        /// The value next to which it goes.
        pivot: Vec<u8>,
        /// The value.
        value: Vec<u8>,
    },
    /// Removes the first `count` members that hold `value`, counting from
    /// the back when `count` is negative, or every one when it is 0:
    /// answers how many it removed.
    Remove {
        /// How many, and from which end.
        count: i64,
        /// The value.
        value: Vec<u8>,
    },
    /// Keeps only the members from `start` to `stop`, both included:
    /// answers how many it removed.
    Trim {
        /// The first to keep.
        start: i64,
        /// The last to keep.
        stop: i64,
    },
    /// Takes the member at `from` and pushes its value at `side` of the
    /// list `to`: answers the value, or nothing when the list holds none.
    Move {
        /// The end it leaves.
        from: Side,
        /// The list it joins.
        to: Members,
        /// The end it joins.
        side: Side,
    },
}

const EDIT_PUSH: u8 = 1;
const EDIT_POP: u8 = 2;
const EDIT_OVERWRITE: u8 = 3;
const EDIT_INSERT: u8 = 4;
const EDIT_REMOVE: u8 = 5;
const EDIT_TRIM: u8 = 6;
const EDIT_MOVE: u8 = 7;

impl Edit {
    /// Whether it gives no member a value.
    pub(in crate::command::script) const fn only_removes(&self) -> bool {
        match self {
            Self::Pop { .. } | Self::Remove { .. } | Self::Trim { .. } => true,
            Self::Push { .. }
            | Self::Overwrite { .. }
            | Self::Insert { .. }
            | Self::Move { .. } => false,
        }
    }

    /// The other list it acts on: the one a move joins.
    pub(in crate::command::script) const fn other(&self) -> Option<&Members> {
        match self {
            Self::Move { to, .. } => Some(to),
            Self::Push { .. }
            | Self::Pop { .. }
            | Self::Overwrite { .. }
            | Self::Insert { .. }
            | Self::Remove { .. }
            | Self::Trim { .. } => None,
        }
    }

    /// Appends `edit u8 | rest`: push 1 with `side u8 | when u8 | count
    /// u32 | value*`; pop 2 with `side u8 | count u64`; overwrite 3 with
    /// `index i64 | value`; insert 4 with `side u8 | pivot | value`;
    /// remove 5 with `count i64 | value`; trim 6 with `start i64 | stop
    /// i64`; move 7 with `side u8 | head | side u8`. Sides are front 1,
    /// back 2; values length prefixed.
    pub(in crate::command::script) fn encode(&self, out: &mut Vec<u8>) -> Written<()> {
        let bytes =
            |into: &mut Vec<u8>, value: &[u8]| put_bytes(into, value).map_err(Error::too_large);
        match self {
            Self::Push { side, values, when } => {
                out.extend_from_slice(&[EDIT_PUSH, side.tag(), when_tag(*when)]);
                put_values(out, values)?;
            }
            Self::Pop { side, count } => {
                out.extend_from_slice(&[EDIT_POP, side.tag()]);
                out.extend_from_slice(&count.to_le_bytes());
            }
            Self::Overwrite { index, value } => {
                out.push(EDIT_OVERWRITE);
                out.extend_from_slice(&index.to_le_bytes());
                bytes(out, value)?;
            }
            Self::Insert { side, pivot, value } => {
                out.extend_from_slice(&[EDIT_INSERT, side.tag()]);
                bytes(out, pivot)?;
                bytes(out, value)?;
            }
            Self::Remove { count, value } => {
                out.push(EDIT_REMOVE);
                out.extend_from_slice(&count.to_le_bytes());
                bytes(out, value)?;
            }
            Self::Trim { start, stop } => {
                out.push(EDIT_TRIM);
                out.extend_from_slice(&start.to_le_bytes());
                out.extend_from_slice(&stop.to_le_bytes());
            }
            Self::Move { from, to, side } => {
                out.extend_from_slice(&[EDIT_MOVE, from.tag()]);
                bytes(out, to.head())?;
                out.push(side.tag());
            }
        }
        Ok(())
    }

    /// Reads what [`Edit::encode`] wrote.
    pub(in crate::command::script) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let signed =
            |from: &mut Reader<'_>| Ok::<_, DecodeError>(from.read::<u64>()?.cast_signed());
        Ok(match reader.read::<u8>()? {
            EDIT_PUSH => Self::Push {
                side: read_side(reader)?,
                when: read_when(reader)?,
                values: read_values(reader)?,
            },
            EDIT_POP => Self::Pop {
                side: read_side(reader)?,
                count: reader.read()?,
            },
            EDIT_OVERWRITE => Self::Overwrite {
                index: signed(reader)?,
                value: reader.bytes()?.to_vec(),
            },
            EDIT_INSERT => Self::Insert {
                side: read_side(reader)?,
                pivot: reader.bytes()?.to_vec(),
                value: reader.bytes()?.to_vec(),
            },
            EDIT_REMOVE => Self::Remove {
                count: signed(reader)?,
                value: reader.bytes()?.to_vec(),
            },
            EDIT_TRIM => Self::Trim {
                start: signed(reader)?,
                stop: signed(reader)?,
            },
            EDIT_MOVE => Self::Move {
                from: read_side(reader)?,
                to: Members::new(reader.bytes()?),
                side: read_side(reader)?,
            },
            other => return Err(DecodeError::Tag(other)),
        })
    }
}

/// Runs `edit` on the list `members` holds at `now`, as
/// [`Op::List`](crate::command::script::Op::List) does.
pub(in crate::command::script) fn ran<H: Holding + ?Sized>(
    members: &Members,
    edit: &Edit,
    keys: &mut Overlay<'_, H>,
    now: Deadline,
) -> Result<Result<Answer, Failure>, H::Error> {
    match edit {
        Edit::Push { side, values, when } => {
            push(members, Pushing::new(*side, values, *when), keys, now)
        }
        Edit::Pop { side, count } => pop(members, *side, *count, keys, now),
        Edit::Overwrite { index, value } => overwrite(members, *index, value, keys, now),
        Edit::Insert { side, pivot, value } => insert(members, *side, (pivot, value), keys, now),
        Edit::Remove { count, value } => remove(members, *count, value, keys, now),
        Edit::Trim { start, stop } => trim(members, (*start, *stop), keys, now),
        Edit::Move { from, to, side } => moved((members, *from), (to, *side), keys, now),
    }
}

/// Appends `count u32 | value*`, each value length prefixed.
fn put_values(out: &mut Vec<u8>, values: &[Vec<u8>]) -> Written<()> {
    let count = u32::try_from(values.len()).map_err(|_| Error::BatchTooLarge)?;
    out.extend_from_slice(&count.to_le_bytes());
    for value in values {
        put_bytes(out, value).map_err(Error::too_large)?;
    }
    Ok(())
}

/// Reads what [`put_values`] wrote.
fn read_values(reader: &mut Reader<'_>) -> Result<Vec<Vec<u8>>, DecodeError> {
    let mut values = Vec::new();
    for _ in 0..reader.read::<u32>()? {
        values.push(reader.bytes()?.to_vec());
    }
    Ok(values)
}

/// Reads a tag [`Side::tag`] wrote.
fn read_side(reader: &mut Reader<'_>) -> Result<Side, DecodeError> {
    let tag = reader.read::<u8>()?;
    Side::of(tag).ok_or(DecodeError::Tag(tag))
}

/// The key at `side` of `range` that holds a value now.
fn end_of<H: Holding + ?Sized>(
    keys: &mut Overlay<'_, H>,
    range: &KeyRange,
    side: Side,
) -> Result<Option<Vec<u8>>, H::Error> {
    Ok(ends_of(keys, range, side, 1)?.pop())
}

/// The `count` keys closest to `side` of `range` that hold a value now, that
/// at the end first.
///
/// Whoever takes several asks for them at once: once one is taken, those past
/// it are found by going over its place again.
fn ends_of<H: Holding + ?Sized>(
    keys: &mut Overlay<'_, H>,
    range: &KeyRange,
    side: Side,
    count: u64,
) -> Result<Vec<Vec<u8>>, H::Error> {
    let order = match side {
        Side::Front => Order::Ascending,
        Side::Back => Order::Descending,
    };
    keys.first_in(order, range, count)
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

/// What an [`Edit::Push`] pushes, and when.
#[derive(Debug, Clone, Copy)]
pub(in crate::command::script) struct Pushing<'op> {
    /// The end it pushes at.
    side: Side,
    /// The values, pushed first to last.
    values: &'op [Vec<u8>],
    /// When it pushes, by whether the head is there.
    when: When,
}

impl<'op> Pushing<'op> {
    /// `values` pushed at `side` when the head is there as `when` asks.
    pub(in crate::command::script) const fn new(
        side: Side,
        values: &'op [Vec<u8>],
        when: When,
    ) -> Self {
        Self { side, values, when }
    }
}

/// Runs [`Edit::Push`] at `now`: each value pushed in
/// turn, if the head is there as asked. Answers how many members the list
/// holds after, or 0 when it pushed nothing.
fn push<H: Holding + ?Sized>(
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

/// Runs [`Edit::Pop`] at `now`: takes `count` members from
/// `side`, or every one if there are fewer. Answers their values, in the
/// order it took them.
fn pop<H: Holding + ?Sized>(
    members: &Members,
    side: Side,
    count: u64,
    keys: &mut Overlay<'_, H>,
    now: Deadline,
) -> Result<Result<Answer, Failure>, H::Error> {
    let length = match length(members, keys, now)? {
        Ok(length) => length,
        Err(failure) => return Ok(Err(failure)),
    };
    let mut values = Vec::new();
    for key in ends_of(keys, &members.range(), side, length.min(count))? {
        match take(members, &key, keys, now)? {
            Ok(Some(value)) => values.push(value),
            Ok(None) => break,
            Err(failure) => return Ok(Err(failure)),
        }
    }
    Ok(Ok(Answer::Values(values)))
}

/// Takes the member at `side` of the list `members` holds: its value,
/// or nothing when there is none.
fn take_end<H: Holding + ?Sized>(
    members: &Members,
    side: Side,
    keys: &mut Overlay<'_, H>,
    now: Deadline,
) -> Result<Result<Option<Vec<u8>>, Failure>, H::Error> {
    let Some(key) = end_of(keys, &members.range(), side)? else {
        return Ok(Ok(None));
    };
    take(members, &key, keys, now)
}

/// Takes the member whose key is `key`: its value.
fn take<H: Holding + ?Sized>(
    members: &Members,
    key: &[u8],
    keys: &mut Overlay<'_, H>,
    now: Deadline,
) -> Result<Result<Option<Vec<u8>>, Failure>, H::Error> {
    let Some(name) = key.strip_prefix(members.prefix()) else {
        return Ok(Ok(None));
    };
    Ok(
        match member_ran(&members.member(name), &Act::Take, keys, now)? {
            Ok(Answer::Value(value)) => Ok(value),
            Ok(_) => Ok(None),
            Err(failure) => Err(failure),
        },
    )
}

/// How many members the list `members` holds now: 0 when its head is
/// not there.
fn length<H: Holding + ?Sized>(
    members: &Members,
    keys: &mut Overlay<'_, H>,
    now: Deadline,
) -> Result<Result<u64, Failure>, H::Error> {
    let head = Head::of(members.head(), keys.held(members.head())?.as_ref(), now);
    Ok(head.map(|head| match head {
        Head::Alive(length, _) => length,
        Head::Gone => 0,
    }))
}

/// The place among `length` members that `index` names, counted from the
/// front, or back from the end when negative: `None` past either end.
pub(in crate::command::script) fn within(index: i64, length: u64) -> Option<u64> {
    let distance = index.unsigned_abs();
    if index >= 0 {
        (distance < length).then_some(distance)
    } else {
        length.checked_sub(distance)
    }
}

/// Runs [`Edit::Overwrite`] at `now`.
fn overwrite<H: Holding + ?Sized>(
    members: &Members,
    index: i64,
    value: &[u8],
    keys: &mut Overlay<'_, H>,
    now: Deadline,
) -> Result<Result<Answer, Failure>, H::Error> {
    let length = match length(members, keys, now)? {
        Ok(0) => return Ok(Ok(Answer::Integer(-1))),
        Ok(length) => length,
        Err(failure) => return Ok(Err(failure)),
    };
    let Some(place) = within(index, length) else {
        return Ok(Ok(Answer::Integer(0)));
    };
    let found = keys.nths(&members.range(), [place])?;
    let Some(name) = found
        .first()
        .and_then(|key| key.strip_prefix(members.prefix()))
    else {
        return Ok(Ok(Answer::Integer(0)));
    };
    let put = Act::Put {
        value: value.to_vec(),
        when: When::Always,
    };
    Ok(member_ran(&members.member(name), &put, keys, now)?.map(|_| Answer::Integer(1)))
}

/// A member of a list: its key and its value.
type Listed = (Vec<u8>, Vec<u8>);

/// The members of the list `members` holds now, in order: each key and
/// value.
fn listed<H: Holding + ?Sized>(
    members: &Members,
    keys: &mut Overlay<'_, H>,
) -> Result<Vec<Listed>, H::Error> {
    let mut listed = Vec::new();
    for key in keys.keys_between(&members.range())? {
        if let Some((value, _)) = keys.held(&key)? {
            listed.push((key, value));
        }
    }
    Ok(listed)
}

/// Runs [`Edit::Insert`] at `now`: `value` put at `side`
/// of the first member that holds `pivot`.
fn insert<H: Holding + ?Sized>(
    members: &Members,
    side: Side,
    (pivot, value): (&[u8], &[u8]),
    keys: &mut Overlay<'_, H>,
    now: Deadline,
) -> Result<Result<Answer, Failure>, H::Error> {
    match length(members, keys, now)? {
        Ok(0) => return Ok(Ok(Answer::Integer(0))),
        Ok(_) => {}
        Err(failure) => return Ok(Err(failure)),
    }
    let mut place = between(members, side, pivot, keys)?;
    if place == Between::Crowded {
        respace(members, keys)?;
        place = between(members, side, pivot, keys)?;
    }
    let at = match place {
        Between::At(at) => at,
        Between::Missing => return Ok(Ok(Answer::Integer(-1))),
        Between::Crowded => return Ok(Err(Failure::Overflow(members.head().to_vec()))),
    };
    let put = Act::Put {
        value: value.to_vec(),
        when: When::Always,
    };
    if let Err(failure) = member_ran(&members.member(&at.to_be_bytes()), &put, keys, now)? {
        return Ok(Err(failure));
    }
    counted(members, keys, now)
}

/// Where a member put next to a pivot goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Between {
    /// This free place.
    At(u64),
    /// No member holds the pivot.
    Missing,
    /// No place is free there.
    Crowded,
}

/// The place halfway between the first member that holds `pivot` and its
/// neighbour at `side`, or a [`GAP`] past it at an end.
fn between<H: Holding + ?Sized>(
    members: &Members,
    side: Side,
    pivot: &[u8],
    keys: &mut Overlay<'_, H>,
) -> Result<Between, H::Error> {
    let listed = listed(members, keys)?;
    let places: Vec<u64> = listed
        .iter()
        .filter_map(|(key, _)| place(key.strip_prefix(members.prefix())?))
        .collect();
    let Some(found) = listed.iter().position(|(_, value)| value == pivot) else {
        return Ok(Between::Missing);
    };
    let Some(&at) = places.get(found) else {
        return Ok(Between::Missing);
    };
    let neighbour = match side {
        Side::Front => found.checked_sub(1).and_then(|before| places.get(before)),
        Side::Back => found.checked_add(1).and_then(|after| places.get(after)),
    };
    let free = match (side, neighbour) {
        (Side::Front, None) => at.checked_sub(GAP),
        (Side::Back, None) => at.checked_add(GAP),
        (Side::Front | Side::Back, Some(&next)) => {
            let low = at.min(next);
            let high = at.max(next);
            let middle = low.saturating_add(high.saturating_sub(low).saturating_div(2));
            (middle != low).then_some(middle)
        }
    };
    Ok(free.map_or(Between::Crowded, Between::At))
}

/// Runs [`Edit::Remove`] at `now`.
fn remove<H: Holding + ?Sized>(
    members: &Members,
    count: i64,
    value: &[u8],
    keys: &mut Overlay<'_, H>,
    now: Deadline,
) -> Result<Result<Answer, Failure>, H::Error> {
    if let Err(failure) = length(members, keys, now)? {
        return Ok(Err(failure));
    }
    let mut matching: Vec<Vec<u8>> = listed(members, keys)?
        .into_iter()
        .filter(|(_, held)| held == value)
        .map(|(key, _)| key)
        .collect();
    if count.is_negative() {
        matching.reverse();
    }
    let most = match count.unsigned_abs() {
        0 => usize::MAX,
        most => usize::try_from(most).unwrap_or(usize::MAX),
    };
    let mut removed = 0_i64;
    for key in matching.into_iter().take(most) {
        if let Err(failure) = take(members, &key, keys, now)? {
            return Ok(Err(failure));
        }
        removed = removed.saturating_add(1);
    }
    Ok(Ok(Answer::Integer(removed)))
}

/// Runs [`Edit::Trim`] at `now`.
fn trim<H: Holding + ?Sized>(
    members: &Members,
    (start, stop): (i64, i64),
    keys: &mut Overlay<'_, H>,
    now: Deadline,
) -> Result<Result<Answer, Failure>, H::Error> {
    let length = match length(members, keys, now)? {
        Ok(length) => length,
        Err(failure) => return Ok(Err(failure)),
    };
    let (front, back) = trimmed(start, stop, length);
    let mut removed = 0_i64;
    for (side, count) in [(Side::Front, front), (Side::Back, back)] {
        for key in ends_of(keys, &members.range(), side, count)? {
            match take(members, &key, keys, now)? {
                Ok(Some(_)) => removed = removed.saturating_add(1),
                Ok(None) => break,
                Err(failure) => return Ok(Err(failure)),
            }
        }
    }
    Ok(Ok(Answer::Integer(removed)))
}

/// How many members `LTRIM start stop` removes from the front of a list of
/// `length`, and how many from the back.
pub(in crate::command::script) fn trimmed(start: i64, stop: i64, length: u64) -> (u64, u64) {
    let from = |index: i64| {
        if index >= 0 {
            Some(index.unsigned_abs())
        } else {
            length.checked_sub(index.unsigned_abs())
        }
    };
    let first = from(start).unwrap_or(0);
    match from(stop) {
        Some(last) if first <= last => {
            let kept_last = last.min(length.saturating_sub(1));
            (
                first.min(length),
                length.saturating_sub(1).saturating_sub(kept_last),
            )
        }
        Some(_) | None => (length, 0),
    }
}

/// Runs [`Edit::Move`] at `now`.
fn moved<H: Holding + ?Sized>(
    (from, from_side): (&Members, Side),
    (to, to_side): (&Members, Side),
    keys: &mut Overlay<'_, H>,
    now: Deadline,
) -> Result<Result<Answer, Failure>, H::Error> {
    if let Err(failure) = length(to, keys, now)? {
        return Ok(Err(failure));
    }
    let taken = match take_end(from, from_side, keys, now)? {
        Ok(Some(value)) => value,
        Ok(None) => return Ok(Ok(Answer::Value(None))),
        Err(failure) => return Ok(Err(failure)),
    };
    let values = [taken];
    let pushed = push(to, Pushing::new(to_side, &values, When::Always), keys, now)?;
    let [value] = values;
    Ok(pushed.map(|_| Answer::Value(Some(value))))
}

/// How many members the head of `members` counts now.
fn counted<H: Holding + ?Sized>(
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
pub(in crate::command::script) fn respace<H: Holding + ?Sized>(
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
