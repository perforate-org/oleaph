//! Whose a piece of work is.

use std::hash::{BuildHasher as _, Hash, RandomState};
use std::sync::LazyLock;

/// What this process names those by: nobody else can tell an address from the
/// name it has here, nor choose one that another has.
static NAMES: LazyLock<RandomState> = LazyLock::new(RandomState::new);

/// Where a request comes from, as the node that took it in tells it apart from
/// others. It does not say where that is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Sender(u64);

impl Sender {
    /// Whoever is at `place`.
    #[must_use]
    pub fn at(place: impl Hash) -> Self {
        Self(NAMES.hash_one(place))
    }

    /// The number that tells it apart, for another node.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }

    /// The one that a node told apart by `number`.
    #[must_use]
    pub const fn new(number: u64) -> Self {
        Self(number)
    }
}

/// Whose a piece of work is: which party's, such as an app of a space, and
/// from where it was asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Whose {
    party: u64,
    from: Option<Sender>,
}

impl Whose {
    /// That of `party`, whoever asks for it.
    #[must_use]
    pub fn of(party: impl Hash) -> Self {
        Self {
            party: NAMES.hash_one(party),
            from: None,
        }
    }

    /// The same, asked for from `from`. All of whom that is not known are one.
    #[must_use]
    pub const fn from(self, from: Option<Sender>) -> Self {
        Self { from, ..self }
    }

    /// That of the party and the sender that [`Whose::parts`] gave.
    pub(crate) const fn known(party: u64, from: Option<Sender>) -> Self {
        Self { party, from }
    }

    /// The party and the sender, as a line knows them.
    pub(crate) const fn parts(self) -> (u64, Option<Sender>) {
        (self.party, self.from)
    }
}

#[cfg(test)]
mod tests {
    use super::{Sender, Whose};

    #[test]
    fn each_is_told_apart_and_known_again() {
        assert_eq!(Whose::of(("shop", 1)), Whose::of(("shop", 1)));
        assert_ne!(Whose::of(("shop", 1)), Whose::of(("shop", 2)));
        let sender = Sender::at("192.0.2.1");
        assert_ne!(sender, Sender::at("192.0.2.2"));
        assert_eq!(Sender::new(sender.get()), sender);
        let whose = Whose::of("shop");
        assert_ne!(whose.from(Some(sender)), whose);
        assert_eq!(whose.from(Some(sender)).from(None), whose);
    }
}
