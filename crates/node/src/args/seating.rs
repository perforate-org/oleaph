//! Which seat a node's vote key is asked for.

use std::str::FromStr;

use oleaph_shard::ShardId;

/// A seat a node is to vote in with a key it drew already.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Seating {
    /// In the first committee of a shard a charter is to name.
    Charter(ShardId),
    /// In whichever committee seats it in a member's place next.
    Standby,
}

impl Seating {
    /// The word for [`Seating::Standby`].
    pub const STANDBY: &str = "standby";
}

/// A word that names no seat.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("expected a shard's id, or `standby`")]
#[non_exhaustive]
pub struct NoSeating;

impl FromStr for Seating {
    type Err = NoSeating;

    fn from_str(word: &str) -> Result<Self, NoSeating> {
        match word {
            Self::STANDBY => Ok(Self::Standby),
            id => id
                .parse()
                .map(|id| Self::Charter(ShardId::new(id)))
                .map_err(|_| NoSeating),
        }
    }
}

#[cfg(test)]
mod tests {
    use oleaph_shard::ShardId;

    use super::{NoSeating, Seating};

    #[test]
    fn a_seating_is_a_shard_s_or_standby() {
        let shard = Seating::Charter(ShardId::new(40));
        assert_eq!("40".parse(), Ok(shard), "a shard's");
        assert_eq!("standby".parse(), Ok(Seating::Standby), "standby");
        assert_eq!("other".parse::<Seating>(), Err(NoSeating), "neither");
    }
}
