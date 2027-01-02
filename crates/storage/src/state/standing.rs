//! Where a transaction across shards stands on one shard, as the shard
//! can show it to another, and what a read of the newest values is to know
//! of the parts prepared beside them.

use std::ops::Bound;

use oleaph_codec::{DecodeError, Reader};
use oleaph_graph::GraphRead;

use crate::across::{Deadline, Moments, Primary, Stamp, TxnId};
use crate::command::two_phase::{Decide, Decided, Decision, OutlineDigest, PartDigest, Prepare};
use crate::command::txn::KvOp;
use crate::group::beside;
use crate::outcome::Abort;
use crate::span::Span;

const PREPARED: u8 = 1;
const COMMITTED: u8 = 2;
const ABORTED: u8 = 3;

const NO_OUTLINE: u8 = 0;
const OUTLINE: u8 = 1;

const OPEN: u8 = 1;
const COMMITS: u8 = 2;
const ABORTS: u8 = 3;
const FORGOTTEN: u8 = 4;

/// Where a transaction across shards stands on a shard: where it is
/// decided, its deadline, and how far it came here.
///
/// The primary and the outline say which transaction it is: a part
/// prepared to be decided at another primary, or with another outline, is
/// not a part of this one, whatever its id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Standing {
    primary: Primary,
    deadline: Deadline,
    stage: Stage,
}

/// How far a transaction across shards came on a shard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Stage {
    /// Its part here is prepared, and not decided yet.
    Prepared {
        /// The outline it was prepared with.
        outline: OutlineDigest,
        /// The digest the outline names the part by.
        part: PartDigest,
        /// Which turn of the transaction it is of: a later one may take its
        /// place.
        turn: u32,
        /// The moments the transaction may commit at, for this part.
        moments: Moments,
    },
    /// It was decided here. The outline is the one its part here was
    /// prepared with; none when it was decided with no part prepared.
    Decided {
        /// The outline its part was prepared with, if it had one here.
        outline: Option<OutlineDigest>,
        /// How it was decided.
        decided: Decided,
    },
}

impl Standing {
    /// A transaction decided at `primary`, with `deadline`, at `stage`.
    #[must_use]
    pub const fn new(primary: Primary, deadline: Deadline, stage: Stage) -> Self {
        Self {
            primary,
            deadline,
            stage,
        }
    }

    /// Where it is decided.
    #[must_use]
    pub const fn primary(&self) -> &Primary {
        &self.primary
    }

    /// Its deadline.
    #[must_use]
    pub const fn deadline(&self) -> Deadline {
        self.deadline
    }

    /// How far it came.
    #[must_use]
    pub const fn stage(&self) -> Stage {
        self.stage
    }

    /// The moments the transaction decided at `primary` with `outline` may
    /// commit at, for its `part`, if this shows that prepared.
    #[must_use]
    pub fn moments(
        &self,
        primary: &Primary,
        outline: OutlineDigest,
        part: PartDigest,
    ) -> Option<Moments> {
        match self.stage {
            Stage::Prepared {
                outline: theirs,
                part: held,
                moments,
                ..
            } if self.primary == *primary && theirs == outline && held == part => Some(moments),
            Stage::Prepared { .. } | Stage::Decided { .. } => None,
        }
    }

    /// How a part prepared to be decided at `primary` with `outline`, for that
    /// `turn` of its transaction, is decided, by this standing at the primary: committed when the
    /// primary committed with that outline, aborted when it aborted, or
    /// holds the transaction with another outline, which never commits a
    /// part of this one. `None` while the part may still commit, or a later one
    /// of the same transaction is to take its place, or when this standing is of
    /// a transaction decided elsewhere.
    #[must_use]
    pub fn decides(
        &self,
        primary: &Primary,
        (outline, turn): (OutlineDigest, u32),
    ) -> Option<Decision> {
        if self.primary != *primary {
            return None;
        }
        match self.stage {
            Stage::Decided {
                outline: Some(theirs),
                decided: Decided::Committed(at),
            } if theirs == outline => Some(Decision::Committed(at.moment())),
            Stage::Prepared {
                outline: theirs,
                turn: later,
                ..
            } if theirs == outline || later > turn => None,
            Stage::Decided { .. } | Stage::Prepared { .. } => Some(Decision::Abort),
        }
    }

