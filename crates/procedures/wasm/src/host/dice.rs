//! The random values that a handler may keep secrets with: `wasi:random/random`.
//!
//! They are drawn from the call and from what its shard says that they are
//! made of ([`Chance`]). Where the shard has nothing for the call yet, the
//! first draw stops it, and the call is made again.

use oleaph_storage::{Call, Chance, Deadline};
use rand::rngs::StdRng;
use rand::{Rng as _, SeedableRng as _};
use wasmtime::component::HasData;
use wasmtime_wasi::p2::bindings::random::random;

use super::standing::{Own, Standing};

/// The most bytes a handler may ask for at once.
pub(crate) const MOST: u64 = 1 << 16;

/// What sets the seed of a call's randomness apart from its other draws.
const SEEDED: &str = "oleaph 2026-12 randomness of a handler";

/// What sets apart the seed that is also made of what nobody knew ahead.
const DRAWN: &str = "oleaph 2026-12 drawn randomness of a handler";

/// What sets apart the seed that is made of what its shard gave the call.
const GIVEN: &str = "oleaph 2027-01 given randomness of a handler";

/// Why a handler stopped: it drew a random value, and its shard has none for
/// it yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the handler drew a random value, and there is none yet")]
pub(crate) struct Undrawn;

/// The seeds of the randomness of a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Seeds {
    /// That of what a handler asks for as not to be trusted.
    insecure: [u8; 32],
    /// That of the rest, if there is any.
    secure: Option<[u8; 32]>,
}

impl Seeds {
    /// Those of no call: a component may draw some as it starts, though it is
    /// only asked what its procedures are; and a result that is made of any is
    /// refused.
    pub(crate) const UNUSED: Self = Self {
        insecure: [0; 32],
        secure: Some([0; 32]),
    };

    /// Those of `call`, run at `now` with `chance`: the same on every replica,
    /// and others for each call, as each has a number of its own, and for each
    /// moment, unless the call was given a value of its own.
    pub(crate) fn of(call: &Call, now: Deadline, chance: Chance) -> Self {
        let drawn = call.draws(now).unwrap_or_default();
        let seed = blake3::derive_key(SEEDED, &drawn);
        let secure = match chance {
            Chance::Call => Some(seed),
            Chance::Drawn(value) => Some(blake3::derive_key(DRAWN, &[value, drawn].concat())),
            Chance::Given(value) => Some(blake3::derive_key(GIVEN, &value)),
            Chance::Missing | _ => None,
        };
        Self {
            insecure: seed.map(|byte| !byte),
            secure,
        }
    }

    /// That of what a handler asks for as not to be trusted.
    pub(crate) const fn insecure(&self) -> [u8; 32] {
        self.insecure
    }
}

/// What a handler draws from, and where it is noted that it did.
#[derive(Debug)]
pub(crate) struct Dice(Option<StdRng>, Standing);

impl Dice {
    /// That of a call with `seeds`, which stands as `standing` notes.
    pub(crate) fn new(seeds: &Seeds, standing: Standing) -> Self {
        Self(seeds.secure.map(StdRng::from_seed), standing)
    }

    fn rolls(&mut self) -> wasmtime::Result<&mut StdRng> {
        self.1.asked(Own::Chance);
        self.0.as_mut().ok_or_else(|| Undrawn.into())
    }
}

impl random::Host for Dice {
    fn get_random_bytes(&mut self, len: u64) -> wasmtime::Result<Vec<u8>> {
        let len = usize::try_from(len.min(MOST.saturating_add(1)))?;
        wasmtime::ensure!(u64::try_from(len)? <= MOST, "more than {MOST} random bytes");
        let mut bytes = vec![0; len];
        self.rolls()?.fill_bytes(&mut bytes);
        Ok(bytes)
    }

    fn get_random_u64(&mut self) -> wasmtime::Result<u64> {
        Ok(self.rolls()?.next_u64())
    }
}

/// The dice of a handler's store, for its linker.
pub(crate) struct Rolling;

impl HasData for Rolling {
    type Data<'a> = &'a mut Dice;
}

#[cfg(test)]
mod tests {
    use oleaph_storage::{Call, Chance, Deadline, Digest};
    use wasmtime_wasi::p2::bindings::random::random::Host as _;

    use super::{Dice, Seeds};
    use crate::host::standing::{Own, Standing, Stands};

    /// Those of a call at `millis`.
    fn seeds(millis: u64) -> Seeds {
        let call = Call::procedure(Digest::of(b"app"), "p".into(), Vec::new(), Vec::new());
        Seeds::of(&call, Deadline::from_millis(millis), Chance::Call)
    }

    #[test]
    fn what_is_not_to_be_trusted_tells_nothing_of_the_rest() {
        let one = seeds(1);
        assert_ne!(Some(one.insecure()), one.secure);
        assert_ne!(one.insecure(), seeds(2).insecure(), "another moment");
    }

    #[test]
    fn numbers_come_one_after_another_alike_on_every_replica() {
        let drawn = || {
            let standing = Standing::default();
            let mut dice = Dice::new(&seeds(1), standing.clone());
            assert_eq!(standing.now(), Stands::Lasting, "none drawn yet");
            let drawn = [(); 2].map(|()| dice.get_random_u64().unwrap());
            assert_eq!(standing.now(), Stands::Asked(Own::Chance));
            drawn
        };
        let [one, another] = drawn();
        assert_ne!(one, another);
        assert_eq!(drawn(), [one, another]);
    }
}
