//! What a member holds of the epochs of its shard beyond the one it
//! decides in: how each it knew of began, for one that still believes
//! an earlier committee, and how each member of its own committee
//! keeps up, for the committee to tell which to replace.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Write as _};
use std::path::PathBuf;

use oleaph_codec::Reader;
use oleaph_consensus::NodeId;

use crate::checkpoint::Succession;
use crate::dag::Handover;
use crate::vertex::attest::Certificate;
use crate::view::Epoch;
use crate::wire::{put_count, read_count};

/// How many successions a member keeps: the newest.
const KEPT: usize = 64;

/// How the epochs a member sat in began, the newest [`KEPT`] of them,
/// in a file it writes anew for each.
#[derive(Debug)]
pub(super) struct Eras {
    path: PathBuf,
    known: Vec<Succession>,
}

impl Eras {
    /// Those the file at `path` holds: none when there is no file.
    ///
    /// # Errors
    ///
    /// When the file cannot be read, or does not hold what
    /// [`Eras::entered`] wrote.
    pub(super) fn open(path: PathBuf) -> io::Result<Self> {
        let known = match fs::read(&path) {
            Ok(bytes) => read(&bytes).map_err(io::Error::other)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(error),
        };
        Ok(Self { path, known })
    }

    /// How each epoch after `epoch` began, in order, as far as the
    /// member knows.
    pub(super) fn since(&self, epoch: Epoch) -> Vec<Succession> {
        let later = self.known.iter();
        later.filter(|era| era.epoch() > epoch).cloned().collect()
    }

    /// Notes that the committee of the epoch `handover` began signed
    /// the headers of `entered`, which shows the epoch began as it
    /// says: once for each epoch, and written down before it returns.
    ///
    /// # Errors
    ///
    /// When the file cannot be written.
    pub(super) fn entered(&mut self, handover: &Handover, entered: &Certificate) -> io::Result<()> {
        let last = self.known.last().map(Succession::epoch);
        if last.is_some_and(|last| last >= handover.epoch()) {
            return Ok(());
        }
        self.known.push(handover.succession(entered.clone()));
        let surplus = self.known.len().saturating_sub(KEPT);
        drop(self.known.drain(..surplus));
        self.write()
    }

    /// Writes the file anew: in full beside it, then in its place.
    fn write(&self) -> io::Result<()> {
        let mut bytes = Vec::new();
        put_count(&mut bytes, self.known.len())?;
        for era in &self.known {
            era.encode(&mut bytes)?;
        }
        let beside = self.path.with_extension("new");
        let mut file = File::create(&beside)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        fs::rename(&beside, &self.path)?;
        match self.path.parent() {
            Some(dir) => File::open(dir)?.sync_all(),
            None => Ok(()),
        }
    }
}

/// What [`Eras::write`] wrote.
fn read(bytes: &[u8]) -> Result<Vec<Succession>, oleaph_codec::DecodeError> {
    let mut reader = Reader::new(bytes);
    let count = read_count(&mut reader)?;
    let known = (0..count).map(|_| Succession::decode(&mut reader));
    let known = known.collect::<Result<_, _>>()?;
    reader.finish()?;
    Ok(known)
}

/// How each member of a committee kept up in the sub-DAGs its epoch
/// committed, as this member saw them since it started.
///
/// A sub-DAG after the first it saw is a turn of every member, kept
/// by those that made a block of it or of the one before: a leader's
/// block of the round before its own is in the sub-DAG that block
/// committed, and a slow member's is in the one after. A member that
/// is down made none of either.
#[derive(Debug, Clone, Default)]
pub(super) struct Tracks {
    each: BTreeMap<NodeId, Track>,
    /// Who made the blocks of the sub-DAG counted last.
    before: Option<BTreeSet<NodeId>>,
}

impl Tracks {
    /// Counts a sub-DAG whose blocks `made` made, as a turn of each of
    /// `members` if it is not the first.
    pub(super) fn count(
        &mut self,
        members: impl IntoIterator<Item = NodeId>,
        made: BTreeSet<NodeId>,
    ) {
        let Some(before) = self.before.take() else {
            self.before = Some(made);
            return;
        };
        let either: BTreeSet<NodeId> = made.union(&before).copied().collect();
        self.before = Some(made);
        for member in members {
            let track = self.each.entry(member).or_default();
            *track = if either.contains(&member) {
                track.kept()
            } else {
                track.lapsed()
            };
        }
    }

    /// Each member's last turns.
    pub(super) const fn each(&self) -> &BTreeMap<NodeId, Track> {
        &self.each
    }
}

/// How many of its last turns are kept for each member, to tell how
/// often it fails: those it kept and those it missed.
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

