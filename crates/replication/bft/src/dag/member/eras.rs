//! What a member holds of the epochs of its shard beyond the one it
//! decides in: how each it knew of began, for one that still believes an
//! earlier committee; how those after it began, before the member goes on
//! to them; and how each member of its own committee keeps up, for the
//! committee to tell which to replace.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::ops::Bound;
use std::path::PathBuf;
use std::time::Duration;

use oleaph_codec::Reader;
use oleaph_consensus::NodeId;
use oleaph_wal::{Lsn, LsnFiles, disk};

use crate::checkpoint::Succession;
use crate::committee::Vouchers;
use crate::dag::Config;
use crate::view::Epoch;

/// The files of a member's successions, each named by the epoch it began.
const FILES: LsnFiles = LsnFiles::new(".era");

/// What the names of files yet to be moved into place start with.
const TEMP_PREFIX: &str = ".tmp";

/// How the epochs a member sat in began, or it learned of: each in a file
/// of its own, and none let go. A client that starts from the shard's
/// charter follows them all, as none but the committee of an epoch says who
/// decides the next, and its keys are gone.
#[derive(Debug)]
pub(super) struct Eras {
    dir: PathBuf,
    /// The epochs whose succession a file holds.
    kept: BTreeSet<Lsn>,
}

impl Eras {
    /// Those the files in `dir` hold: none when it is not there, which it
    /// is once this returns.
    ///
    /// # Errors
    ///
    /// When the directory cannot be made or read.
    pub(super) fn open(dir: PathBuf) -> io::Result<Self> {
        disk::create_dir_all(&dir)?;
        let mut kept = BTreeSet::new();
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if name.starts_with(TEMP_PREFIX) {
                disk::remove_file(&entry.path())?;
            }
            kept.extend(FILES.parse(name));
        }
        Ok(Self { dir, kept })
    }

    /// How each epoch after `epoch` began, in order, as far as the member
    /// knows, `most` of them at the most.
    ///
    /// # Errors
    ///
    /// When a file cannot be read, or does not hold what [`Eras::entered`]
    /// wrote.
    pub(super) fn since(&self, epoch: Epoch, most: usize) -> io::Result<Vec<Succession>> {
        let after = Bound::Excluded(Lsn::new(epoch.get()));
        let later = self.kept.range((after, Bound::Unbounded));
        later.take(most).map(|kept| self.read(*kept)).collect()
    }

    /// Notes how an epoch began, which the committee before shows with
    /// `succession`: once for each epoch, and written down before it
    /// returns.
    ///
    /// # Errors
    ///
    /// When the file cannot be written.
    pub(super) fn entered(&mut self, succession: &Succession) -> io::Result<()> {
        let epoch = Lsn::new(succession.epoch().get());
        if self.kept.last().is_some_and(|last| *last >= epoch) {
            return Ok(());
        }
        let path = self.dir.join(FILES.name(epoch));
        disk::replace(&self.dir, &path, TEMP_PREFIX, |file| {
            succession.encode(file)
        })?;
        let _new = self.kept.insert(epoch);
        Ok(())
    }

    /// What the file of `epoch` holds.
    fn read(&self, epoch: Lsn) -> io::Result<Succession> {
        let bytes = fs::read(self.dir.join(FILES.name(epoch)))?;
        let mut reader = Reader::new(&bytes);
        let read = Succession::decode(&mut reader);
        let whole = read.and_then(|era| reader.finish().map(|()| era));
        whole.map_err(io::Error::other)
    }
}

/// How an epoch goes, as one of its members sees it: what tells the
/// committee whether to hand its shard on, and to whom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Course {
    epoch: Epoch,
    age: Duration,
    tracks: BTreeMap<NodeId, Track>,
    leading: BTreeSet<NodeId>,
}

impl Course {
    /// The course of `epoch`, which has just begun, whose members kept up
    /// as `tracks` say, and none of whom leads.
    #[must_use]
    pub const fn new(epoch: Epoch, tracks: BTreeMap<NodeId, Track>) -> Self {
        Self {
            epoch,
            age: Duration::ZERO,
            tracks,
            leading: BTreeSet::new(),
        }
    }

    /// The same, whose rounds `leading` lead in turn.
    #[must_use]
    pub fn led_by(mut self, leading: BTreeSet<NodeId>) -> Self {
        self.leading = leading;
        self
    }

    /// The same, which began `age` ago.
    #[must_use]
    pub const fn lasting(mut self, age: Duration) -> Self {
        self.age = age;
        self
    }

    /// The epoch.
    #[must_use]
    pub const fn epoch(&self) -> Epoch {
        self.epoch
    }

    /// How long ago it began: not at all, as long as the shard decided
    /// nothing.
    #[must_use]
    pub const fn age(&self) -> Duration {
        self.age
    }

    /// Each member's last turns.
    #[must_use]
    pub const fn tracks(&self) -> &BTreeMap<NodeId, Track> {
        &self.tracks
    }