    /// Appends `primary | deadline u64 | stage`, the primary as
    /// [`Primary`] encodes it; a stage is tag 1 prepared, its outline, its
    /// part, its turn `u32` and its moments, first and end, `u64` each, 2 committed, its version `u64` and its
    /// moment `u64`, 3 aborted, either decision then tag 0 without an outline or 1 with one. An outline
    /// and a part are 32 bytes each.
    ///
    /// # Errors
    ///
    /// When the primary key is too long for its prefix.
    pub fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        self.primary.encode(out)?;
        self.deadline.encode(out);
        self.stage.encode(out);
        Ok(())
    }

    /// Reads a standing written by [`Standing::encode`].
    ///
    /// # Errors
    ///
    /// When the input is not one.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let primary = Primary::decode(reader)?;
        let deadline = Deadline::decode(reader)?;
        Ok(Self::new(primary, deadline, Stage::decode(reader)?))
    }
}

impl Stage {
    /// Appends the stage as [`Standing::encode`] says.
    fn encode(self, out: &mut Vec<u8>) {
        let outline = match self {
            Self::Prepared {
                outline,
                part,
                turn,
                moments,
            } => {
                out.push(PREPARED);
                out.extend_from_slice(outline.as_bytes());
                out.extend_from_slice(part.as_bytes());
                out.extend_from_slice(&turn.to_le_bytes());
                moments.encode(out);
                return;
            }
            Self::Decided {
                outline,
                decided: Decided::Committed(at),
            } => {
                out.push(COMMITTED);
                at.encode(out);
                outline
            }
            Self::Decided {
                outline,
                decided: Decided::Aborted,
            } => {
                out.push(ABORTED);
                outline
            }
        };
        match outline {
            Some(outline) => {
                out.push(OUTLINE);
                out.extend_from_slice(outline.as_bytes());
            }
            None => out.push(NO_OUTLINE),
        }
    }

    /// Reads a stage written by [`Stage::encode`].
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let decided = match reader.read::<u8>()? {
            PREPARED => {
                let outline = OutlineDigest::new(reader.read()?);
                let part = PartDigest::new(reader.read()?);
                let turn = reader.read()?;
                let moments = Moments::decode(reader)?;
                return Ok(Self::Prepared {
                    outline,
                    part,
                    turn,
                    moments,
                });
            }
            COMMITTED => Decided::Committed(Stamp::decode(reader)?),
            ABORTED => Decided::Aborted,
            other => return Err(DecodeError::Tag(other)),
        };
        let outline = match reader.read::<u8>()? {
            NO_OUTLINE => None,
            OUTLINE => Some(OutlineDigest::new(reader.read()?)),
            other => return Err(DecodeError::Tag(other)),
        };
        Ok(Self::Decided { outline, decided })
    }
}

/// The lock a transaction across shards holds on a shard, as whoever runs
/// into it knows it: which transaction, where it is decided, and when its
/// coordinator means to have decided it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lock {
    id: TxnId,
    primary: Primary,
    deadline: Deadline,
}

impl Lock {
    /// The lock of transaction `id`, decided at `primary`, by `deadline`.
    #[must_use]
    pub const fn new(id: TxnId, primary: Primary, deadline: Deadline) -> Self {
        Self {
            id,
            primary,
            deadline,
        }
    }

    /// The lock `prepared` holds.
    #[must_use]
    pub fn of(prepared: &Prepare) -> Self {
        let primary = prepared.primary().clone();
        Self::new(prepared.id(), primary, prepared.deadline())
    }

    /// The lock that `abort` ran into, if it ran into one.
    #[must_use]
    pub fn in_the_way(abort: &Abort) -> Option<Self> {
        let (Abort::Locked {
            by,
            primary,
            deadline,
            ..
        }
        | Abort::Held {
            by,
            primary,
            deadline,
        }) = abort
        else {
            return None;
        };
        Some(Self::new(*by, primary.clone(), *deadline))
    }

    /// The transaction that holds it.
    #[must_use]
    pub const fn id(&self) -> TxnId {
        self.id
    }

    /// Where the transaction is decided.
    #[must_use]
    pub const fn primary(&self) -> &Primary {
        &self.primary
    }

    /// When its coordinator means to have decided.
    #[must_use]
    pub const fn deadline(&self) -> Deadline {
        self.deadline
    }

