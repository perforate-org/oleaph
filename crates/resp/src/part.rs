//! Where a Redis key lies among the namespace's keys: each part it holds
//! is a key grouped under its name ([`group`]), so a shard never splits
//! one Redis key, and the parts of names lie apart from keys written
//! other ways.

use oleaph_storage::group;

/// The kind of value a Redis key holds, as `TYPE` and `SCAN TYPE` name it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// A string, held whole in one key.
    String,
}

impl Kind {
    /// What the rest of the key that holds it starts with.
    const fn tag(self) -> u8 {
        match self {
            Self::String => b's',
        }
    }

    /// Its name, as Redis names it.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::String => "string",
        }
    }

    /// The kind a part that starts with `tag` tells a key holds.
    const fn of_tag(tag: u8) -> Option<Self> {
        match tag {
            b's' => Some(Self::String),
            _ => None,
        }
    }
}

/// The key that holds the string `name` names.
pub(crate) fn string(name: &[u8]) -> Vec<u8> {
    group::key(name, &[Kind::String.tag()])
}

/// The Redis key `key` tells of, and what it holds; `None` for a key
/// that tells of none, as one the gateway did not write.
pub(crate) fn named(key: &[u8]) -> Option<(Vec<u8>, Kind)> {
    let (name, rest) = group::split(key)?;
    match rest {
        [tag] => Some((name, Kind::of_tag(*tag)?)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_string_comes_back_with_its_name() {
        let key = string(b"player:1");
        assert_eq!(named(&key), Some((b"player:1".to_vec(), Kind::String)));
        assert_eq!(Kind::String.name(), "string");
    }

    #[test]
    fn other_keys_tell_of_no_redis_key() {
        assert_eq!(named(b"plain"), None);
        assert_eq!(named(&group::key(b"a", b"")), None);
        assert_eq!(named(&group::key(b"a", b"x")), None);
        assert_eq!(named(&group::key(b"a", b"ss")), None);
    }
}
