//! How fast a leader takes commands once the disks are behind.
//!
//! What a replica logged since its last image is in its memory until the next
//! holds it: in the log, and in what its machine made of it. A disk that takes
//! images more slowly than commands come would let that grow without end, and
//! so would one that the machine's [upkeep](crate::Upkeep) is too much for. So
//! each replica knows its [`Strain`], the followers tell the leader theirs, and
//! the leader names a rate at which it would have its proposers go on: some
//! more than its disk takes as the strain begins, and ever less the larger it is.
//! Where that settles, they write as fast as the disks take it, with no stop
//! in between.
//!
//! The strain of the slowest counts for nothing where a quorum has less: it
//! [takes no more](crate::Config) of the log until it can.

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU64;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use oleaph_consensus::NodeId;

use crate::core::Time;
use crate::members::Members;
use crate::position::Index;

use super::Stopped;
use super::imager::Imager;
use super::machine::{Kept, Machine, Strain};

/// How long what a follower told counts, in milliseconds: it tells again well
/// before.
const COUNTS: u64 = 2_000;

/// Images of fewer bytes of commands tell nothing of how fast they are taken.
const TELLING: u64 = 16 << 20;

/// The bytes a second taken before an image told.
const SUPPOSED: u64 = 64 << 20;

/// The fewest bytes a second a leader takes: what waits goes on.
const LEAST: u64 = 1 << 20;

/// The bytes of commands a second that a leader would have its proposers keep
/// to, for them to read without waiting for the replica.
#[derive(Debug, Clone, Default)]
pub(super) struct Allowed(Arc<AtomicU64>);

impl Allowed {
    pub(super) fn rate(&self) -> Option<NonZeroU64> {
        NonZeroU64::new(self.0.load(Ordering::Relaxed))
    }

    fn set(&self, rate: Option<NonZeroU64>) {
        let rate = rate.map_or(0, NonZeroU64::get);
        self.0.store(rate, Ordering::Relaxed);
    }
}

/// What a replica knows of its strain and the others'.
#[derive(Debug)]
pub(super) struct Flow {
    /// The bytes logged past an image that are no strain yet.
    room: u64,
    /// That of its machine.
    machine: Strain,
    /// What the others told, and when.
    told: BTreeMap<NodeId, (Time, Strain)>,
    /// What it told its leader last.
    said: Strain,
    /// When it began the image it takes, and the bytes of commands that it
    /// holds.
    taking: Option<(Time, u64)>,
    /// The bytes of commands a second that its images take.
    drain: u64,
    allowed: Allowed,
}

impl Flow {
    /// That of a replica with `room` for as many bytes of commands past an
    /// image: another image begins well before.
    pub(super) fn new(room: u64) -> Self {
        Self {
            room: room.saturating_sub(room >> 2),
            machine: Strain::NONE,
            told: BTreeMap::new(),
            said: Strain::NONE,
            taking: None,
            drain: SUPPOSED,
            allowed: Allowed::default(),
        }
    }

    /// What it allows, from now on.
    pub(super) fn allowed(&self) -> Allowed {
        self.allowed.clone()
    }

    /// It begins `now` to take an image of `bytes` of commands.
    pub(super) const fn takes(&mut self, now: Time, bytes: u64) {
        self.taking = Some((now, bytes));
    }

    /// It has the image, `now`.
    pub(super) fn took(&mut self, now: Time) {
        let Some((began, bytes)) = self.taking.take() else {
            return;
        };
        if bytes >= TELLING {
            let took = now.since(began).max(1);
            let drain = bytes.saturating_mul(1000).checked_div(took).unwrap_or(0);
            // Half of what it was, as one image may be quicker than most.
            self.drain = (self.drain >> 1).saturating_add(drain >> 1);
        }
    }

    /// Has `imager` do the upkeep that is due of `machine`, and sees how far that
    /// is behind.
    pub(super) fn keep_up<M: Machine>(
        &mut self,
        machine: &mut M,
        imager: &Imager<M::Imaging>,
    ) -> Result<(), Stopped> {
        while let Some(upkeep) = machine.upkeep() {
            if imager.keep(upkeep)? == Some(Kept::Moot) {
                break;
            }
        }
        self.machine = machine.strain();
        Ok(())
    }

    /// `from` told `now` that its strain is `strain`.
    pub(super) fn hears(&mut self, from: NodeId, strain: Strain, now: Time) {
        let _before = self.told.insert(from, (now, strain));
    }

    /// Its own strain, with `grew` bytes of commands logged past its image.
    fn own(&self, grew: u64) -> Strain {
        Strain::past(grew, self.room).max(self.machine)
    }

    /// A follower, with `grew` bytes of commands past its image, looks at its
    /// strain: what to tell its leader of it, if there is something.
    pub(super) fn follows(&mut self, grew: u64) -> Option<Strain> {
        self.told.clear();
        self.allowed.set(None);
        let strain = self.own(grew);
        let before = std::mem::replace(&mut self.said, strain);
        (strain > Strain::NONE || before > Strain::NONE).then_some(strain)
    }

