//! Who proposes in each view, by rank: members drawn by a hash of the
//! view, from the committee less those that missed their turn lately.
//!
//! Every view has one block on the decided chain, since a replica moves
//! on to a view only on a notarized block of the view before. Its
//! proposer kept its turn; when it is not the top-ranked proposer of the
//! view, the top one missed its turn: it was down, silent or slow, or
//! proposed twice. A member whose last turn on record was missed is
//! drawn no more, until that turn drops off the record and it is drawn
//! again: if it is still silent, it misses once more. A turn drops off
//! once [`SPAN`] views came after the window's end.
//!
//! A top proposer that sealed two blocks in its view may still see one
//! of them decided, and so keep its turn by the chain alone. Proof that
//! it equivocated, once a decided block holds it, counts its turn of
//! that view missed all the same ([`Schedule::expose`]).
//!
//! The record is part of the decided state: every replica that applied
//! the same blocks, or took the same checkpoint, draws the same
//! proposers. It looks only at the turns of the [`SPAN`] views that end
//! [`LAG`] views before the view drawn, which replicas that keep up
//! decided alike by then, however far past them each decided. One that
//! lags may draw otherwise for a while; it notarizes no block it does not
//! take for its rank's, which costs it shares, never safety.

use std::cmp;
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, VecDeque};
use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::NodeId;

use crate::chain::block::Block;
use crate::committee::{Committee, Ranking, rank};
use crate::view::View;
use crate::wire::{put_count, put_node, put_view, read_count, read_node, read_view};

/// How many views before the view drawn the turns it looks at end: those
/// of later views may not yet be decided by every replica that keeps up.
pub const LAG: u64 = 8;

/// How many views the turns a ranking looks at span: a member that missed
/// is drawn again once this many views came after its turn, unless it
/// missed again.
pub const SPAN: u64 = 16;

/// How many turns the record keeps: every turn of the views a ranking
/// looks at, two to a view at most, for a replica that decided up to the
/// view before the one drawn: `2 (SPAN + LAG)`.
pub const TURNS: usize = 48;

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

    /// The same, after one more turn, which it kept.
    pub(crate) const fn kept(self) -> Self {
        self.after(Kept::Kept)
    }

    /// The same, after one more turn, which it missed.
    pub(crate) const fn lapsed(self) -> Self {
        self.after(Kept::Missed)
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
    /// A block it proposed was decided.
    Kept,
    /// It held the top rank of its view, and the block decided there is
    /// another's.
    Missed,
}

/// Whether a turn of `view` is too old for any ranking once `at` is
/// decided: [`SPAN`] + [`LAG`] views or more before it.
const fn forgotten(view: View, at: View) -> bool {
    view.get().saturating_add(SPAN).saturating_add(LAG) <= at.get()
}

/// One turn: the view, its leader, and whether the leader kept it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Turn {
    view: View,
    leader: NodeId,
    kept: Kept,
}

/// The last turns the decided blocks record, and the proposers they
/// draw.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Schedule {
    /// Oldest first, [`TURNS`] at most.
    turns: VecDeque<Turn>,
    /// Each member's own last turns, since the committee began.
    tracks: BTreeMap<NodeId, Track>,
    /// The views members equivocated in, by proof a decided block holds,
    /// each counted once, with the view of the block that held it, of the
    /// last [`SPAN`] + [`LAG`] views. A ranking counts the turn missed as
    /// of the block's view, not the view the member equivocated in: a
    /// replica that decided only up to [`LAG`] views before a view it
    /// ranks still knows every proof the ranking counts.
    exposed: BTreeMap<(View, NodeId), View>,
}

