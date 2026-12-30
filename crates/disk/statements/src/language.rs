//! What a statement is written in.

use std::time::Duration;

/// What a statement is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Language {
    /// SQL.
    Sql,
    /// GQL, or Cypher.
    Gql,
    /// The commands of Redis.
    Redis,
}

impl Language {
    pub(crate) const ALL: [Self; 3] = [Self::Sql, Self::Gql, Self::Redis];

    /// What it is called.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Sql => "sql",
            Self::Gql => "gql",
            Self::Redis => "redis",
        }
    }

    /// How long one takes that is slow.
    pub(crate) const fn slow(self) -> Duration {
        match self {
            Self::Sql | Self::Gql => Duration::from_millis(100),
            Self::Redis => Duration::from_millis(10),
        }
    }

    /// The byte that stands for it.
    pub(crate) const fn tag(self) -> u8 {
        match self {
            Self::Sql => 0,
            Self::Gql => 1,
            Self::Redis => 2,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Language;

    #[test]
    fn each_has_a_name_of_its_own() {
        let names = Language::ALL.map(Language::name);
        assert_eq!(names, ["sql", "gql", "redis"]);
    }
}
