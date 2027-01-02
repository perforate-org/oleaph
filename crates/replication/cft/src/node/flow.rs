//! How fast a leader takes commands once the disks are behind.
//!
//! What a replica logged since its last image is in its memory until the next
//! holds it: in the log, and in what its machine made of it. A disk that takes
//! images more slowly than commands come would let that grow without end, and
//! so would one that the machine's [upkeep](super::Upkeep) is too much for. So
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

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::NodeId;

use crate::core::{Core, Time};
use crate::position::Index;

const STRAINED: u8 = 48;

/// How long what a follower told counts, in milliseconds: it tells again well
/// before.
const COUNTS: u64 = 2_000;

/// Images of fewer bytes of commands tell nothing of how fast they are taken.
const TELLING: u64 = 16 << 20;

/// The bytes a second taken before an image told.
const SUPPOSED: u64 = 64 << 20;

/// The fewest bytes a second a leader takes: what waits goes on.
const LEAST: u64 = 1 << 20;

/// How many times the rate halves from no strain to the most.
const HALVINGS: u32 = 5;

/// How far a replica's disk is behind what it is told, in thousandths of what
/// it can bear.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Strain(u32);

impl Strain {
    /// It keeps up.
    pub const NONE: Self = Self(0);
    /// It can bear no more.
    pub const MOST: Self = Self(1000);

    /// So many thousandths, at most [`Strain::MOST`].
    #[must_use]
    pub const fn new(thousandths: u32) -> Self {
        if thousandths < Self::MOST.0 {
            Self(thousandths)
        } else {
            Self::MOST
        }
    }

    /// How far `held` is past `most`, where as much as `most` again is all it
    /// can bear.
    #[must_use]
    pub fn past(held: u64, most: u64) -> Self {
        let past = held
            .saturating_sub(most)
            .saturating_mul(Self::MOST.0.into());
        let strain = past.checked_div(most).unwrap_or(0);
        u32::try_from(strain).map_or(Self::MOST, Self::new)
    }

    /// What is left to bear, as an index for a quorum to agree on.
    fn ease(self) -> Index {
        Index::new(Self::MOST.0.saturating_sub(self.0).into())
    }

    /// The strain that leaves `ease`.
    fn leaving(ease: Index) -> Self {
        let ease = u32::try_from(ease.get()).unwrap_or(Self::MOST.0);
        Self(Self::MOST.0.saturating_sub(ease))
    }

    /// `rate` under it: half as much for each fifth of it.
    fn slows(self, rate: u64) -> u64 {
        let halvings = self.0.saturating_mul(HALVINGS);
        let whole = halvings.checked_div(Self::MOST.0).unwrap_or(0);
        let part = halvings.checked_rem(Self::MOST.0).unwrap_or(0);
        let halved = rate.checked_shr(whole).unwrap_or(0);
        let more = (halved >> 1).saturating_mul(part.into());
        halved.saturating_sub(more.checked_div(Self::MOST.0.into()).unwrap_or(0))
    }

    /// Whether `tag` starts one, as a follower tells it.
    pub(super) const fn tags(tag: u8) -> bool {
        tag == STRAINED
    }

    /// Appends its binary form to `out`: 48, thousandths u32.
    pub(super) fn encode(self, out: &mut Vec<u8>) {
        out.push(STRAINED);
        out.extend_from_slice(&self.0.to_le_bytes());
    }