impl Schedule {
    /// The proposers of `view` in `committee` by rank: drawn from the
    /// members less those whose last turn on record, of the turns of the
    /// [`SPAN`] views that end [`LAG`] views before `view`, they missed. It leaves out `f`
    /// at most, those that missed last first, so that the members drawn
    /// from are a quorum.
    #[must_use]
    pub fn ranking(&self, committee: &Committee, view: View) -> Ranking {
        let before = view.get().saturating_sub(LAG);
        let since = before.saturating_sub(SPAN);
        let mut last: BTreeMap<NodeId, Turn> = BTreeMap::new();
        let window = self
            .turns
            .iter()
            .filter(|turn| (since..before).contains(&turn.view.get()));
        for turn in window {
            let _older = last.insert(turn.leader, *turn);
        }
        // A proof that a member equivocated counts a turn missed, as of
        // the view of the block that held it, even where the member kept
        // its turn by the chain.
        let exposed = self
            .exposed
            .iter()
            .filter(|(_, at)| (since..before).contains(&at.get()));
        for ((_, leader), at) in exposed {
            if last.get(leader).is_none_or(|turn| turn.view <= *at) {
                let missed = Turn {
                    view: *at,
                    leader: *leader,
                    kept: Kept::Missed,
                };
                let _kept = last.insert(*leader, missed);
            }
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
        rank(view, candidates)
    }

    /// Each member's own last turns on record, by member: the members that
    /// had none have none.
    #[must_use]
    pub const fn tracks(&self) -> &BTreeMap<NodeId, Track> {
        &self.tracks
    }

    /// Records the turns that `block`, the next decided block, shows:
    /// its proposer kept its turn, and the top-ranked proposer of its
    /// view, when that is another, missed its.
    pub fn record(&mut self, committee: &Committee, block: &Block) {
        let view = block.view();
        let ranking = self.ranking(committee, view);
        let proposer = ranking.at(block.rank());
        if let Some(top) = ranking.top().filter(|top| Some(*top) != proposer) {
            self.take(view, top, Kept::Missed);
        }
        if let Some(proposer) = proposer {
            self.take(view, proposer, Kept::Kept);
        }
        self.exposed.retain(|_, at| !forgotten(*at, view));
    }

    /// Records that `member` equivocated in `view`, as a block of the view
    /// `at`, the last decided, proves: a turn of `at` counts missed, on
    /// its track too, once for each view it equivocated in. It takes no proof of a view of [`SPAN`] +
    /// [`LAG`] views or more before `at`, which no ranking looks at any
    /// more, nor of a view not before it, nor of one who is not a member.
    pub fn expose(&mut self, committee: &Committee, at: View, (view, member): (View, NodeId)) {
        if view >= at || forgotten(view, at) || committee.key(member).is_none() {
            return;
        }
        if let Entry::Vacant(entry) = self.exposed.entry((view, member)) {
            let _at = entry.insert(at);
            let track = self.tracks.entry(member).or_default();
            *track = track.after(Kept::Missed);
        }
    }

    /// Records a turn of `view`: `leader`'s, kept or missed.
    fn take(&mut self, view: View, leader: NodeId, kept: Kept) {
        self.turns.push_back(Turn { view, leader, kept });
        let track = self.tracks.entry(leader).or_default();
        *track = track.after(kept);
        let excess = self.turns.len().saturating_sub(TURNS);
        let _oldest = self.turns.drain(..excess);
    }

    /// Writes the record: the turns, each member's track, then the views
    /// members equivocated in.
    ///
    /// # Errors
    ///
    /// When `out` fails.
    pub(crate) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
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
        put_count(out, self.exposed.len())?;
        for ((view, member), at) in &self.exposed {
            put_view(out, *view)?;
            put_node(out, *member)?;
            put_view(out, *at)?;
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
        let exposures = read_count(reader)?;
        let mut exposed = BTreeMap::new();
        for _ in 0..exposures {
            let entry = (read_view(reader)?, read_node(reader)?);
            let at = read_view(reader)?;
            // Each once, in order, proved by a later block.
            let ordered = exposed
                .last_key_value()
                .is_none_or(|(last, _)| *last < entry);
            if !ordered || entry.0 >= at {
                return Err(DecodeError::Invalid);
            }
            let _new = exposed.insert(entry, at);
        }
        Ok(Self {
            turns,
            tracks,
            exposed,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use oleaph_codec::{DecodeError, Reader};
    use oleaph_consensus::NodeId;

    use super::{Kept, LAG, OWN_TURNS, SPAN, Schedule, TURNS, Track};
    use crate::chain::block::Block;
    use crate::chain::vote::{BlockId, Certificate, Justify, Stage};
    use crate::fixture::committee;
    use crate::view::{Rank, Time, View};

    /// A decided block of `rank` in `view`, on a block of the view before.
    fn block(view: u64, rank: Rank) -> Block {
        let justify = Justify::Certified(Certificate::new(
            (
                View::new(view.saturating_sub(1)),
                Stage::Notarize(Rank::TOP),
            ),
            BlockId::GENESIS,
            BTreeMap::new(),
        ));
        Block::new((View::new(view), rank), justify, Time::ZERO, Vec::new())
    }

    /// The second rank.
    fn second() -> Rank {
        Rank::TOP.next().unwrap()
    }

    /// The top-ranked proposer of `view` in the committee.
    fn top(view: u64) -> NodeId {
        committee().ranking(View::new(view)).top().unwrap()
    }

    /// The members `schedule` draws at any rank for the views from `from`
    /// on, over a stretch shorter than [`SPAN`].
    fn drawn(schedule: &Schedule, from: u64) -> BTreeSet<NodeId> {
        (from..from.saturating_add(SPAN >> 1))
            .flat_map(|view| {
                let ranking = schedule.ranking(&committee(), View::new(view));
                ranking
                    .proposers()
                    .map(|(_, member)| member)
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// The members of the tests' committee.
    fn everyone() -> BTreeSet<NodeId> {
        committee().members().collect()
    }

    /// A schedule that recorded a block in each view of `views`, of the
    /// rank given.
    fn recorded(views: &[(u64, Rank)]) -> Schedule {
        let mut schedule = Schedule::default();
        for (view, rank) in views {
            schedule.record(&committee(), &block(*view, *rank));
        }
        schedule
    }

    #[test]
    fn without_misses_the_rankings_are_the_committees() {
        let schedule = recorded(&[1, 2, 3, 4, 5].map(|view| (view, Rank::TOP)));
        assert!(
            schedule.turns.iter().all(|turn| turn.kept == Kept::Kept),
            "every top kept its turn"
        );
        for view in 0..200 {
            let view = View::new(view);
            assert_eq!(
                schedule.ranking(&committee(), view),
                committee().ranking(view),
                "{view}"
            );
        }
    }

    #[test]
    fn a_top_that_missed_is_drawn_no_more_until_its_turn_drops_off() {
        let silent = top(2);
        let mut schedule = recorded(&[(1, Rank::TOP), (2, second()), (3, Rank::TOP)]);
        let missed = 2 + LAG + 1;
        for view in 0..missed {
            let view = View::new(view);
            assert_eq!(
                schedule.ranking(&committee(), view),
                committee().ranking(view),
                "{view}: too soon to tell"
            );
        }
        let mut others = everyone();
        let _silent = others.remove(&silent);
        assert_eq!(drawn(&schedule, missed), others, "all but the silent one");
        let back = 2 + LAG + SPAN + 1;
        assert!(
            (missed..back).all(|view| {
                schedule
                    .ranking(&committee(), View::new(view))
                    .of(silent)
                    .is_none()
            }),
            "at no rank"
        );
        assert_eq!(drawn(&schedule, back), everyone(), "until its turn is old");
        // Turns of others push the miss off the record.
        let mut view = 4;
        while schedule.turns.iter().any(|turn| turn.kept == Kept::Missed) {
            schedule.record(&committee(), &block(view, Rank::TOP));
            view += 1;
        }
        assert_eq!(schedule.turns.len(), TURNS, "the last turns only");
        assert_eq!(drawn(&schedule, view + LAG), everyone(), "drawn again");
    }

    #[test]
    fn each_member_s_own_turns_are_on_its_track() {
        let silent = top(2);
        let schedule = recorded(&[(1, Rank::TOP), (2, second())]);
        let missing = schedule.tracks()[&silent];
        let own = u32::from(top(1) == silent);
        assert_eq!(
            (missing.turns(), missing.missed()),
            (1 + own, 1),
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
        assert_eq!(kept, 2 - own, "the others kept theirs");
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
        // Two views in a row whose tops differ, and whose second view's
        // second rank is not the first view's top, which would keep a turn.
        let start = (1..64)
            .find(|view: &u64| {
                let next = view + 1;
                top(*view) != top(next)
                    && committee().ranking(View::new(next)).at(second()) != Some(top(*view))
            })
            .unwrap();
        let schedule = recorded(&[(start, second()), (start + 1, second())]);
        let mut drawn = drawn(&schedule, start + 1 + LAG + 1);
        assert!(!drawn.contains(&top(start + 1)), "the last to miss");
        assert!(drawn.remove(&top(start)), "the one before is drawn");
        assert_eq!(drawn.len(), 2, "the rest");
    }

    #[test]
    fn the_record_keeps_every_turn_a_ranking_looks_at() {
        assert_eq!(u64::try_from(TURNS), Ok(2 * (SPAN + LAG)));
    }

    #[test]
    fn the_record_keeps_only_the_last_turns() {
        let views: Vec<_> = (1..100).map(|view| (view, second())).collect();
        let schedule = recorded(&views);
        assert_eq!(schedule.turns.len(), TURNS, "capped");
        let last = schedule.turns.back().map(|turn| turn.view.get());
        assert_eq!(last, Some(99), "the last");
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
            recorded(&[(1, Rank::TOP), (2, second()), (3, Rank::TOP)]),
            recorded(&(1..100).map(|view| (view, second())).collect::<Vec<_>>()),
            exposed(),
        ] {
            let mut bytes = Vec::new();
            schedule.encode(&mut bytes).unwrap();
            assert_eq!(decode(&bytes), Ok(schedule.clone()), "{schedule:?}");
            let mut cut = bytes.clone();
            let _last = cut.pop();
            assert!(decode(&cut).is_err(), "cut {schedule:?}");
        }
        let schedule = recorded(&[(1, Rank::TOP), (2, second())]);
        let mut bytes = Vec::new();
        schedule.encode(&mut bytes).unwrap();
        // The last turn's kept, before the tracks (a count, then each
        // member, its turns and its misses) and the count of exposures.
        let kept_at = bytes.len() - 1 - (4 + 20 * schedule.tracks().len()) - 4;
        let mut damaged = bytes.clone();
        if let Some(byte) = damaged.get_mut(kept_at) {
            *byte = 7;
        }
        assert_eq!(decode(&damaged), Err(DecodeError::Tag(7)), "a turn's kept");
        let mut many = Vec::new();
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
            let mut encoded = Vec::new();
            crate::wire::put_count(&mut encoded, 0).unwrap();
            crate::wire::put_count(&mut encoded, entries.len()).unwrap();
            for entry in entries {
                encoded.extend_from_slice(entry);
            }
            crate::wire::put_count(&mut encoded, 0).unwrap();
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

    /// A schedule that recorded top blocks of views 1 to 4, the last
    /// holding proof that view 2's top proposer equivocated there.
    fn exposed() -> Schedule {
        let mut schedule = recorded(&[1, 2, 3, 4].map(|view| (view, Rank::TOP)));
        schedule.expose(&committee(), View::new(4), (View::new(2), top(2)));
        schedule
    }

    #[test]
    fn a_proposer_proved_to_equivocate_is_drawn_no_more_though_it_kept_its_turn() {
        let cheat = top(2);
        let schedule = exposed();
        assert!(
            schedule.turns.iter().all(|turn| turn.kept == Kept::Kept),
            "every top kept its turn by the chain"
        );
        let counted = 4 + LAG + 1;
        assert!(
            (0..counted).all(|view| {
                let view = View::new(view);
                schedule.ranking(&committee(), view) == committee().ranking(view)
            }),
            "not before the block that holds the proof is old enough"
        );
        let mut others = everyone();
        let _cheat = others.remove(&cheat);
        assert_eq!(drawn(&schedule, counted), others, "all but the cheat");
        let back = 4 + LAG + SPAN + 1;
        assert_eq!(drawn(&schedule, back), everyone(), "until the proof is old");
        let track = schedule.tracks()[&cheat];
        assert_eq!(track.missed(), 1, "a missed turn on its track");
        assert!(track.missed_last(1), "the last");
    }

    #[test]
    fn a_proof_counts_once_and_only_of_a_recent_view_of_a_member() {
        let cheat = top(2);
        let mut schedule = exposed();
        let once = schedule.clone();
        schedule.expose(&committee(), View::new(5), (View::new(2), cheat));
        assert_eq!(schedule, once, "the same view again");
        let late = View::new(2 + SPAN + LAG);
        schedule.expose(&committee(), late, (View::new(2), cheat));
        schedule.expose(&committee(), late, (View::new(1), cheat));
        assert_eq!(schedule, once, "too old to count");
        schedule.expose(&committee(), View::new(4), (View::new(4), cheat));
        schedule.expose(&committee(), View::new(4), (View::new(9), cheat));
        assert_eq!(schedule, once, "not before the block");
        schedule.expose(&committee(), View::new(4), (View::new(3), NodeId::new(9)));
        assert_eq!(schedule, once, "not a member");
        schedule.expose(&committee(), View::new(5), (View::new(3), cheat));
        assert_eq!(
            schedule.tracks()[&cheat].missed(),
            2,
            "another view counts again"
        );
    }

    #[test]
    fn a_proof_drops_off_once_no_ranking_looks_at_its_block() {
        let mut schedule = exposed();
        assert_eq!(schedule.exposed.len(), 1);
        let last = 4 + SPAN + LAG;
        for view in 5..last {
            schedule.record(&committee(), &block(view, Rank::TOP));
        }
        assert_eq!(schedule.exposed.len(), 1, "still looked at");
        schedule.record(&committee(), &block(last, Rank::TOP));
        assert!(schedule.exposed.is_empty(), "forgotten");
    }

    #[test]
    fn exposures_out_of_order_or_proved_too_soon_do_not_decode() {
        let decode = |exposures: &[(u64, u64, u64)]| {
            let mut bytes = Vec::new();
            crate::wire::put_count(&mut bytes, 0).unwrap();
            crate::wire::put_count(&mut bytes, 0).unwrap();
            crate::wire::put_count(&mut bytes, exposures.len()).unwrap();
            for (view, member, at) in exposures {
                crate::wire::put_view(&mut bytes, View::new(*view)).unwrap();
                crate::wire::put_node(&mut bytes, NodeId::new(*member)).unwrap();
                crate::wire::put_view(&mut bytes, View::new(*at)).unwrap();
            }
            let mut reader = Reader::new(&bytes);
            Schedule::decode(&mut reader)
        };
        assert!(decode(&[(1, 1, 2), (1, 2, 2), (2, 1, 3)]).is_ok(), "fit");
        for (bad, why) in [
            (vec![(1, 2, 2), (1, 1, 2)], "out of order"),
            (vec![(1, 1, 2), (1, 1, 3)], "twice"),
            (vec![(2, 1, 2)], "proved in its own view"),
        ] {
            assert_eq!(decode(&bad), Err(DecodeError::Invalid), "{why}");
        }
    }
}
