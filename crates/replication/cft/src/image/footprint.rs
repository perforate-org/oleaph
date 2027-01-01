//! A machine's state, in short: whether two replicas made the same of their log.

/// What all the commands a machine applied did to its state, in short.
///
/// Two machines that applied the same log have the same one if each command did
/// the same to both, and do not have the same again once one did not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Footprint(u128);

impl Footprint {
    /// That of a machine that applied nothing.
    pub const NONE: Self = Self(0);

    /// The one of this number.
    #[must_use]
    pub const fn new(footprint: u128) -> Self {
        Self(footprint)
    }

    /// Its number.
    #[must_use]
    pub const fn get(self) -> u128 {
        self.0
    }
}
