//! Who leads each view: a member drawn by a hash of the view, from the
//! committee less those that missed their turn lately.
//!
//! A member that is down, or silent, misses each view it leads, and a
//! block commits only after the leaders of two views in a row certify it
//! and its child: with one silent member in four, under half the runs of
//! three views carry a commit. So the decided blocks keep a record of the
//! last turns: for each view a decided block was proposed in, that its
//! leader kept its turn; for each view between a block and the next one
//! decided, while there was something to decide, that its leader missed
//! it. A member whose last turn on record was missed is drawn no more,
//! until that turn drops off the record and it is drawn again: if it is
//! still silent, it misses once more.
//!
//! The record is part of the decided state: every replica that applied
//! the same blocks, or took the same checkpoint, draws the same leaders.
//! It looks only at turns [`LAG`] views or more before the view drawn,
//! which replicas that keep up decided alike by then. One that lags may
//! draw otherwise for a while; it votes for no block it does not take
//! for its leader's, which costs it votes, never safety.

use std::cmp;
use std::collections::{BTreeMap, VecDeque};
use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::NodeId;

use crate::block::Block;
use crate::committee::{Committee, draw};
use crate::view::View;
use crate::wire::{put_count, put_node, put_view, read_count, read_node, read_view};

/// How many views before the view drawn the turns it looks at end: those
/// of later views may not yet be decided by every replica that keeps up.
pub const LAG: u64 = 8;

/// How many turns the record keeps: a member that missed is drawn again
/// once this many turns of others came after.
pub const TURNS: usize = 32;

/// How many of its own last turns the record keeps for each member, to
/// tell how often it fails: those it kept and those it missed.
pub const OWN_TURNS: u32 = 64;

/// A member's own last turns on record, up to [`OWN_TURNS`].
///
/// It holds how many, and which it missed. Only a member's own turns
/// count, so that a member that missed and is drawn no more still shows
/// each turn it had.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Track {
    turns: u32,
    /// One bit for each turn, the last the lowest: set where missed.
    missed: u64,
}

impl Track {
    /// `turns` turns on record, of which it missed those whose bits are
    /// set in `missed`, the last the lowest; or `None` unless the turns
    /// are at most [`OWN_TURNS`] and only their bits are set.
    #[must_use]
    pub fn new(turns: u32, missed: u64) -> Option<Self> {
        let beyond = u64::MAX.checked_shl(turns).unwrap_or(0);
        (turns <= OWN_TURNS && missed & beyond == 0).then_some(Self { turns, missed })
    }

    /// How many of its turns are on record.
    #[must_use]
    pub const fn turns(self) -> u32 {
        self.turns
    }

    /// How many of them it missed.
    #[must_use]
    pub const fn missed(self) -> u32 {
        self.missed.count_ones()
    }

    /// Whether it missed each of its last `count` turns, and had as many.
    #[must_use]
    pub const fn missed_last(self, count: u32) -> bool {
        if count > self.turns || count == 0 {
            return false;
        }
        let last = u64::MAX.wrapping_shr(u64::BITS.wrapping_sub(count));
        self.missed & last == last
    }

    /// The same, after one more turn.
    const fn after(self, kept: Kept) -> Self {
        let missed = matches!(kept, Kept::Missed);
        // The lowest bit is free after the shift, for the turn taken.
        let shifted = self.missed.wrapping_shl(1);
        let turns = if self.turns < OWN_TURNS {
            self.turns.saturating_add(1)
        } else {
            OWN_TURNS
        };
        Self {
            turns,
            missed: if missed {
                shifted.saturating_add(1)
            } else {
                shifted
            },
        }
    }
}

/// Whether a leader kept its turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kept {
    /// A block it proposed in its view was decided.
    Kept,
    /// Its view passed with something to decide, and no block of it was.
    Missed,
}

/// One turn: the view, its leader, and whether the leader kept it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Turn {
    view: View,
    leader: NodeId,
    kept: Kept,
}

/// Whether the leaders after a decided block had something to decide:
/// commands, or blocks of commands not yet shown decided. A correct
/// leader then proposes; otherwise it may let its view pass idle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum After {
    /// They had.
    Busy,
    /// They had not.
    Idle,
}

