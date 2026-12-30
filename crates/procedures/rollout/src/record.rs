//! The last version of an app that some people got first, as one shard of a
//! Byzantine fault tolerant space has it.

use oleaph_codec::{DecodeError, Reader};
use oleaph_storage::{Deadline, Digest, Steer};

use crate::{Next, Pace, Stale, Underway};

/// How far a version of an app is on its way to everybody.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "a version is on its way, or it came through or not, and whoever shows one says which"
)]
pub enum Phase {
    /// Some people get it, by this plan.
    Underway(Underway),
    /// Everybody got it.
    Through,
    /// Nobody gets it any more.
    Stopped,
}

const UNDERWAY: u8 = 0;
const THROUGH: u8 = 1;
const STOPPED: u8 = 2;

/// How the other shards of a space fare with a version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "whoever compares shards has one of these to say, or nothing"
)]
pub enum Elsewhere {
    /// Each is as far with it as this one, or further.
    There,
    /// One of them stopped it.
    Stopped,
}

/// The last version of an app that some people got first, as a shard has it. It
/// stays once it is over, until another sets out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rollout {
    turn: u64,
    version: Digest,
    base: Digest,
    phase: Phase,
}

impl Rollout {
    /// The version `version`, `underway` as the one of the number `turn`, while
    /// the others get `base`.
    #[must_use]
    pub const fn new(turn: u64, (version, base): (Digest, Digest), underway: Underway) -> Self {
        Self {
            turn,
            version,
            base,
            phase: Phase::Underway(underway),
        }
    }

    /// Its number, which is higher than that of any the app had before.
    #[must_use]
    pub const fn turn(&self) -> u64 {
        self.turn
    }

    /// The version.
    #[must_use]
    pub const fn version(&self) -> Digest {
        self.version
    }

    /// The version that the others get meanwhile, and that everybody goes back to
    /// when this one is stopped.
    #[must_use]
    pub const fn base(&self) -> Digest {
        self.base
    }

    /// How far it is.
    #[must_use]
    pub const fn phase(&self) -> &Phase {
        &self.phase
    }

    /// Takes the step after `nth` at `now`.
    ///
    /// # Errors
    ///
    /// When it is at another step, or on its way no more. Nothing changed
    /// then.
    pub fn go_on(&mut self, nth: u8, now: Deadline) -> Result<Next, Stale> {
        let Phase::Underway(underway) = &mut self.phase else {
            return Err(Stale);
        };
        let next = underway.go_on(nth, now)?;
        if next == Next::Everybody {
            self.phase = Phase::Through;
        }
        Ok(next)
    }

    /// Has it go on by itself from now on, or not.
    ///
    /// # Errors
    ///
    /// When it is on its way no more.
    pub fn pace(&mut self, pace: Pace) -> Result<(), Stale> {
        let Phase::Underway(underway) = &mut self.phase else {
            return Err(Stale);
        };
        *underway = underway.clone().paced(pace);
        Ok(())
    }

    /// Stops it: how far it was.
    pub const fn stop(&mut self) -> Phase {
        std::mem::replace(&mut self.phase, Phase::Stopped)
    }

    /// Whether a shard that has this did what `steer` says, or is past it, so
    /// that it need not be told, or not again.
    #[must_use]
    pub fn did(&self, steer: &Steer) -> bool {
        let of = |turn: &u64| self.turn == *turn;
        let paced = |pace| match &self.phase {
            Phase::Underway(underway) => underway.pace() == pace,
            Phase::Through | Phase::Stopped => true,
        };
        match steer {
            Steer::Begin {
                turn, digest, base, ..
            } => of(turn) && (self.version, self.base) == (*digest, *base),
            Steer::Next { turn, nth } => {
                let is_past = match &self.phase {
                    Phase::Underway(underway) => underway.nth() > *nth,
                    Phase::Through | Phase::Stopped => true,
                };
                of(turn) && is_past
            }
            Steer::Hold(turn) => of(turn) && paced(Pace::Held),
            Steer::Resume(turn) => of(turn) && paced(Pace::Going),
            Steer::Stop(turn) => of(turn) && !matches!(self.phase, Phase::Underway(_)),
            _ => false,
        }
    }

    /// Whether `other`, of another shard, is of the same version, base and turn.
    /// Two controllers at once may give two versions the same turn.
    fn is_of(&self, other: &Self) -> bool {
        (self.turn, self.version, self.base) == (other.turn, other.version, other.base)
    }

