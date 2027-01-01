//! What happens to a node, noted as it does: its replicas that take or lose
//! the lead, members that come and go, a disk that fills up or is slow, nodes
//! that do not answer and clocks that go apart.
//!
//! The node looks at itself every second and notes what changed since. What
//! is wrong only for a moment is not told of; what is told of is so once, and
//! once more when it is over.

mod disk;
mod held;
mod mending;
mod sight;
mod trouble;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use oleaph_consensus::Replicated as _;
use oleaph_logs::{Journal, Level};
use oleaph_net::Inbox;
use oleaph_shard::ShardId;
use tokio::task::JoinSet;
use tokio::time::Instant;

use self::disk::Probing;
use self::held::Held;
use self::sight::{Sight, seconds};
use self::trouble::Trouble;
use super::others::Others;
use crate::chores::balance::fare::{Witness, free};

/// How often the node looks.
const EVERY: Duration = Duration::from_secs(1);

/// Something to note, and how much it matters.
type Note = (Level, String);

/// Has what `witness` sees and `others` answer noted in `journal`, and the
/// replicas of `inbox`'s store that failed opened again, until what this gives
/// is dropped.
#[must_use]
pub fn notice(
    witness: Arc<Witness>,
    others: Arc<Others>,
    inbox: Inbox,
    journal: Journal,
) -> JoinSet<()> {
    let mut task = JoinSet::new();
    mending::mend(&mut task, inbox.clone(), journal.clone());
    let _started = task.spawn(async move {
        let probing = Probing::of(witness.dir());
        let mut noticed = Noticed::default();
        let mut looks = tokio::time::interval(EVERY);
        let start = Instant::now();
        looks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let now = looks.tick().await;
            let sight = Sight::new(held(&witness, &inbox), others.reached());
            let sight = sight.on_disk(free(witness.dir()), probing.took());
            for (level, what) in noticed.look(now.saturating_duration_since(start), sight) {
                journal.note(level, &what);
            }
        }
    });
    task
}

/// The shards that `witness` sees the node hold a replica of, and those whose
/// replicas failed in the store of `inbox`.
fn held(witness: &Witness, inbox: &Inbox) -> BTreeMap<ShardId, Held> {
    let down = || {
        let down = inbox.down().into_iter();
        down.map(|(shard, why)| (shard, Held::down(why)))
    };
    let before = down();
    let (cft, bft) = witness.replicas();
    let cft = cft
        .iter()
        .map(|replica| (replica.shard_id(), Held::of_cft(replica)));
    let bft = bft
        .iter()
        .map(|replica| (replica.shard().id(), Held::of_bft(replica)));
    let mut held: BTreeMap<_, _> = before.chain(cft).chain(bft).collect();
    for (shard, failed) in down() {
        // It ran as the first were counted, and no more as the others were.
        let _held = held.entry(shard).or_insert(failed);
    }
    held
}

/// What was noticed so far.
#[derive(Debug, Default)]
struct Noticed {
    /// The last look: none before the first.
    last: Option<Sight>,
    /// What is wrong.
    troubles: BTreeMap<Trouble, Lasting>,
}

/// How long something has been wrong.
#[derive(Debug, Clone, Copy)]
struct Lasting {
    /// When it was seen first.
    since: Duration,
    told: Told,
}

/// Whether something was noted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Told {
    Yet,
    Already,
}

impl Noticed {
    /// What is to be noted of `sight`, which the node sees so long after
    /// it started: `now`.
    fn look(&mut self, now: Duration, sight: Sight) -> Vec<Note> {
        let sight = match &self.last {
            Some(last) => sight.after(last),
            None => sight,
        };
        let changed = self.last.as_ref().map(|last| sight.since(last));
        let changed = changed.into_iter().flatten();
        let mut notes: Vec<Note> = changed.map(|what| (Level::Info, what)).collect();
        notes.extend(self.troubled(now, &sight));
        self.last = Some(sight);
        notes
    }