/// Whether a decided block holds no commands and certifies the block it
/// extends in the very next view: a block whose certificate decides that
/// one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shows {
    /// It does.
    Decision,
    /// It holds commands, or does not follow its parent.
    Nothing,
}

/// The last decided block, as the next one needs it to know whose turns
/// it missed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Tip {
    view: View,
    after: After,
    shows: Shows,
}

/// The last turns the decided blocks record, and the leaders they draw.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Schedule {
    tip: Option<Tip>,
    /// Oldest first, [`TURNS`] at most.
    turns: VecDeque<Turn>,
    /// Each member's own last turns, since the committee began.
    tracks: BTreeMap<NodeId, Track>,
}

impl Schedule {
    /// The leader of `view` in `committee`: drawn from the members less
    /// those whose last turn on record, of the turns [`LAG`] views or
    /// more before `view`, they missed. It leaves out `f` at most, those
    /// that missed last first, so that the members drawn from are a
    /// quorum.
    #[must_use]
    pub fn leader(&self, committee: &Committee, view: View) -> Option<NodeId> {
        let before = view.get().saturating_sub(LAG);
        let mut last: BTreeMap<NodeId, Turn> = BTreeMap::new();
        for turn in self.turns.iter().filter(|turn| turn.view.get() < before) {
            let _older = last.insert(turn.leader, *turn);
        }
        let mut missed: Vec<Turn> = last
            .into_values()
            .filter(|turn| turn.kept == Kept::Missed && committee.key(turn.leader).is_some())
            .collect();
        missed.sort_by_key(|turn| cmp::Reverse(turn.view));
        missed.truncate(committee.faults());
        let candidates = committee
            .members()
            .filter(|member| missed.iter().all(|turn| turn.leader != *member));
        draw(view, candidates)
    }

    /// Each member's own last turns on record, by member: the members that
    /// had none have none.
    #[must_use]
    pub const fn tracks(&self) -> &BTreeMap<NodeId, Track> {
        &self.tracks
    }

    /// Records the turns that `block`, decided right after the last block
    /// recorded, shows: its leader kept its turn, and, when the block
    /// before left something to decide, the leaders of the views between
    /// the two missed theirs.
    pub fn record(&mut self, committee: &Committee, block: &Block) {
        let view = block.view();
        if let Some(tip) = self.tip.filter(|tip| tip.after == After::Busy) {
            // Only the last turns stay on record.
            let window = u64::try_from(TURNS).unwrap_or(u64::MAX);
            let first = tip
                .view
                .get()
                .saturating_add(1)
                .max(view.get().saturating_sub(window));
            for missed in first..view.get() {
                self.take(committee, View::new(missed), Kept::Missed);
            }
        }
        self.take(committee, view, Kept::Kept);
        let empty = block.commands().is_empty();
        let shows = if empty && view.follows(block.justify().view()) {
            Shows::Decision
        } else {
            Shows::Nothing
        };
        // The leader of the next view may idle once the block it extends
        // holds no commands and shows the decision of the last that did.
        let parent_shows = self.tip.map(|tip| tip.shows);
        let after = if empty && parent_shows == Some(Shows::Decision) {
            After::Idle
        } else {
            After::Busy
        };
        self.tip = Some(Tip { view, after, shows });
    }

    /// Records the turn of `view`'s leader, as drawn now.
    fn take(&mut self, committee: &Committee, view: View, kept: Kept) {
        let Some(leader) = self.leader(committee, view) else {
            return;
        };
        self.turns.push_back(Turn { view, leader, kept });
        let track = self.tracks.entry(leader).or_default();
        *track = track.after(kept);
        let excess = self.turns.len().saturating_sub(TURNS);
        let _oldest = self.turns.drain(..excess);
    }