    /// What tells the transaction's `decision` to a shard.
    #[must_use]
    pub fn decided(&self, decision: Decision) -> Decide {
        Decide::new(self.id, self.primary.clone(), self.deadline, decision)
    }

    /// Appends `id u128 | primary | deadline u64`, the primary as
    /// [`Primary`] encodes it.
    ///
    /// # Errors
    ///
    /// When the primary key is too long for its prefix.
    pub fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        self.id.encode(out);
        self.primary.encode(out)?;
        self.deadline.encode(out);
        Ok(())
    }

    /// Reads what [`Lock::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When the input is not one.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            id: TxnId::decode(reader)?,
            primary: Primary::decode(reader)?,
            deadline: Deadline::decode(reader)?,
        })
    }
}

/// What became of a transaction across shards, as its primary tells one
/// that found a part of it prepared elsewhere: no proof, but the word of
/// whoever leads the primary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Fate {
    /// It is not decided, so it has not committed.
    Open,
    /// It was decided so.
    Decided(Decided),
    /// It may have been decided and been forgotten since, once no shard
    /// held a part of it any more.
    Forgotten,
}

impl Fate {
    /// Appends tag 1 open, 2 committed with its version `u64` and its
    /// moment `u64`, 3 aborted, or 4 forgotten.
    pub fn encode(self, out: &mut Vec<u8>) {
        match self {
            Self::Open => out.push(OPEN),
            Self::Decided(Decided::Committed(at)) => {
                out.push(COMMITS);
                at.encode(out);
            }
            Self::Decided(Decided::Aborted) => out.push(ABORTS),
            Self::Forgotten => out.push(FORGOTTEN),
        }
    }

    /// Reads what [`Fate::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When the input is not one.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(match reader.read::<u8>()? {
            OPEN => Self::Open,
            COMMITS => Self::Decided(Decided::Committed(Stamp::decode(reader)?)),
            ABORTS => Self::Decided(Decided::Aborted),
            FORGOTTEN => Self::Forgotten,
            other => return Err(DecodeError::Tag(other)),
        })
    }
}