    /// How a shard that has `other` fares with this one, if that tells. One that
    /// has a later one had this one end before: with everybody having this
    /// version there, if that is what the later one set out from.
    fn fares(&self, other: &Self) -> Option<Elsewhere> {
        if other.turn > self.turn {
            return Some(if other.base == self.version {
                Elsewhere::There
            } else {
                Elsewhere::Stopped
            });
        }
        if !self.is_of(other) {
            return None;
        }
        if other.phase == Phase::Stopped {
            return Some(Elsewhere::Stopped);
        }
        self.is_reached(other).then_some(Elsewhere::There)
    }

    /// Whether `other`, of the same version, is as far as this one.
    const fn is_reached(&self, other: &Self) -> bool {
        match (&self.phase, &other.phase) {
            (Phase::Underway(here), Phase::Underway(there)) => there.nth() >= here.nth(),
            (Phase::Underway(_) | Phase::Through, Phase::Through) => true,
            (Phase::Through, Phase::Underway(_)) | (Phase::Stopped, _) | (_, Phase::Stopped) => {
                false
            }
        }
    }

    /// What whoever sees `others`, what each other shard of the space has, if
    /// any, says of them: `None` while there is nothing to say.
    #[must_use]
    pub fn compared(&self, others: &[Option<Self>]) -> Option<Elsewhere> {
        let each = others.iter();
        let mut told = each.map(|other| other.as_ref().and_then(|other| self.fares(other)));
        if told.clone().any(|says| says == Some(Elsewhere::Stopped)) {
            return Some(Elsewhere::Stopped);
        }
        told.all(|says| says.is_some()).then_some(Elsewhere::There)
    }