    /// Writes the record: the tip, if any, then the turns.
    ///
    /// # Errors
    ///
    /// When `out` fails.
    pub(crate) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        match self.tip {
            None => out.write_all(&[0])?,
            Some(tip) => {
                let after = match tip.after {
                    After::Busy => 0,
                    After::Idle => 1,
                };
                let shows = match tip.shows {
                    Shows::Nothing => 0,
                    Shows::Decision => 1,
                };
                out.write_all(&[1])?;
                put_view(out, tip.view)?;
                out.write_all(&[after, shows])?;
            }
        }
        put_count(out, self.turns.len())?;
        for turn in &self.turns {
            put_view(out, turn.view)?;
            put_node(out, turn.leader)?;
            out.write_all(&[match turn.kept {
                Kept::Missed => 0,
                Kept::Kept => 1,
            }])?;
        }
        put_count(out, self.tracks.len())?;
        for (member, track) in &self.tracks {
            put_node(out, *member)?;
            out.write_all(&track.turns.to_le_bytes())?;
            out.write_all(&track.missed.to_le_bytes())?;
        }
        Ok(())
    }

    /// Reads what [`Schedule::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early, a tag is unknown, or it holds more than
    /// [`TURNS`] turns.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let tip = match reader.read::<u8>()? {
            0 => None,
            1 => {
                let view = read_view(reader)?;
                let after = match reader.read::<u8>()? {
                    0 => After::Busy,
                    1 => After::Idle,
                    other => return Err(DecodeError::Tag(other)),
                };
                let shows = match reader.read::<u8>()? {
                    0 => Shows::Nothing,
                    1 => Shows::Decision,
                    other => return Err(DecodeError::Tag(other)),
                };
                Some(Tip { view, after, shows })
            }
            other => return Err(DecodeError::Tag(other)),
        };
        let count = usize::try_from(read_count(reader)?).map_err(|_| DecodeError::Invalid)?;
        if count > TURNS {
            return Err(DecodeError::Invalid);
        }
        let mut turns = VecDeque::with_capacity(count);
        for _ in 0..count {
            let view = read_view(reader)?;
            let leader = read_node(reader)?;
            let kept = match reader.read::<u8>()? {
                0 => Kept::Missed,
                1 => Kept::Kept,
                other => return Err(DecodeError::Tag(other)),
            };
            turns.push_back(Turn { view, leader, kept });
        }
        let members = read_count(reader)?;
        let mut tracks = BTreeMap::new();
        for _ in 0..members {
            let member = read_node(reader)?;
            let track = Track::new(reader.read()?, reader.read()?).ok_or(DecodeError::Invalid)?;
            // Each member once, in order.
            let after_last = tracks
                .last_key_value()
                .is_none_or(|(last, _)| *last < member);
            if !after_last {
                return Err(DecodeError::Invalid);
            }
            let _first = tracks.insert(member, track);
        }
        Ok(Self { tip, turns, tracks })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use oleaph_codec::{DecodeError, Reader};
    use oleaph_consensus::NodeId;

    use super::{Kept, LAG, OWN_TURNS, Schedule, TURNS, Track};
    use crate::block::Block;
    use crate::fixture::committee;
    use crate::view::View;
    use crate::vote::{BlockId, Certificate, Justify};

    /// A decided block in `view`, holding `commands` commands, that
    /// certifies a block of view `justify`.
    fn block(view: u64, justify: u64, commands: usize) -> Block {
        let justify = Justify::Certified(Certificate::new(
            View::new(justify),
            BlockId::GENESIS,
            BTreeMap::new(),
        ));
        Block::untimed(View::new(view), justify, vec![b"c".to_vec(); commands])
    }

    /// The members `schedule` draws for the views from `from` on, over a
    /// stretch long enough to draw each of them.
    fn drawn(schedule: &Schedule, from: u64) -> BTreeSet<NodeId> {
        (from..from.saturating_add(400))
            .filter_map(|view| schedule.leader(&committee(), View::new(view)))
            .collect()
    }

    /// The members of the tests' committee.
    fn everyone() -> BTreeSet<NodeId> {
        committee().members().collect()
    }

    /// A schedule that recorded blocks in `views`, each with a command.
    fn recorded(views: &[u64]) -> Schedule {
        let mut schedule = Schedule::default();
        let mut justify = 0;
        for view in views {
            schedule.record(&committee(), &block(*view, justify, 1));
            justify = *view;
        }
        schedule
    }

    #[test]
    fn without_misses_the_leaders_are_the_committees() {
        let schedule = recorded(&[1, 2, 3, 4, 5]);
        for view in 0..200 {
            let view = View::new(view);
            assert_eq!(
                schedule.leader(&committee(), view),
                committee().leader(view),
                "{view}"
            );
        }
    }

    /// The first view whose next two views have leaders of their own.
    fn two_leaders() -> u64 {
        let leader = |view: u64| committee().leader(View::new(view));
        (1..64)
            .find(|view: &u64| leader(view.saturating_add(1)) != leader(view.saturating_add(2)))
            .unwrap()
    }

    #[test]
    fn a_leader_that_missed_is_drawn_no_more_until_its_turn_drops_off() {
        let start = two_leaders();
        let silent = committee().leader(View::new(start + 1)).unwrap();
        let mut schedule = recorded(&[start, start + 2]);
        let missed = start + 1 + LAG + 1;
        for view in 0..missed {
            let view = View::new(view);
            assert_eq!(
                schedule.leader(&committee(), view),
                committee().leader(view),
                "{view}: too soon to tell"
            );
        }
        let mut others = everyone();
        let _silent = others.remove(&silent);
        assert_eq!(drawn(&schedule, missed), others, "all but the silent one");
        // Turns of others push the miss off the record.
        let mut justify = start + 2;
        let mut view = start + 3;
        while schedule.turns.iter().any(|turn| turn.kept == Kept::Missed) {
            schedule.record(&committee(), &block(view, justify, 1));
            justify = view;
            view += 1;
        }
        assert_eq!(schedule.turns.len(), TURNS, "the last turns only");
        assert_eq!(drawn(&schedule, view + LAG), everyone(), "drawn again");
    }

    #[test]
    fn each_member_s_own_turns_are_on_its_track() {
        let start = two_leaders();
        let silent = committee().leader(View::new(start + 1)).unwrap();
        let schedule = recorded(&[start, start + 2]);
        let missing = schedule.tracks()[&silent];
        assert_eq!(
            (missing.turns(), missing.missed()),
            (1, 1),
            "the turn it missed"
        );
        assert!(missing.missed_last(1), "its last");
        assert!(!missing.missed_last(2), "it had no more");
        assert!(!missing.missed_last(0), "nothing to miss");
        let kept: u32 = schedule
            .tracks()
            .iter()
            .filter(|(member, _)| **member != silent)
            .map(|(_, track)| {
                assert_eq!(track.missed(), 0, "kept");
                track.turns()
            })
            .sum();
        assert_eq!(kept, 2, "the others kept theirs");
    }

    #[test]
    fn a_track_keeps_its_last_turns() {
        let mut track = Track::default();
        for _ in 0..OWN_TURNS {
            track = track.after(Kept::Missed);
        }
        assert_eq!(
            (track.turns(), track.missed()),
            (OWN_TURNS, OWN_TURNS),
            "full"
        );
        assert!(track.missed_last(OWN_TURNS), "all of them");
        assert!(!track.missed_last(OWN_TURNS + 1), "no more on record");
        track = track.after(Kept::Kept);
        assert_eq!(
            (track.turns(), track.missed()),
            (OWN_TURNS, OWN_TURNS - 1),
            "the oldest drops off"
        );
        assert!(!track.missed_last(1), "kept its last");
        track = track.after(Kept::Missed).after(Kept::Missed);
        assert!(track.missed_last(2), "missed its last two");
        assert!(!track.missed_last(3), "kept the one before");
    }

    #[test]
    fn no_more_than_f_are_left_out_the_last_to_miss_first() {
        let leader = |view| committee().leader(View::new(view)).unwrap();
        let start = two_leaders();
        let schedule = recorded(&[start, start + 3]);
        let mut drawn = drawn(&schedule, start + 3 + LAG);
        assert!(!drawn.contains(&leader(start + 2)), "the last to miss");
        assert!(drawn.remove(&leader(start + 1)), "the one before is drawn");
        assert_eq!(drawn.len(), 2, "the rest");
    }

    #[test]
    fn views_left_idle_after_a_decision_shown_are_not_missed() {
        let quiet = |last: usize| {
            let mut schedule = Schedule::default();
            schedule.record(&committee(), &block(1, 0, 1));
            schedule.record(&committee(), &block(2, 1, 0));
            schedule.record(&committee(), &block(3, 2, last));
            schedule.record(&committee(), &block(20, 3, 1));
            schedule
        };
        let idle = quiet(0);
        assert!(
            idle.turns.iter().all(|turn| turn.kept == Kept::Kept),
            "nothing was left to decide"
        );
        let busy = quiet(1);
        assert_eq!(
            busy.turns
                .iter()
                .filter(|turn| turn.kept == Kept::Missed)
                .count(),
            16,
            "views 4 to 19 had a command to decide"
        );
        // A block that does not follow the one it certifies shows no
        // decision, and leaves its successors busy.
        let mut gapped = Schedule::default();
        gapped.record(&committee(), &block(1, 0, 1));
        gapped.record(&committee(), &block(3, 1, 0));
        gapped.record(&committee(), &block(4, 3, 0));
        gapped.record(&committee(), &block(6, 4, 1));
        let missed: Vec<u64> = gapped
            .turns
            .iter()
            .filter(|turn| turn.kept == Kept::Missed)
            .map(|turn| turn.view.get())
            .collect();
        assert_eq!(missed, vec![2, 5], "the views it waited for");
    }

    #[test]
    fn a_long_gap_records_only_the_last_turns() {
        let schedule = recorded(&[1, 1000]);
        assert_eq!(schedule.turns.len(), TURNS, "capped");
        let first = schedule.turns.front().map(|turn| turn.view.get());
        assert_eq!(first, Some(1000 - 31), "the last of the gap");
    }

    #[test]
    fn a_schedule_round_trips_and_damage_is_refused() {
        let decode = |bytes: &[u8]| {
            let mut reader = Reader::new(bytes);
            let schedule = Schedule::decode(&mut reader)?;
            reader.finish()?;
            Ok::<_, DecodeError>(schedule)
        };
        for schedule in [
            Schedule::default(),
            recorded(&[1, 3, 4]),
            recorded(&[1, 1000]),
        ] {
            let mut bytes = Vec::new();
            schedule.encode(&mut bytes).unwrap();
            assert_eq!(decode(&bytes), Ok(schedule.clone()), "{schedule:?}");
            let mut cut = bytes.clone();
            let _last = cut.pop();
            assert!(decode(&cut).is_err(), "cut {schedule:?}");
        }
        let mut idle = Schedule::default();
        idle.record(&committee(), &block(1, 0, 0));
        idle.record(&committee(), &block(2, 1, 0));
        let mut bytes = Vec::new();
        idle.encode(&mut bytes).unwrap();
        assert_eq!(decode(&bytes), Ok(idle.clone()), "an idle tip");
        // The tip's tag, its after and shows, and a turn's kept.
        let tip_at = 0;
        let after_at = 1 + 8;
        // The last turn's kept, before the tracks: a count, then each
        // member, its turns and its misses.
        let kept_at = bytes.len() - 1 - (4 + 20 * idle.tracks().len());
        for at in [tip_at, after_at, after_at + 1, kept_at] {
            let mut damaged = bytes.clone();
            if let Some(byte) = damaged.get_mut(at) {
                *byte = 7;
            }
            assert_eq!(decode(&damaged), Err(DecodeError::Tag(7)), "at {at}");
        }
        let mut many = vec![0];
        crate::wire::put_count(&mut many, TURNS + 1).unwrap();
        assert_eq!(decode(&many), Err(DecodeError::Invalid), "too many turns");
        // A track: more turns than kept, a miss beyond its turns, and
        // members out of order.
        let track = |member: u64, turns: u32, missed: u64| {
            let mut entry = Vec::new();
            crate::wire::put_node(&mut entry, NodeId::new(member)).unwrap();
            entry.extend_from_slice(&turns.to_le_bytes());
            entry.extend_from_slice(&missed.to_le_bytes());
            entry
        };
        let tracks = |entries: &[Vec<u8>]| {
            let mut encoded = vec![0];
            crate::wire::put_count(&mut encoded, 0).unwrap();
            crate::wire::put_count(&mut encoded, entries.len()).unwrap();
            for entry in entries {
                encoded.extend_from_slice(entry);
            }
            decode(&encoded)
        };
        assert!(
            tracks(&[track(1, 2, 0b10), track(2, OWN_TURNS, u64::MAX)]).is_ok(),
            "fit"
        );
        for (bad, why) in [
            (vec![track(1, OWN_TURNS + 1, 0)], "too many turns"),
            (vec![track(1, 2, 0b100)], "a miss beyond its turns"),
            (vec![track(2, 1, 0), track(1, 1, 0)], "out of order"),
            (vec![track(1, 1, 0), track(1, 1, 0)], "twice"),
        ] {
            assert_eq!(tracks(&bad), Err(DecodeError::Invalid), "{why}");
        }
    }
}
