//! When a member of a committee lapses so far, on its own turns as
//! leader, that it is to be replaced, as ICP judges its nodes: by how
//! far its rate of missed turns runs past the committee's, so that a
//! committee that is slow as a whole, as on a bad network, replaces no
//! one.
//!
//! A turn a member missed is its own fault: with `n = 3f + 1`, the
//! honest members are a quorum by themselves, so the faulty cannot keep
//! an honest leader's block out of the chain.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};

use oleaph_bft::dag::{OWN_TURNS, Track};
use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::NodeId;

/// A percent of a rate of missed turns, in basis points.
const PERCENT: u32 = 100;
/// A rate of missed turns in basis points: 10 000 is every turn missed.
const WHOLE: u32 = 100 * PERCENT;

/// When a member lapses so far, on its own turns as leader, that it is
/// to be replaced.
///
/// A member is a candidate once it has led `least` turns or more and its
/// rate of missed turns is over the rate of the committee's 75th
/// percentile by more than `margin` percent. It has plainly stopped once
/// it missed its last `stop` turns while the others keep theirs
/// ([`Lapses::assess`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Lapses {
    margin: u8,
    least: u8,
    stop: u8,
}

impl Lapses {
    /// A margin of `margin` percent over at least `least` turns, and a
    /// stop after `stop` missed turns in a row; or `None` unless the
    /// margin is a percentage and the turns are ones a track keeps
    /// ([`OWN_TURNS`]), with `stop` at least 1.
    #[must_use]
    pub fn new(margin: u8, least: u8, stop: u8) -> Option<Self> {
        let kept = |turns: u8| u32::from(turns) <= OWN_TURNS;
        (margin <= 100 && kept(least) && stop >= 1 && kept(stop)).then_some(Self {
            margin,
            least,
            stop,
        })
    }

    /// The margin, in percent over the committee's 75th percentile.
    #[must_use]
    pub const fn margin(self) -> u8 {
        self.margin
    }

    /// The fewest turns a candidate has led.
    #[must_use]
    pub const fn least(self) -> u8 {
        self.least
    }

    /// The missed turns in a row that tell a member plainly stopped.
    #[must_use]
    pub const fn stop(self) -> u8 {
        self.stop
    }

    pub(super) fn encode(self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&[self.margin, self.least, self.stop])
    }

    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Self::new(reader.read()?, reader.read()?, reader.read()?).ok_or(DecodeError::Invalid)
    }

    /// Which members to replace, by `tracks`, each member's own last
    /// turns as leader.
    #[must_use]
    pub fn assess(self, tracks: &BTreeMap<NodeId, Track>) -> Assessment {
        let bar = percentile(tracks.values().map(|track| rate(*track)).collect())
            .saturating_add(u32::from(self.margin).saturating_mul(PERCENT));
        let mut assessment = Assessment::default();
        for (member, track) in tracks {
            if self.stopped(*member, tracks) {
                let _new = assessment.stopped.insert(*member);
            } else if track.turns() >= u32::from(self.least) && rate(*track) > bar {
                let _new = assessment.lapsed.insert(*member);
            }
        }
        assessment
    }

    /// Whether `member` missed its last [`Lapses::stop`] turns while
    /// every other member that led a turn kept its last.
    fn stopped(self, member: NodeId, tracks: &BTreeMap<NodeId, Track>) -> bool {
        tracks
            .get(&member)
            .is_some_and(|track| track.missed_last(u32::from(self.stop)))
            && tracks
                .iter()
                .filter(|(other, _)| **other != member)
                .all(|(_, track)| !track.missed_last(1))
    }
}

impl Default for Lapses {
    /// Over 50% after 8 turns, as ICP measures its nodes; a stop after 3
    /// missed turns in a row.
    fn default() -> Self {
        Self {
            margin: 50,
            least: 8,
            stop: 3,
        }
    }
}

/// Which members of a committee [`Lapses`] tell to replace.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Assessment {
    stopped: BTreeSet<NodeId>,
    lapsed: BTreeSet<NodeId>,
}

impl Assessment {
    /// The members that plainly stopped, which the committee replaces of
    /// its own accord.
    #[must_use]
    pub const fn stopped(&self) -> &BTreeSet<NodeId> {
        &self.stopped
    }

    /// The members that lapsed past the margin but did not plainly stop,
    /// which operators look at before they replace them.
    #[must_use]
    pub const fn lapsed(&self) -> &BTreeSet<NodeId> {
        &self.lapsed
    }
}

/// The rate of `track`'s missed turns, in basis points; none for no
/// turns.
fn rate(track: Track) -> u32 {
    track
        .missed()
        .saturating_mul(WHOLE)
        .checked_div(track.turns())
        .unwrap_or(0)
}

