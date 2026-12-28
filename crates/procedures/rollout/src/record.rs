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
    phase: Phase,
}

impl Rollout {
    /// The version `version`, `underway` as the one of the number `turn`.
    #[must_use]
    pub const fn new(turn: u64, version: Digest, underway: Underway) -> Self {
        Self {
            turn,
            version,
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
            Steer::Begin { turn, digest, .. } => of(turn) && self.version == *digest,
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

    /// Whether `other`, of another shard, is of the same version and turn. Two
    /// controllers at once may give two versions the same turn.
    fn is_of(&self, other: &Self) -> bool {
        (self.turn, self.version) == (other.turn, other.version)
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
        let others: Vec<Option<&Self>> = others
            .iter()
            .map(|other| other.as_ref().filter(|other| self.is_of(other)))
            .collect();
        let is_stopped = |other: &&Self| other.phase == Phase::Stopped;
        if others.iter().flatten().any(is_stopped) {
            return Some(Elsewhere::Stopped);
        }
        let is_there = |other: Option<&Self>| other.is_some_and(|other| self.is_reached(other));
        others
            .iter()
            .copied()
            .all(is_there)
            .then_some(Elsewhere::There)
    }

    /// Appends `turn u64 | version | phase`, the last `0` and how far it is
    /// for one underway, `1` for one that everybody got or `2` for one stopped.
    pub fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.turn.to_le_bytes());
        self.version.encode(out);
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
        Rollout::new(turn, Digest::component(version), underway)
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
            (0, vec![Some(rollout(2, b"new"))], None),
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
        let mut another = rollout(2, b"new");
        let _was = another.stop();
        assert_eq!(at(0).compared(&[Some(another)]), None, "that was another");
    }

    #[test]
    fn a_shard_did_what_it_is_past() {
        let plan = Plan::default();
        let begin = |turn, body: &[u8]| Steer::Begin {
            turn,
            digest: Digest::component(body),
            plan: plan.clone(),
        };
        let next = |turn, nth| Steer::Next { turn, nth };
        let mut held = at(1);
        assert_eq!(held.pace(Pace::Held), Ok(()));
        for (steer, did) in [
            // At the step 1, held there, through, stopped.
            (begin(1, b"new"), [true; 4]),
            (begin(1, b"other"), [false; 4]),
            (begin(2, b"new"), [false; 4]),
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