    /// Appends `turn u64 | version | base | phase`, the last `0` and how far it is
    /// for one underway, `1` for one that everybody got or `2` for one stopped.
    pub fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.turn.to_le_bytes());
        self.version.encode(out);
        self.base.encode(out);
        match &self.phase {
            Phase::Underway(underway) => {
                out.push(UNDERWAY);
                underway.encode(out);
            }
            Phase::Through => out.push(THROUGH),
            Phase::Stopped => out.push(STOPPED),
        }
    }

    /// Reads what [`Rollout::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it does not decode.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            turn: reader.read()?,
            version: Digest::decode(reader)?,
            base: Digest::decode(reader)?,
            phase: match reader.read::<u8>()? {
                UNDERWAY => Phase::Underway(Underway::decode(reader)?),
                THROUGH => Phase::Through,
                STOPPED => Phase::Stopped,
                other => return Err(DecodeError::Tag(other)),
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Plan;

    const NOW: Deadline = Deadline::from_millis(5_000);

    fn rollout(turn: u64, version: &[u8]) -> Rollout {
        let plan = "5% 1m, 50% 2m".parse().unwrap();
        let underway = Underway::new(plan, NOW).unwrap();
        let versions = (Digest::component(version), Digest::component(b"old"));
        Rollout::new(turn, versions, underway)
    }

    /// One at the step `nth`, or that everybody has.
    fn at(nth: u8) -> Rollout {
        let mut rollout = rollout(1, b"new");
        for before in 0..nth {
            assert!(rollout.go_on(before, NOW).is_ok());
        }
        rollout
    }

    fn stopped() -> Rollout {
        let mut rollout = at(0);
        assert!(matches!(rollout.stop(), Phase::Underway(_)));
        rollout
    }

    #[test]
    fn one_that_is_over_takes_no_step_and_no_pace() {
        let mut version = at(1);
        assert_eq!(version.go_on(0, NOW), Err(Stale), "it is past that one");
        assert_eq!(version.pace(Pace::Held), Ok(()));
        let Phase::Underway(underway) = version.phase() else {
            panic!("it is on its way");
        };
        assert_eq!((underway.nth(), underway.pace()), (1, Pace::Held));
        assert_eq!(version.go_on(1, NOW), Ok(Next::Everybody));
        assert_eq!(version.phase(), &Phase::Through);
        for mut over in [version, stopped()] {
            assert_eq!(over.go_on(1, NOW), Err(Stale));
            assert_eq!(over.pace(Pace::Going), Err(Stale));
        }
    }

    #[test]
    fn it_has_its_number_and_its_version() {
        let version = rollout(7, b"new");
        assert_eq!(version.turn(), 7);
        assert_eq!(version.version(), Digest::component(b"new"));
        assert_eq!(version.base(), Digest::component(b"old"));
    }

    //= docs/apps.md#in-a-bft-space
    //# No shard is more than one step ahead of another.
    #[test]
    fn it_goes_on_only_once_every_other_shard_is_as_far() {
        let there = Some(Elsewhere::There);
        assert_eq!(at(1).compared(&[]), there, "it is the only one");
        for (here, others, says) in [
            (1, vec![Some(at(1)), Some(at(1))], there),
            (0, vec![Some(at(1)), Some(at(2))], there),
            (1, vec![Some(at(1)), Some(at(0))], None),
            (1, vec![Some(at(1)), None], None),
            (2, vec![Some(at(1))], None),
            (2, vec![Some(at(2))], there),
            (0, vec![Some(rollout(0, b"new"))], None),
            (0, vec![Some(rollout(1, b"other"))], None),
        ] {
            assert_eq!(at(here).compared(&others), says, "{here}: {others:?}");
        }
        assert_eq!(stopped().compared(&[Some(at(2))]), None);
    }

    #[test]
    fn one_that_a_shard_stopped_is_stopped_elsewhere() {
        let says = Some(Elsewhere::Stopped);
        for here in [at(0), at(2)] {
            assert_eq!(here.compared(&[Some(at(0)), Some(stopped())]), says);
            assert_eq!(here.compared(&[None, Some(stopped())]), says);
        }
        let mut another = rollout(0, b"new");
        let _was = another.stop();
        assert_eq!(at(0).compared(&[Some(another)]), None, "that was another");
    }

    /// The one of the turn 2, which set out from `base`.
    fn later(base: &[u8]) -> Rollout {
        let digests = (Digest::component(b"newer"), Digest::component(base));
        let underway = Underway::new("5% 1m".parse().unwrap(), NOW).unwrap();
        Rollout::new(2, digests, underway)
    }

    //= docs/apps.md#in-a-bft-space
    //# also when `begin` puts another version on its way before this one is over
    #[test]
    fn a_later_one_elsewhere_tells_how_this_one_ended_there() {
        for here in [at(0), at(1), at(2)] {
            let says = |others: &[Option<Rollout>]| here.compared(others);
            let from_before = later(b"old");
            assert_eq!(says(&[Some(from_before.clone())]), Some(Elsewhere::Stopped));
            assert_eq!(says(&[None, Some(from_before)]), Some(Elsewhere::Stopped));
            assert_eq!(says(&[Some(later(b"other"))]), Some(Elsewhere::Stopped));
            let from_this = later(b"new");
            assert_eq!(says(&[Some(from_this.clone())]), Some(Elsewhere::There));
            assert_eq!(says(&[None, Some(from_this.clone())]), None);
            assert_eq!(from_this.compared(&[Some(here)]), None, "not told yet");
        }
        // The same turn and version from another base is another.
        let mut other = at(0);
        other.base = Digest::component(b"other");
        assert_eq!(at(0).compared(&[Some(other)]), None);
    }

    #[test]
    fn a_shard_did_what_it_is_past() {
        let plan = Plan::default();
        let begin_from = |turn, body: &[u8], base: &[u8]| Steer::Begin {
            turn,
            digest: Digest::component(body),
            base: Digest::component(base),
            plan: plan.clone(),
        };
        let begin = |turn, body: &[u8]| begin_from(turn, body, b"old");
        let next = |turn, nth| Steer::Next { turn, nth };
        let mut held = at(1);
        assert_eq!(held.pace(Pace::Held), Ok(()));
        for (steer, did) in [
            // At the step 1, held there, through, stopped.
            (begin(1, b"new"), [true; 4]),
            (begin(1, b"other"), [false; 4]),
            (begin(2, b"new"), [false; 4]),
            (begin_from(1, b"new", b"other"), [false; 4]),
            (next(1, 0), [true; 4]),
            (next(1, 1), [false, false, true, true]),
            (next(2, 0), [false; 4]),
            (Steer::Hold(1), [false, true, true, true]),
            (Steer::Hold(2), [false; 4]),
            (Steer::Resume(1), [true, false, true, true]),
            (Steer::Resume(2), [false; 4]),
            (Steer::Stop(1), [false, false, true, true]),
            (Steer::Stop(2), [false; 4]),
        ] {
            let shards = [at(1), held.clone(), at(2), stopped()];
            assert_eq!(shards.map(|shard| shard.did(&steer)), did, "{steer:?}");
        }
    }

    #[test]
    fn it_reads_as_it_is_written() {
        for version in [at(0), at(1), at(2), stopped()] {
            let mut out = Vec::new();
            version.encode(&mut out);
            let mut reader = Reader::new(&out);
            assert_eq!(Rollout::decode(&mut reader), Ok(version));
            assert!(reader.finish().is_ok());
        }
        let mut out = Vec::new();
        stopped().encode(&mut out);
        *out.last_mut().unwrap() = 3;
        let read = Rollout::decode(&mut Reader::new(&out));
        assert_eq!(read, Err(DecodeError::Tag(3)));
    }
}