    /// Reads one that takes up all of `bytes`.
    pub(super) fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let (_tag, thousandths) = (reader.read::<u8>()?, reader.read()?);
        reader.finish()?;
        Ok(Self::new(thousandths))
    }
}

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

    /// Its machine's strain is `strain` from now on.
    pub(super) const fn keeps(&mut self, strain: Strain) {
        self.machine = strain;
    }

    /// `from` told `now` that its strain is `strain`.
    pub(super) fn hears(&mut self, from: NodeId, strain: Strain, now: Time) {
        let _before = self.told.insert(from, (now, strain));
    }

    /// Its own strain, with `grew` bytes of commands logged past its image.
    fn own(&self, grew: u64) -> Strain {
        Strain::past(grew, self.room).max(self.machine)
    }

    /// The follower of `core` looks at its strain: what to tell its leader of
    /// it, if there is something.
    pub(super) fn follows(&mut self, core: &Core) -> Option<(NodeId, Strain)> {
        self.told.clear();
        self.allowed.set(None);
        let strain = self.own(core.grew());
        let before = std::mem::replace(&mut self.said, strain);
        let tells = strain > Strain::NONE || before > Strain::NONE;
        core.leader()
            .filter(|_| tells)
            .map(|leader| (leader, strain))
    }

    /// The leader, with `core`, says `now` what it allows.
    pub(super) fn leads(&mut self, core: &Core, now: Time) {
        self.said = Strain::NONE;
        self.told.retain(|_, (at, _)| now < at.after(COUNTS));
        let own = self.own(core.grew());
        let strain = own.max(self.of_quorum(core, own));
        let rate = strain.slows(self.drain.saturating_add(self.drain >> 1));
        let bounded = strain > Strain::NONE;
        self.allowed
            .set(NonZeroU64::new(rate.max(LEAST)).filter(|_| bounded));
    }

    /// The least strain that all of some quorum have at most, of those that
    /// take the log as it comes. Where they are no quorum nothing commits, so it
    /// is none.
    fn of_quorum(&self, core: &Core, own: Strain) -> Strain {
        let (me, abreast) = (core.me(), core.abreast());
        let mut all: BTreeSet<NodeId> = abreast.clone();
        let _me = all.insert(me);
        if !core.members().quorum(&all) {
            return Strain::NONE;
        }
        let ease = core.members().agreed(|node| {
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
    use super::{Allowed, Flow, LEAST, SUPPOSED, Strain};
    use crate::core::Time;
    use oleaph_codec::DecodeError;

    #[test]
    fn a_strain_grows_with_what_is_held_past_enough() {
        assert_eq!(Strain::past(100, 100), Strain::NONE);
        assert_eq!(Strain::past(125, 100), Strain::new(250));
        assert_eq!(Strain::past(200, 100), Strain::MOST);
        assert_eq!(Strain::past(u64::MAX, 100), Strain::MOST);
        assert_eq!(Strain::past(1, 0), Strain::NONE, "no bound at all");
        assert_eq!(Strain::new(5000), Strain::MOST);
        assert_eq!(Strain::leaving(Strain::new(300).ease()), Strain::new(300));
    }

    #[test]
    fn a_rate_halves_with_each_fifth_of_the_strain() {
        let slows = |strain| Strain::new(strain).slows(3200);
        assert_eq!([0, 200, 400, 1000].map(slows), [3200, 1600, 800, 100]);
        assert_eq!([100, 300].map(slows), [2400, 1200], "and evenly between");
    }

    #[test]
    fn a_strain_is_read_as_it_was_told() {
        let mut out = Vec::new();
        Strain::new(7).encode(&mut out);
        assert!(Strain::tags(out[0]) && !Strain::tags(0));
        assert_eq!(Strain::decode(&out), Ok(Strain::new(7)));
        assert_eq!(Strain::decode(&out[..4]), Err(DecodeError::Truncated));
        out.push(0);
        assert!(Strain::decode(&out).is_err(), "more than one");
    }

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

    #[test]
    fn what_is_allowed_is_read_by_whoever_shares_it() {
        let allowed = Allowed::default();
        assert_eq!(allowed.rate(), None);
        let shared = allowed.clone();
        allowed.set(std::num::NonZeroU64::new(LEAST));
        assert_eq!(shared.rate().map(std::num::NonZeroU64::get), Some(LEAST));
    }
}