    /// The leader `me`, with `grew` bytes of commands past its image, says `now`
    /// what it allows: `abreast` are those of `members` that take the log as it
    /// comes.
    pub(super) fn leads(
        &mut self,
        (me, grew): (NodeId, u64),
        (members, abreast): (&Members, &BTreeSet<NodeId>),
        now: Time,
    ) {
        self.said = Strain::NONE;
        self.told.retain(|_, (at, _)| now < at.after(COUNTS));
        let own = self.own(grew);
        let strain = own.max(self.of_quorum((me, own), members, abreast));
        let rate = strain.slows(self.drain.saturating_add(self.drain >> 1));
        let bounded = strain > Strain::NONE;
        self.allowed
            .set(NonZeroU64::new(rate.max(LEAST)).filter(|_| bounded));
    }

    /// The least strain that all of some quorum have at most, of those
    /// `abreast`. Where they are no quorum nothing commits, so it is none.
    fn of_quorum(
        &self,
        (me, own): (NodeId, Strain),
        members: &Members,
        abreast: &BTreeSet<NodeId>,
    ) -> Strain {
        let mut all = abreast.clone();
        let _me = all.insert(me);
        if !members.quorum(&all) {
            return Strain::NONE;
        }
        let ease = members.agreed(|node| {
            if node == me {
                own.ease()
            } else if abreast.contains(&node) {
                let told = self.told.get(&node);
                told.map_or(Strain::NONE, |(_, strain)| *strain).ease()
            } else {
                Index::ZERO
            }
        });
        Strain::leaving(ease)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::num::NonZeroU64;

    use oleaph_consensus::NodeId;

    use super::{Allowed, COUNTS, Flow, LEAST, SUPPOSED};
    use crate::core::Time;
    use crate::members::Members;
    use crate::node::Strain;

    #[test]
    fn what_images_take_a_second_is_learned_from_large_ones() {
        let at = Time::from_millis;
        let mut flow = Flow::new(1 << 30);
        flow.took(at(5));
        flow.takes(at(10), 1 << 20);
        flow.took(at(1_010));
        assert_eq!(flow.drain, SUPPOSED, "too small to tell");
        flow.takes(at(2_000), 32 << 20);
        flow.took(at(4_000));
        assert_eq!(flow.drain, (32 << 20) + (8 << 20), "16 MiB a second");
    }

    /// What n1 allows at `now`, which leads n2 and n3 and has logged `grew` bytes
    /// past its image.
    fn leads(flow: &mut Flow, grew: u64, now: u64) -> Option<u64> {
        let all: BTreeSet<NodeId> = (1..=3).map(NodeId::new).collect();
        let others: BTreeSet<NodeId> = all.iter().skip(1).copied().collect();
        let members = Members::new(all.clone(), BTreeSet::new());
        let me = *all.first().unwrap();
        flow.leads((me, grew), (&members, &others), Time::from_millis(now));
        flow.allowed().rate().map(NonZeroU64::get)
    }

    #[test]
    fn a_leader_takes_half_more_than_its_disk_does_and_less_for_its_strain() {
        let mut flow = Flow::new(1_000);
        assert_eq!(leads(&mut flow, 750, 0), None, "no strain");
        let most = SUPPOSED + (SUPPOSED >> 1);
        assert_eq!(leads(&mut flow, 750 + 300, 0), Some(most >> 2), "400");
        flow.drain = 0;
        assert_eq!(leads(&mut flow, 750 + 300, 0), Some(LEAST));
    }

    #[test]
    fn what_a_follower_told_counts_two_seconds() {
        let mut flow = Flow::new(1_000);
        for other in [2, 3] {
            let other = NodeId::new(other);
            flow.hears(other, Strain::MOST, Time::from_millis(5));
        }
        assert!(leads(&mut flow, 0, 5 + COUNTS - 1).is_some(), "still");
        assert_eq!(leads(&mut flow, 0, 5 + COUNTS), None, "no more");
    }

    #[test]
    fn a_follower_tells_of_its_strain_until_it_told_that_it_has_none() {
        let mut flow = Flow::new(1_000);
        assert_eq!(flow.follows(0), None, "there is none to tell of");
        let strained = flow.follows(900);
        assert!(strained > Some(Strain::NONE), "{strained:?}");
        assert_eq!(flow.follows(900), strained, "again, as it counts a while");
        assert_eq!(flow.follows(0), Some(Strain::NONE), "it has none now");
        assert_eq!(flow.follows(0), None, "its leader knows");
    }

    #[test]
    fn what_is_allowed_is_read_by_whoever_shares_it() {
        let allowed = Allowed::default();
        assert_eq!(allowed.rate(), None);
        let shared = allowed.clone();
        allowed.set(NonZeroU64::new(LEAST));
        assert_eq!(shared.rate().map(NonZeroU64::get), Some(LEAST));
    }
}