    /// The members that lead its rounds in turn.
    #[must_use]
    pub const fn leading(&self) -> &BTreeSet<NodeId> {
        &self.leading
    }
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

/// How the epoch a member sits in ended, and how each after it did, as far
/// as others showed it, with who decides after each: it takes the state one
/// of those committees holds.
#[derive(Debug, Default)]
pub(super) struct Ahead {
    chain: Vec<(Succession, Vouchers)>,
}

impl Ahead {
    /// Whether it knows of no later epoch.
    pub(super) const fn is_empty(&self) -> bool {
        self.chain.is_empty()
    }

    /// Who decides the last epoch it knows of, if it knows of a later one.
    pub(super) fn last(&self) -> Option<&Vouchers> {
        self.chain.last().map(|(_, vouchers)| vouchers)
    }

    /// Learns of `succession`, if a quorum of the committee of the last
    /// epoch it knows of, that of the member of `config` if of no later
    /// one, says that this ended so. Returns who decides next then.
    pub(super) fn learn(&mut self, config: &Config, succession: &Succession) -> Option<Vouchers> {
        let last = self.last().unwrap_or_else(|| config.vouchers());
        let next = succession.follow(last).ok()?;
        self.chain.push((succession.clone(), next.clone()));
        Some(next)
    }

    /// How each epoch up to `epoch` began, in order.
    pub(super) fn until(&self, epoch: Epoch) -> Vec<Succession> {
        let known = self.chain.iter().map(|(succession, _)| succession);
        let until = known.filter(|succession| succession.epoch() <= epoch);
        until.cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::fs;

    use oleaph_consensus::NodeId;

    use super::{Eras, FILES, OWN_TURNS, Track, Tracks};
    use crate::checkpoint::Succession;
    use crate::dag::{Config, Handover, Scores};
    use crate::fixture::{closed_in, key, vouchers};
    use crate::view::Epoch;
    use oleaph_wal::Lsn;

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
        let mut member = Config::new(NodeId::new(1), key(1), vouchers());
        let began = (1..=count).map(|epoch| {
            let change = closed_in(member.vouchers().domain(), epoch, &[1, 2, 3, 4], &[1, 2, 3]);
            let handover = Handover::after(&member, &[], &change, Scores::default()).unwrap();
            member = handover.seat(member.clone(), None);
            handover
        });
        began.collect()
    }

    fn epochs(began: &[Succession]) -> Vec<u64> {
        began.iter().map(|era| era.epoch().get()).collect()
    }

    #[test]
    fn a_member_keeps_how_each_epoch_began_once_it_is_shown() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("eras");
        let all = usize::MAX;
        let mut eras = Eras::open(dir.clone()).unwrap();
        assert!(eras.since(Epoch::FIRST, all).unwrap().is_empty(), "none");
        let began = handovers(3);
        eras.entered(&began[0].succession()).unwrap();
        eras.entered(&began[1].succession()).unwrap();
        // What it noted already, it does not note or write again.
        let first = dir.join(FILES.name(Lsn::new(1)));
        let written = fs::read(&first).unwrap();
        fs::write(&first, b"").unwrap();
        eras.entered(&began[0].succession()).unwrap();
        assert!(fs::read(&first).unwrap().is_empty());
        fs::write(&first, &written).unwrap();
        assert_eq!(epochs(&eras.since(Epoch::FIRST, all).unwrap()), [1, 2]);
        assert_eq!(epochs(&eras.since(Epoch::FIRST, 1).unwrap()), [1], "a few");
        let later = eras.since(Epoch::new(1), all).unwrap();
        assert_eq!(epochs(&later), [2], "those after");
        assert!(eras.since(Epoch::new(2), all).unwrap().is_empty());
        assert!(eras.since(Epoch::new(u64::MAX), all).unwrap().is_empty());
        assert_eq!(
            eras.since(Epoch::FIRST, 1).unwrap()[0],
            began[0].succession(),
            "the change, and what shows it"
        );

        // A member that starts again holds them, and no file it was yet to
        // move into place.
        let half = dir.join(".tmp7");
        fs::write(&half, b"half").unwrap();
        let mut again = Eras::open(dir).unwrap();
        assert!(!half.exists());
        assert_eq!(
            again.since(Epoch::FIRST, all).unwrap(),
            eras.since(Epoch::FIRST, all).unwrap()
        );
        again.entered(&began[2].succession()).unwrap();
        let three = again.since(Epoch::FIRST, all).unwrap();
        assert_eq!(epochs(&three), [1, 2, 3]);

        // A file that holds anything else is not read as one.
        for torn in [
            &written[..written.len() - 1],
            &[&written[..], &[0]].concat(),
        ] {
            fs::write(&first, torn).unwrap();
            assert!(again.since(Epoch::FIRST, all).is_err());
        }
    }

    #[test]
    fn a_member_lets_go_of_no_epoch() {
        let root = tempfile::tempdir().unwrap();
        let mut eras = Eras::open(root.path().to_owned()).unwrap();
        for handover in handovers(70) {
            eras.entered(&handover.succession()).unwrap();
        }
        let every: Vec<u64> = (1..=70).collect();
        let kept = eras.since(Epoch::FIRST, usize::MAX).unwrap();
        assert_eq!(epochs(&kept), every);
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