/// The 75th percentile of `rates`, by nearest rank; none of none.
fn percentile(mut rates: Vec<u32>) -> u32 {
    rates.sort_unstable();
    // The rank, from 1, is the least of at least three quarters.
    let rank = rates.len().saturating_mul(3).div_ceil(4);
    rank.checked_sub(1)
        .and_then(|index| rates.get(index))
        .copied()
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use oleaph_bft::dag::{OWN_TURNS, Track};
    use oleaph_consensus::NodeId;

    use super::{Lapses, percentile};

    #[test]
    fn lapses_are_percentages_of_turns_a_track_keeps() {
        let turns = u8::try_from(OWN_TURNS).unwrap();
        assert_eq!(
            Lapses::new(100, turns, turns).map(|lapses| (
                lapses.margin(),
                lapses.least(),
                lapses.stop()
            )),
            Some((100, turns, turns))
        );
        assert_eq!(Lapses::new(0, 0, 1).map(Lapses::stop), Some(1));
        for (margin, least, stop) in [
            (101, 8, 3),
            (50, turns + 1, 3),
            (50, 8, 0),
            (50, 8, turns + 1),
        ] {
            assert_eq!(
                Lapses::new(margin, least, stop),
                None,
                "{margin} {least} {stop}"
            );
        }
        assert_eq!(
            Lapses::default(),
            Lapses::new(50, 8, 3).unwrap(),
            "ICP's margin"
        );
    }

    /// A track of `turns` turns, of which the last are `missed` as set
    /// bits, the last the lowest.
    fn track(turns: u32, missed: u64) -> Track {
        Track::new(turns, missed).unwrap()
    }

    fn tracks(each: &[(u64, Track)]) -> BTreeMap<NodeId, Track> {
        each.iter()
            .map(|(node, track)| (NodeId::new(*node), *track))
            .collect()
    }

    fn ids(nodes: &[u64]) -> Vec<NodeId> {
        nodes.iter().map(|node| NodeId::new(*node)).collect()
    }

    #[test]
    fn a_member_that_stopped_while_the_others_keep_theirs_is_replaced() {
        let lapses = Lapses::default();
        let kept = track(20, 0);
        let stopped = tracks(&[(1, kept), (2, kept), (3, kept), (4, track(5, 0b111))]);
        let assessment = lapses.assess(&stopped);
        assert_eq!(
            assessment.stopped().iter().copied().collect::<Vec<_>>(),
            ids(&[4])
        );
        assert!(assessment.lapsed().is_empty(), "stopped, not lapsed");
        let two_turns = tracks(&[(1, kept), (2, kept), (3, kept), (4, track(2, 0b11))]);
        assert!(
            lapses.assess(&two_turns).stopped().is_empty(),
            "fewer than its stop"
        );
        let came_back = tracks(&[(1, kept), (2, kept), (3, kept), (4, track(5, 0b110))]);
        assert!(
            lapses.assess(&came_back).stopped().is_empty(),
            "it kept its last"
        );
        let others_too = tracks(&[
            (1, track(20, 1)),
            (2, kept),
            (3, kept),
            (4, track(5, 0b111)),
        ]);
        assert!(
            lapses.assess(&others_too).stopped().is_empty(),
            "another missed its last too"
        );
        let unled = tracks(&[
            (1, Track::default()),
            (2, kept),
            (3, kept),
            (4, track(5, 0b111)),
        ]);
        assert_eq!(
            lapses.assess(&unled).stopped().len(),
            1,
            "one that led no turn missed none"
        );
    }

    #[test]
    fn a_member_lapses_past_the_committee_s_75th_percentile_by_the_margin() {
        let lapses = Lapses::default();
        // Rates of 0%, 10%, 20% and 75%: the 75th percentile is 20%.
        let slow = tracks(&[
            (1, track(20, 0)),
            (2, track(20, 0b11 << 4)),
            (3, track(20, 0b1111 << 4)),
            (4, track(20, 0b1111_1111_1111_1110)),
        ]);
        let assessment = lapses.assess(&slow);
        assert_eq!(
            assessment.lapsed().iter().copied().collect::<Vec<_>>(),
            ids(&[4])
        );
        assert!(assessment.stopped().is_empty(), "it kept its last");
        let at_the_margin = tracks(&[
            (1, track(20, 0)),
            (2, track(20, 0b11 << 4)),
            (3, track(20, 0b1111 << 4)),
            (4, track(20, 0b111_1111_1111_1110)),
        ]);
        assert!(
            lapses.assess(&at_the_margin).lapsed().is_empty(),
            "70% is not over 20% by more than 50%"
        );
        let few = tracks(&[
            (1, track(20, 0)),
            (2, track(20, 0)),
            (3, track(20, 0)),
            (4, track(7, 0b11_1110)),
        ]);
        assert!(
            lapses.assess(&few).lapsed().is_empty(),
            "fewer turns than the least"
        );
        let eight = tracks(&[
            (1, track(20, 0)),
            (2, track(20, 0)),
            (3, track(20, 0)),
            (4, track(8, 0b111_1110)),
        ]);
        assert_eq!(
            lapses.assess(&eight).lapsed().len(),
            1,
            "as many as the least"
        );
    }

    #[test]
    fn a_committee_slow_as_a_whole_replaces_no_one() {
        let slow = track(20, 0b1010_1010_1010_1010_1010);
        let slower = track(20, 0b1110_1110_1110_1110_1110);
        let all = tracks(&[(1, slow), (2, slow), (3, slower), (4, slower)]);
        assert_eq!(Lapses::default().assess(&all), super::Assessment::default());
    }

    #[test]
    fn the_75th_percentile_is_the_nearest_rank() {
        for (rates, expected) in [
            (vec![], 0),
            (vec![7], 7),
            (vec![4, 3, 2, 1], 3),
            (vec![1, 2, 3, 4, 5], 4),
            (vec![1, 2, 3, 4, 5, 6, 7, 8], 6),
        ] {
            assert_eq!(percentile(rates.clone()), expected, "{rates:?}");
        }
    }
}