/// Whether a member kept its turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kept {
    /// It made a block the committee committed about then.
    Kept,
    /// It made none.
    Missed,
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::fs;

    use oleaph_consensus::NodeId;

    use super::{Eras, KEPT, OWN_TURNS, Track, Tracks};
    use crate::checkpoint::Succession;
    use crate::dag::{Applied, Config, Handover, Scores};
    use crate::fixture::{change_in, key, vouchers};
    use crate::vertex::attest::Certificate;
    use crate::view::Epoch;

    #[test]
    fn a_track_holds_its_last_turns_and_no_more() {
        let mut track = Track::default().lapsed();
        for _ in 1..OWN_TURNS {
            track = track.kept();
        }
        assert_eq!((track.turns(), track.missed()), (OWN_TURNS, 1), "full");
        assert_eq!(Track::new(track.turns(), 1 << 63), Some(track));
        // One more turn pushes the oldest out, and the count stays.
        let next = track.kept();
        assert_eq!((next.turns(), next.missed()), (OWN_TURNS, 0), "the oldest");
        assert!(next.lapsed().missed_last(1), "the last one");
        assert!(!next.lapsed().missed_last(2), "not the one before");
        assert!(!next.missed_last(1), "it kept the last");
        // Every turn missed: as many as it had, and none is not a turn.
        let mut never = Track::default();
        for had in 1..=OWN_TURNS {
            never = never.lapsed();
            assert!(never.missed_last(had), "all {had}");
        }
        assert!(!never.missed_last(0), "no turns");
        assert!(
            !Track::default().lapsed().missed_last(2),
            "one it never had"
        );
    }

    /// How each of the `count` epochs after the first began, each with
    /// the committee of the first.
    fn handovers(count: u64) -> Vec<Handover> {
        let mut member = Config::new(NodeId::new(1), key(1), vouchers(), Epoch::FIRST);
        let began = (1..=count).map(|epoch| {
            let change = change_in(member.vouchers().domain(), epoch, &[1, 2, 3, 4]);
            let handover = Handover::after(&member, &change, Scores::default()).unwrap();
            member = handover.seat(member.clone());
            handover
        });
        began.collect()
    }

    fn headers() -> Certificate {
        Certificate::of(Applied::NONE, [])
    }

    fn epochs(began: &[Succession]) -> Vec<u64> {
        began.iter().map(|era| era.epoch().get()).collect()
    }

    #[test]
    fn a_member_keeps_how_each_epoch_began_once_it_is_shown() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("eras");
        let mut eras = Eras::open(path.clone()).unwrap();
        assert!(eras.since(Epoch::FIRST).is_empty(), "no file");
        let began = handovers(3);
        eras.entered(&began[0], &headers()).unwrap();
        eras.entered(&began[1], &headers()).unwrap();
        let written = fs::read(&path).unwrap();
        // What it noted already, it does not note or write again.
        eras.entered(&began[1], &headers()).unwrap();
        eras.entered(&began[0], &headers()).unwrap();
        assert_eq!(fs::read(&path).unwrap(), written);
        assert_eq!(epochs(&eras.since(Epoch::FIRST)), [1, 2]);
        assert_eq!(epochs(&eras.since(Epoch::new(1))), [2], "those after");
        assert!(eras.since(Epoch::new(2)).is_empty());
        assert_eq!(
            eras.since(Epoch::FIRST)[0],
            began[0].succession(headers()),
            "the change, and what shows it"
        );

        // A member that starts again holds them.
        let mut again = Eras::open(path.clone()).unwrap();
        assert_eq!(again.since(Epoch::FIRST), eras.since(Epoch::FIRST));
        again.entered(&began[2], &headers()).unwrap();
        assert_eq!(epochs(&again.since(Epoch::FIRST)), [1, 2, 3]);
        assert!(!path.with_extension("new").exists(), "moved into place");

        // A file that holds anything else is not read as none.
        let mut torn = fs::read(&path).unwrap();
        let _last = torn.pop();
        fs::write(&path, &torn).unwrap();
        assert!(Eras::open(path.clone()).is_err(), "cut short");
        torn.extend([0, 0]);
        fs::write(&path, &torn).unwrap();
        assert!(Eras::open(path).is_err(), "more than it wrote");
    }

    #[test]
    fn a_member_keeps_the_newest_epochs_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("eras");
        let mut eras = Eras::open(path.clone()).unwrap();
        let most = u64::try_from(KEPT).unwrap();
        for handover in handovers(most.saturating_add(2)) {
            eras.entered(&handover, &headers()).unwrap();
        }
        let kept: Vec<u64> = (3..=most.saturating_add(2)).collect();
        assert_eq!(epochs(&eras.since(Epoch::FIRST)), kept);
        let again = Eras::open(path).unwrap();
        assert_eq!(epochs(&again.since(Epoch::FIRST)), kept);
    }

    fn nodes(nodes: &[u64]) -> BTreeSet<NodeId> {
        nodes.iter().copied().map(NodeId::new).collect()
    }

    #[test]
    fn a_turn_is_kept_by_who_made_a_block_of_the_sub_dag_or_the_one_before() {
        let mut tracks = Tracks::default();
        let members = || nodes(&[1, 2, 3, 4]);
        tracks.count(members(), nodes(&[1, 2]));
        assert!(tracks.each().is_empty(), "the first is no turn");
        tracks.count(members(), nodes(&[2, 3]));
        tracks.count(members(), nodes(&[1]));
        tracks.count(members(), nodes(&[1]));
        let turns = |node: u64| {
            let track = tracks.each()[&NodeId::new(node)];
            (track.turns(), track.missed())
        };
        assert_eq!(turns(1), (3, 0), "in each, or in the one before");
        assert_eq!(turns(2), (3, 1), "in neither of the last two");
        assert_eq!(turns(3), (3, 1));
        assert_eq!(turns(4), (3, 3), "in none");
        let track = |node: u64| tracks.each()[&NodeId::new(node)];
        assert!(track(2).missed_last(1) && !track(2).missed_last(2));
        assert!(track(4).missed_last(3));
    }
}