/// What a read of a shard's newest values is of.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub enum Sought<'a> {
    /// These keys.
    Keys(&'a [Vec<u8>]),
    /// Every key between two bounds.
    Range(Bound<&'a [u8]>, Bound<&'a [u8]>),
    /// What a read of a vertex finds in the graph.
    Graph(&'a GraphRead),
}

impl Sought<'_> {
    /// Whether the read may find something else once `prepare` commits: a
    /// part that writes what it reads, or gives it away to another shard.
    pub(super) fn changes_with(&self, prepare: &Prepare) -> bool {
        let part = prepare.part();
        let mut written = prepare.transaction().writes().ops().iter().map(KvOp::key);
        let gives = |gone: &dyn Fn(&Span) -> bool| part.gives().is_some_and(gone);
        match *self {
            Self::Keys(keys) => {
                written.any(|key| keys.iter().any(|sought| sought == key))
                    || gives(&|span| keys.iter().any(|key| span.contains(key)))
            }
            Self::Range(start, end) => Span::between(start, end).is_some_and(|sought| {
                written.any(|key| sought.contains(key)) || gives(&|span| span.overlaps(&sought))
            }),
            Self::Graph(read) => {
                let beside = beside(read.vgp());
                part.edges().changes(read) || gives(&|span| span.contains(&beside))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader};
    use proptest::prelude::*;

    use std::ops::Bound;

    use oleaph_graph::{EdgeIntent, EdgeIntents, Ends, GlobalVertexId, GraphRead, Neighbors, Vgp};

    use super::{Fate, Lock, Sought, Stage, Standing};
    use crate::across::{Deadline, Moments, Primary, Stamp, TxnId};
    use crate::command::two_phase::{
        Contents, Decided, Decision, Handing, OutlineDigest, Part, PartDigest, Prepare, Way,
    };
    use crate::db::draft::Draft;
    use crate::group::beside;
    use crate::outcome::Abort;
    use crate::span::{End, SpaceId, Span};
    use crate::version::Version;

    fn decode(encoded: &[u8]) -> Result<Standing, DecodeError> {
        let mut reader = Reader::new(encoded);
        let standing = Standing::decode(&mut reader)?;
        reader.finish()?;
        Ok(standing)
    }

    fn stage() -> impl Strategy<Value = Stage> {
        let outline = || any::<[u8; 32]>().prop_map(OutlineDigest::new);
        let part = any::<[u8; 32]>().prop_map(PartDigest::new);
        let decided = prop_oneof![
            (any::<u64>(), any::<u64>()).prop_map(|(version, at)| {
                Decided::Committed(Stamp::new(Version::new(version), Deadline::from_millis(at)))
            }),
            Just(Decided::Aborted),
        ];
        prop_oneof![
            (outline(), part, any::<u32>(), any::<u64>(), any::<u64>()).prop_map(
                |(outline, part, turn, first, end)| Stage::Prepared {
                    outline,
                    part,
                    turn,
                    moments: Moments::since(Deadline::from_millis(first))
                        .until(Deadline::from_millis(end)),
                }
            ),
            (proptest::option::of(outline()), decided)
                .prop_map(|(outline, decided)| Stage::Decided { outline, decided }),
        ]
    }

    fn lock(id: u128) -> Lock {
        let primary = Primary::new(SpaceId::new(2), "p");
        Lock::new(TxnId::new(id), primary, Deadline::from_millis(7))
    }

    #[test]
    fn a_lock_is_the_one_an_abort_names() {
        let expected = lock(3);
        let (by, primary, deadline) = (
            expected.id(),
            expected.primary().clone(),
            expected.deadline(),
        );
        let locked = Abort::Locked {
            key: b"k".to_vec(),
            by,
            primary: primary.clone(),
            deadline,
        };
        assert_eq!(
            Lock::in_the_way(&locked),
            Some(expected.clone()),
            "on a key"
        );
        let held = Abort::Held {
            by,
            primary,
            deadline,
        };
        assert_eq!(Lock::in_the_way(&held), Some(expected.clone()), "held");
        assert_eq!(Lock::in_the_way(&Abort::Crowded), None, "no lock");
        let decide = expected.decided(Decision::Abort);
        assert_eq!(
            (decide.id(), decide.primary(), decide.deadline()),
            (by, expected.primary(), deadline),
            "of the same transaction"
        );
        assert_eq!(decide.decision(), Decision::Abort, "as told");
    }

    #[test]
    fn a_lock_and_a_fate_read_back() {
        let mut encoded = Vec::new();
        lock(3).encode(&mut encoded).unwrap();
        let mut reader = Reader::new(&encoded);
        assert_eq!(Lock::decode(&mut reader), Ok(lock(3)));
        assert_eq!(reader.finish(), Ok(()), "all of it");
        let at = Stamp::new(Version::new(3), Deadline::from_nanos(9));
        let committed = [&[2, 3, 0, 0, 0, 0, 0, 0, 0, 9][..], &[0; 7]].concat();
        for (fate, expected) in [
            (Fate::Open, vec![1]),
            (Fate::Decided(Decided::Committed(at)), committed),
            (Fate::Decided(Decided::Aborted), vec![3]),
            (Fate::Forgotten, vec![4]),
        ] {
            let mut told = Vec::new();
            fate.encode(&mut told);
            assert_eq!(told, expected, "{fate:?}");
            let mut rest = Reader::new(&told);
            assert_eq!(Fate::decode(&mut rest), Ok(fate));
            assert_eq!(rest.finish(), Ok(()), "all of it");
        }
        let unknown = Fate::decode(&mut Reader::new(&[5]));
        assert_eq!(unknown, Err(DecodeError::Tag(5)), "no such fate");
    }

    /// `part` prepared.
    fn prepared(part: Part) -> Prepare {
        Prepare::alone(
            TxnId::new(1),
            Primary::new(SpaceId::DEFAULT, "p"),
            Deadline::from_millis(7),
            part,
        )
        .unwrap()
    }

    /// A part that writes `m`, and has read `r`.
    fn writing() -> Part {
        let mut draft = Draft::new(Version::new(1));
        draft.note_read(b"r");
        draft.put("m", "1");
        draft.into_part(SpaceId::DEFAULT)
    }

    /// A part that gives away the keys from `start` to `end`.
    fn giving(way: Way, start: &[u8], end: &[u8]) -> Part {
        let span = Span::new(start, End::Before(end.to_vec())).unwrap();
        let part = Draft::new(Version::new(1)).into_part(SpaceId::DEFAULT);
        part.handing(Handing::new(way, span, Contents::new([7; 32])))
    }

    #[test]
    fn a_read_of_keys_changes_with_a_part_that_writes_or_gives_one() {
        let changes = |keys: &[&str], part: Part| {
            let keys: Vec<Vec<u8>> = keys.iter().map(|key| key.as_bytes().to_vec()).collect();
            Sought::Keys(&keys).changes_with(&prepared(part))
        };
        assert!(changes(&["a", "m"], writing()), "written");
        assert!(!changes(&["a", "r"], writing()), "only read");
        assert!(changes(&["a", "h"], giving(Way::Give, b"g", b"j")), "given");
        assert!(!changes(&["a", "j"], giving(Way::Give, b"g", b"j")), "kept");
        assert!(
            !changes(&["h"], giving(Way::Take, b"g", b"j")),
            "taken, which it does not hold yet"
        );
    }

    #[test]
    fn a_read_of_a_range_changes_with_a_part_that_writes_or_gives_in_it() {
        let changes = |start: &str, end: &str, part: Part| {
            let end = Bound::Excluded(end.as_bytes());
            let sought = Sought::Range(Bound::Included(start.as_bytes()), end);
            sought.changes_with(&prepared(part))
        };
        assert!(changes("m", "n", writing()), "written");
        assert!(!changes("n", "z", writing()), "only read");
        assert!(!changes("a", "m", writing()), "past it");
        assert!(changes("a", "h", giving(Way::Give, b"g", b"j")), "given");
        assert!(!changes("j", "z", giving(Way::Give, b"g", b"j")), "kept");
        assert!(!changes("n", "a", writing()), "nothing is there");
    }

    #[test]
    fn a_read_of_the_graph_changes_with_a_part_that_changes_or_gives_it() {
        let vertex = |vgp| GlobalVertexId::new(Vgp::new(vgp), 1.into());
        let label = lara_graph::EdgeLabel::new(0);
        let changes = |vgp, part: Part| {
            let outgoing = lara_graph::Direction::Outgoing;
            let read = GraphRead::Neighbors(Neighbors::new(vertex(vgp), label, outgoing));
            Sought::Graph(&read).changes_with(&prepared(part))
        };
        let ends = Ends::new(vertex(1), label, vertex(2));
        let linking = writing().changing(EdgeIntents::from(EdgeIntent::link(ends)));
        assert!(changes(1, linking.clone()), "an edge of it");
        assert!(!changes(3, linking), "another vertex's");
        let slot = |at| beside(Vgp::new(at));
        assert!(changes(4, giving(Way::Give, &slot(4), &slot(5))), "given");
        assert!(!changes(5, giving(Way::Give, &slot(4), &slot(5))), "kept");
    }

    #[test]
    fn a_standing_shows_what_it_was_made_of() {
        let primary = Primary::new(SpaceId::new(2), "p");
        assert_eq!(primary.space(), SpaceId::new(2), "its space");
        assert_eq!(primary.key(), b"p", "its key");
        let stage = Stage::Prepared {
            outline: OutlineDigest::new([1; 32]),
            part: PartDigest::new([2; 32]),
            turn: 4,
            moments: Moments::past(Deadline::from_millis(5)),
        };
        let standing = Standing::new(primary.clone(), Deadline::from_millis(7), stage);
        assert_eq!(standing.primary(), &primary);
        assert_eq!(standing.deadline(), Deadline::from_millis(7));
        assert_eq!(standing.stage(), stage);
    }

    #[test]
    fn a_standing_at_the_primary_decides_a_part() {
        let primary = Primary::new(SpaceId::DEFAULT, "p");
        let (ours, theirs) = (OutlineDigest::new([1; 32]), OutlineDigest::new([2; 32]));
        let at = |stage| Standing::new(primary.clone(), Deadline::from_millis(1), stage);
        let decided = |outline, decided| at(Stage::Decided { outline, decided });
        let committed = Decided::Committed(Stamp::new(Version::new(3), Deadline::from_millis(9)));
        let prepared = |outline, turn| {
            at(Stage::Prepared {
                outline,
                part: PartDigest::new([3; 32]),
                turn,
                moments: Moments::past(Deadline::from_millis(5)),
            })
        };
        for (standing, decision, what) in [
            (
                decided(Some(ours), committed),
                Some(Decision::Committed(Deadline::from_millis(9))),
                "committed",
            ),
            (
                decided(Some(theirs), committed),
                Some(Decision::Abort),
                "committed another",
            ),
            (
                decided(Some(ours), Decided::Aborted),
                Some(Decision::Abort),
                "aborted",
            ),
            (
                decided(None, Decided::Aborted),
                Some(Decision::Abort),
                "aborted, unprepared",
            ),
            (prepared(ours, 1), None, "prepared alike"),
            (
                prepared(theirs, 1),
                Some(Decision::Abort),
                "prepared another",
            ),
            (prepared(theirs, 2), None, "prepared a later one"),
        ] {
            assert_eq!(standing.decides(&primary, (ours, 1)), decision, "{what}");
        }
        let elsewhere = Primary::new(SpaceId::DEFAULT, "q");
        assert_eq!(
            decided(Some(ours), committed).decides(&elsewhere, (ours, 1)),
            None,
            "of another transaction"
        );
    }

    #[test]
    fn a_standing_shows_a_part_prepared() {
        let primary = Primary::new(SpaceId::DEFAULT, "p");
        let outline = OutlineDigest::new([1; 32]);
        let part = PartDigest::new([2; 32]);
        let standing = Standing::new(
            primary.clone(),
            Deadline::from_millis(1),
            Stage::Prepared {
                outline,
                part,
                turn: 0,
                moments: Moments::past(Deadline::from_millis(5)),
            },
        );
        assert_eq!(
            standing.moments(&primary, outline, part),
            Some(Moments::past(Deadline::from_millis(5))),
            "that part"
        );
        let other = PartDigest::new([3; 32]);
        assert!(
            standing.moments(&primary, outline, other).is_none(),
            "another part"
        );
        let another = OutlineDigest::new([3; 32]);
        assert!(
            standing.moments(&primary, another, part).is_none(),
            "another outline"
        );
        let elsewhere = Primary::new(SpaceId::DEFAULT, "q");
        assert!(
            standing.moments(&elsewhere, outline, part).is_none(),
            "another primary"
        );
    }

    #[test]
    fn only_known_stages_decode() {
        let mut encoded = Vec::new();
        let standing = Standing::new(
            Primary::new(SpaceId::DEFAULT, "p"),
            Deadline::from_millis(1),
            Stage::Decided {
                outline: None,
                decided: Decided::Aborted,
            },
        );
        standing.encode(&mut encoded).unwrap();
        let mut stage = encoded.clone();
        let at = stage.len() - 2;
        stage[at] = 4;
        assert_eq!(decode(&stage), Err(DecodeError::Tag(4)), "a stage");
        let mut outline = encoded;
        let last = outline.len() - 1;
        outline[last] = 2;
        assert_eq!(decode(&outline), Err(DecodeError::Tag(2)), "an outline");
    }

    proptest! {
        #[test]
        fn standings_roundtrip(
            space in any::<u32>(),
            key in proptest::collection::vec(any::<u8>(), 0..8),
            deadline in any::<u64>(),
            stage in stage(),
        ) {
            let primary = Primary::new(SpaceId::new(space), key);
            let standing = Standing::new(primary, Deadline::from_millis(deadline), stage);
            let mut encoded = Vec::new();
            standing.encode(&mut encoded).unwrap();
            prop_assert_eq!(decode(&encoded), Ok(standing));
        }
    }
}

#[cfg(kani)]
mod proofs {
    use super::Stage;
    use oleaph_codec::Reader;

    /// Decoding a stage never panics, and a decoded stage encodes back to
    /// exactly the bytes it was read from. The bytes are enough for any
    /// decision without an outline: an outline or a part is 32 more bytes
    /// read alike, which proptest covers, and more bytes run the solver out of
    /// memory. The primary and the deadline decode as a decision's do.
    #[kani::proof]
    #[kani::unwind(20)]
    fn stages_decode_totally_and_roundtrip() {
        let buf: [u8; 18] = kani::any();
        let len: usize = kani::any_where(|len| *len <= buf.len());
        let mut reader = Reader::new(&buf[..len]);
        if let Ok(decoded) = Stage::decode(&mut reader) {
            let read = len - reader.rest().len();
            let mut out = Vec::new();
            decoded.encode(&mut out);
            assert_eq!(out.as_slice(), &buf[..read], "roundtrip");
        }
    }
}
