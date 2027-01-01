//! How a key goes about one signature: with which implementation, and
//! with what randomness.
//!
//! A computer that errs once while it signs can give the key away. A
//! scheme that signs one message always alike makes its one-time secret
//! from the message, so a wrong signature beside the right one, both over
//! that message, are two equations in it and the key (for ML-DSA, Groot
//! Bruinderink and Pessl, <https://eprint.iacr.org/2018/355>). Two things
//! keep that from happening, and neither does alone:
//!
//! - **Fresh randomness** goes into every ML-DSA and SLH-DSA signature,
//!   the variant FIPS 204 and FIPS 205 call hedged, so that no two
//!   signatures share a one-time secret. Ed25519 and ECDSA have no such
//!   variant here.
//! - **Every signature is checked** before it leaves the key
//!   ([`SigningKey::sign`](crate::SigningKey::sign)). Some errors leave a
//!   signature that checks out all the same, which is what the randomness
//!   is for.

/// Whether a key mixes fresh randomness into what it signs.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Hedge {
    /// It does: what every key does unless told otherwise.
    Fresh,
    /// It signs one message always alike, as a simulation needs that
    /// replays its runs.
    Repeatable,
}

impl Hedge {
    /// The randomness of one signature. `None` stands for the
    /// deterministic variant, which the standards allow where there is no
    /// source of randomness: also what is left if the system's fails.
    fn draw(self) -> Option<[u8; 32]> {
        match self {
            Self::Fresh => {
                let mut drawn = [0; 32];
                getrandom::fill(&mut drawn).ok().map(|()| drawn)
            }
            Self::Repeatable => None,
        }
    }
}

/// Which of two implementations signs, for the algorithms that have two.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Maker {
    /// The faster one, which also checks signatures.
    Swift,
    /// The other. It holds the key apart from the first, so it signs well
    /// where the first's copy was damaged.
    Steady,
}

/// One go at a signature.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Attempt {
    maker: Maker,
    noise: Option<[u8; 32]>,
}

impl Attempt {
    /// The goes a key has at one signature, each with randomness of its
    /// own, drawn when its turn comes.
    pub(crate) fn all(hedge: Hedge) -> impl Iterator<Item = Self> {
        [Maker::Swift, Maker::Steady]
            .into_iter()
            .map(move |maker| Self {
                maker,
                noise: hedge.draw(),
            })
    }

    /// The same attempt, by `maker`.
    #[cfg(test)]
    pub(crate) const fn by(self, maker: Maker) -> Self {
        Self { maker, ..self }
    }

    pub(crate) const fn maker(&self) -> Maker {
        self.maker
    }

    /// The randomness to mix in, or `None` to sign deterministically.
    pub(crate) const fn noise(&self) -> Option<&[u8; 32]> {
        self.noise.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::{Attempt, Hedge, Maker};

    #[test]
    fn every_attempt_draws_afresh_unless_it_must_repeat() {
        let fresh: Vec<Attempt> = Attempt::all(Hedge::Fresh)
            .chain(Attempt::all(Hedge::Fresh))
            .collect();
        for (at, one) in fresh.iter().enumerate() {
            assert!(one.noise().is_some(), "{at} drawn");
            for other in fresh.iter().skip(at.saturating_add(1)) {
                assert_ne!(one.noise(), other.noise(), "{at} its own");
            }
        }
        assert!(
            Attempt::all(Hedge::Repeatable).all(|attempt| attempt.noise().is_none()),
            "repeatable"
        );
        let makers: Vec<Maker> = Attempt::all(Hedge::Fresh)
            .map(|attempt| attempt.maker())
            .collect();
        assert_eq!(makers, [Maker::Swift, Maker::Steady], "the faster first");
    }
}