    /// What is to be noted of what is wrong now, or is no more.
    fn troubled(&mut self, now: Duration, sight: &Sight) -> Vec<Note> {
        let mut notes = Vec::new();
        let mut wrong = sight.troubles(&self.troubles.keys().copied().collect());
        self.troubles.retain(|trouble, lasting| {
            let still = wrong.contains_key(trouble);
            if !still && lasting.told == Told::Already {
                let lasted = seconds(now.saturating_sub(lasting.since));
                notes.push((Level::Info, format!("{trouble}, after {lasted}")));
            }
            still
        });
        while let Some((trouble, what)) = wrong.pop_first() {
            let begun = Lasting {
                since: now,
                told: Told::Yet,
            };
            let lasting = self.troubles.entry(trouble).or_insert(begun);
            let lasted = now.saturating_sub(lasting.since);
            if lasting.told == Told::Yet && lasted >= trouble.patience() {
                lasting.told = Told::Already;
                notes.push((trouble.level(), what));
            }
        }
        notes
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::time::Duration;

    use oleaph_consensus::{NodeId, Role};
    use oleaph_logs::Level;
    use oleaph_shard::ShardId;
    use oleaph_storage::Span;

    use super::super::others::Reached;
    use super::held::{Held, Pace, Part, Seat};
    use super::sight::Sight;
    use super::{Note, Noticed};

    const SHARD: ShardId = ShardId::new(3);

    fn held(part: Part, voters: &[u64]) -> Held {
        let seat = |id: &u64| (NodeId::new(*id), Seat::Voter);
        Held::new(part, voters.iter().map(seat).collect(), vec![Span::FULL])
    }

    fn holding(held: Held) -> Sight {
        Sight::new([(SHARD, held)].into(), BTreeMap::new())
    }

    /// What is noted of each of `sights`, a second apart.
    fn noted(sights: impl IntoIterator<Item = Sight>) -> Vec<Vec<Note>> {
        let mut noticed = Noticed::default();
        let looks = sights
            .into_iter()
            .zip(0_u64..)
            .map(|(sight, second)| noticed.look(Duration::from_secs(second), sight));
        looks.collect()
    }

    fn info(what: &str) -> Vec<Note> {
        vec![(Level::Info, what.to_owned())]
    }

    #[test]
    fn a_replica_leads_or_goes_by_the_leader_that_it_knows() {
        let two = Some(NodeId::new(2));
        assert_eq!(Part::played(Role::Leader, 4, two), Part::Leads(4));
        assert_eq!(Part::played(Role::Follower, 4, two), Part::Follows(two));
        assert_eq!(Part::played(Role::Learner, 4, None), Part::Follows(None));
        let follows = Part::Follows(two).apart([NodeId::new(3)].into());
        assert_eq!(follows, Part::Follows(two), "only a leader can tell");
    }

    #[test]
    fn a_node_tells_of_the_lead_that_it_takes_and_loses() {
        let two = Some(NodeId::new(2));
        let parts = [
            Part::Leads(1),
            Part::Leads(1),
            Part::Leads(4),
            Part::Follows(two),
            Part::Follows(Some(NodeId::new(3))),
            Part::Leads(6),
            Part::Follows(None),
        ];
        let sights = parts.map(|part| holding(held(part, &[1, 2, 3])));
        let expected = [
            Vec::new(),
            Vec::new(),
            info("leads s3 from now on, in term 4"),
            info("no longer leads s3: n2 does"),
            Vec::new(),
            info("leads s3 from now on, in term 6"),
            info("no longer leads s3"),
        ];
        assert_eq!(noted(sights), expected);
    }

    #[test]
    fn a_node_tells_of_the_shards_it_holds_and_of_their_members() {
        let leads = || Part::Leads(1);
        let seats = [(1, Seat::Voter), (2, Seat::Voter), (4, Seat::Learner)];
        let seats = seats.map(|(id, seat)| (NodeId::new(id), seat));
        let learning = Held::new(leads(), seats.into(), vec![Span::FULL]);
        let voters = [1, 4].map(|id| (NodeId::new(id), Seat::Voter));
        let split = Held::new(leads(), voters.into(), Vec::new());
        let sights = [
            Sight::default(),
            holding(held(leads(), &[1, 2])),
            holding(learning),
            holding(held(leads(), &[1, 4])),
            holding(split),
            Sight::default(),
        ];
        let mut changed = info("n2 is no member of s3 any more");
        changed.extend(info("n4 votes in s3 from now on"));
        let expected = [
            Vec::new(),
            info("holds a replica of s3 from now on, with n1, n2"),
            info("n4 learns from s3 from now on"),
            changed,
            info("s3 holds other keys: it was split, or some were moved"),
            info("no longer holds a replica of s3"),
        ];
        assert_eq!(noted(sights), expected);
    }

    //= docs/cluster.md#what-happened-to-the-nodes
    //# a shard without a leader for 3 seconds
    //= docs/cluster.md#what-happened-to-the-nodes
    //# Each is told once, and once more when it is over.
    #[test]
    fn what_passes_by_itself_is_not_told_and_what_lasts_is_told_once() {
        let follows =
            |leader: Option<u64>| holding(held(Part::Follows(leader.map(NodeId::new)), &[1, 2, 3]));
        let leaders = [
            None,
            None,
            None,
            Some(2),
            None,
            None,
            None,
            None,
            None,
            Some(2),
        ];
        let told = noted(leaders.map(follows));
        let (last, before) = told.split_last().unwrap();
        assert_eq!(last, &info("s3 has a leader again, after 5.0s"));
        let warned = (
            Level::Warn,
            "s3 has no leader that this node knows of".to_owned(),
        );
        let mut expected = vec![Vec::new(); 9];
        expected[7].push(warned);
        assert_eq!(before, expected);
    }

    //= docs/cluster.md#what-happened-to-the-nodes
    //# holds another state than its committee signed
    #[test]
    fn a_replica_that_goes_astray_is_told_of_at_once() {
        let sits = |pace| holding(held(Part::Sits(pace), &[1, 2, 3, 4]));
        let paces = [Pace::Abreast, Pace::Behind, Pace::Astray(9), Pace::Abreast];
        let told = noted(paces.map(sits));
        assert_eq!(told[..2], [Vec::new(), Vec::new()], "it may catch up");
        let astray = "s3 holds another state than its committee signed at height 9";
        assert_eq!(told[2], [(Level::Error, astray.to_owned())]);
        let again = "the state of s3 is the one its committee signs again, after 1.0s";
        assert_eq!(told[3], info(again));
        let behind = noted((0..12).map(|_| sits(Pace::Behind))).concat();
        let said = "the replica of s3 is behind its committee";
        assert_eq!(behind, [(Level::Warn, said.to_owned())]);
    }

    //= docs/cluster.md#what-happened-to-the-nodes
    //# a `cft` shard no majority of whose replicas holds the same
    #[test]
    fn replicas_of_which_no_majority_agrees_are_told_of_at_once() {
        let leads = |unlike: &[u64]| {
            let unlike = unlike.iter().copied().map(NodeId::new);
            held(Part::Leads(1).apart(unlike.collect()), &[1, 2, 3])
        };
        let told = noted([&[][..], &[2, 3], &[2, 3], &[]].map(|unlike| holding(leads(unlike))));
        assert_eq!([&told[0], &told[2]], [&Vec::new(); 2]);
        let divided = "no majority of the replicas of s3 holds the same state: this node, which \
                       leads it, does not agree with n2, n3";
        assert_eq!(told[1], [(Level::Error, divided.to_owned())]);
        let again = "most replicas of s3 hold the same state again, after 2.0s";
        assert_eq!(told[3], info(again));
    }

    //= docs/cluster.md#what-happened-to-the-nodes
    //# a replica of a `cft` shard that stopped by itself
    #[test]
    fn a_replica_that_broke_is_told_of_at_once_with_what_broke_it() {
        let parts = [
            Part::Leads(1),
            Part::Broken("the disk failed".to_owned()),
            Part::Broken("the disk failed".to_owned()),
            Part::Follows(Some(NodeId::new(2))),
        ];
        let told = noted(parts.map(|part| holding(held(part, &[1, 2, 3]))));
        let mut broke = info("no longer leads s3");
        broke.push((
            Level::Error,
            "the replica of s3 stopped: the disk failed".to_owned(),
        ));
        let again = info("the replica of s3 runs again, after 2.0s");
        assert_eq!(told, [Vec::new(), broke, Vec::new(), again]);
    }

    #[test]
    fn a_shard_whose_replica_does_not_run_is_still_held() {
        let down = || holding(Held::down("the disk failed".to_owned()));
        let runs = || holding(held(Part::Follows(Some(NodeId::new(2))), &[1, 2, 3]));
        let told = noted([down(), runs(), down(), down(), runs()]);
        let stopped = || {
            let what = "the replica of s3 stopped: the disk failed";
            vec![(Level::Error, what.to_owned())]
        };
        let mut first = info("holds a replica of s3 from now on, with n1, n2, n3");
        first.extend(info("the replica of s3 runs again, after 1.0s"));
        let again = info("the replica of s3 runs again, after 2.0s");
        assert_eq!(told, [stopped(), first, stopped(), Vec::new(), again]);
    }

    //= docs/cluster.md#what-happened-to-the-nodes
    //# a disk with less than 10% free (an error with less than 5%), a write to the disk that
    //# takes a second
    #[test]
    fn a_disk_that_fills_up_is_told_of_until_there_is_room_to_spare() {
        let sees = |room| Sight::default().on_disk(Some(room), Duration::ZERO);
        let told = noted([10, 9, 11, 4, 6, 7, 12].map(sees));
        let said = |level, room: u64| (level, format!("{room}% of the disk is free"));
        let expected = [
            Vec::new(),
            vec![said(Level::Warn, 9)],
            Vec::new(),
            vec![said(Level::Error, 4)],
            Vec::new(),
            info("the disk is no longer about to be full, after 2.0s"),
            info("the disk has room again, after 5.0s"),
        ];
        assert_eq!(told, expected);
        let wrote = |millis| Sight::default().on_disk(None, Duration::from_millis(millis));
        let mut slow = vec![(Level::Warn, "a write to the disk took 1.0s".to_owned())];
        slow.extend(info("the disk writes as fast as before again, after 1.0s"));
        assert_eq!(noted([999, 1_000, 5].map(wrote)).concat(), slow);
    }

    //= docs/cluster.md#what-happened-to-the-nodes
    //# a node that does not answer for 20 seconds, and a clock more than half a second apart
    //# from another node's.
    #[test]
    fn a_node_that_is_silent_or_whose_clock_goes_apart_is_told_of() {
        let sees = |reached| Sight::new(BTreeMap::new(), [(NodeId::new(2), reached)].into());
        let lasting = |reached| noted((0..30).map(|_| sees(reached))).concat();
        let warned = |what: &str| vec![(Level::Warn, what.to_owned())];
        assert_eq!(lasting(Reached::Silent), warned("n2 does not answer"));
        for near in [0, 500, -500] {
            assert_eq!(lasting(Reached::Answering(near)), []);
        }
        assert_eq!(lasting(Reached::Unasked), []);
        let ahead = "the clock of n2 is 61s ahead of this node's";
        assert_eq!(lasting(Reached::Answering(61_000)), warned(ahead));
        let mut behind = warned("the clock of n2 is 0.6s behind this node's");
        behind.extend(info(
            "the clock of n2 agrees with this node's again, after 31.0s",
        ));
        let clocks = std::iter::repeat_n(-510, 30).chain([-251, -250]);
        let told = noted(clocks.map(|by| sees(Reached::Answering(by)))).concat();
        assert_eq!(told, behind);
    }
}
