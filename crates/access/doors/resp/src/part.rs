//! Where a Redis key lies among the space's keys: each part it holds
//! is a key grouped under its name ([`group`]), so a shard never splits
//! one Redis key, and the parts of names lie apart from keys written
//! other ways.

use oleaph_storage::{Members, Scores, group};

/// The kind of value a Redis key holds, as `TYPE` and `SCAN TYPE` name it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// A string, held whole in one key.
    String,
    /// A hash: a head that counts its fields, and a key for each field
    /// just after it ([`Members`]).
    Hash,
    /// A sorted set: a head that counts its members, and two keys for
    /// each member just after it, one by name and one by score
    /// ([`Scores`]).
    Sorted,
    /// A set: a head that counts its members, and an empty key for each
    /// member just after it ([`Members`]).
    Set,
    /// A list: a head that counts its members, and a key for each value
    /// just after it, named by its place, so their keys keep list order
    /// ([`Members`]).
    List,
}

impl Kind {
    /// Every kind, in the order of their keys.
    pub(crate) const ALL: [Self; KINDS] = [
        Self::String,
        Self::Hash,
        Self::Sorted,
        Self::Set,
        Self::List,
    ];

    /// The kind whose key holds something, of the values `kinds` read
    /// in the order of [`Kind::ALL`].
    pub(crate) fn held(kinds: &[Option<Vec<u8>>]) -> Option<Self> {
        Self::ALL
            .into_iter()
            .zip(kinds)
            .find_map(|(kind, value)| value.as_ref().map(|_| kind))
    }

    /// What its key held, of the values `kinds` read in the order of
    /// [`Kind::ALL`].
    pub(crate) fn of(self, kinds: Vec<Option<Vec<u8>>>) -> Option<Vec<u8>> {
        Self::ALL
            .into_iter()
            .zip(kinds)
            .find_map(|(kind, value)| (kind == self).then_some(value))
            .flatten()
    }

    /// What the rest of the key that holds it starts with.
    const fn tag(self) -> u8 {
        match self {
            Self::String => b's',
            Self::Hash => b'h',
            Self::Sorted => b'z',
            Self::Set => b'S',
            Self::List => b'l',
        }
    }

    /// The members under its head, for a kind that has a head: every
    /// kind but a string.
    pub(crate) fn members(self, name: &[u8]) -> Option<Members> {
        match self {
            Self::String => None,
            Self::Hash => Some(fields(name)),
            Self::Sorted => Some(scores(name).members().clone()),
            Self::Set => Some(set(name)),
            Self::List => Some(list(name)),
        }
    }

    /// Its name, as Redis names it.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::String => "string",
            Self::Hash => "hash",
            Self::Sorted => "zset",
            Self::Set => "set",
            Self::List => "list",
        }
    }

    /// The kind a part that starts with `tag` tells a key holds.
    const fn of_tag(tag: u8) -> Option<Self> {
        match tag {
            b's' => Some(Self::String),
            b'h' => Some(Self::Hash),
            b'z' => Some(Self::Sorted),
            b'S' => Some(Self::Set),
            b'l' => Some(Self::List),
            _ => None,
        }
    }
}

/// The key that holds the string `name` names.
pub(crate) fn string(name: &[u8]) -> Vec<u8> {
    group::key(name, &[Kind::String.tag()])
}

/// The key that holds the head of the hash `name` names.
pub(crate) fn head(name: &[u8]) -> Vec<u8> {
    group::key(name, &[Kind::Hash.tag()])
}

/// The fields of the hash `name` names.
pub(crate) fn fields(name: &[u8]) -> Members {
    Members::new(head(name))
}

/// The key that holds the head of the sorted set `name` names.
pub(crate) fn board(name: &[u8]) -> Vec<u8> {
    group::key(name, &[Kind::Sorted.tag()])
}

/// The members of the sorted set `name` names.
pub(crate) fn scores(name: &[u8]) -> Scores {
    Scores::new(board(name))
}

/// The members of the set `name` names, under its head.
pub(crate) fn set(name: &[u8]) -> Members {
    Members::new(group::key(name, &[Kind::Set.tag()]))
}

/// The values of the list `name` names, under its head.
pub(crate) fn list(name: &[u8]) -> Members {
    Members::new(group::key(name, &[Kind::List.tag()]))
}

/// The keys that tell what `name` holds, a string, a hash, a sorted set,
/// a set or a list: the string and the heads, in the order of
/// [`Kind::ALL`].
pub(crate) fn kinds(name: &[u8]) -> [Vec<u8>; KINDS] {
    Kind::ALL.map(|kind| group::key(name, &[kind.tag()]))
}

/// The keys that hold what `name` holds when it holds something other
/// than `kind`.
pub(crate) fn others(name: &[u8], kind: Kind) -> impl Iterator<Item = Vec<u8>> {
    Kind::ALL
        .into_iter()
        .filter(move |other| *other != kind)
        .map(|other| group::key(name, &[other.tag()]))
}

/// How many kinds of value a Redis key may hold.
pub(crate) const KINDS: usize = 5;

/// The Redis key `key` tells of, and what it holds; `None` for a key
/// that tells of none, as one the gateway did not write.
pub(crate) fn named(key: &[u8]) -> Option<(Vec<u8>, Kind)> {
    let (name, rest) = group::split(key)?;
    match rest {
        [tag] => Some((name, Kind::of_tag(*tag)?)),
        _ => None,
    }
}

/// What one of the space's keys holds of a Redis key.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Piece {
    /// The string.
    String,
    /// The value of this field of the hash.
    Field(Vec<u8>),
    /// That this is a member of the set.
    Member(Vec<u8>),
    /// The score of this member of the sorted set ([`oleaph_storage::Score::decode`]).
    Scored(Vec<u8>),
    /// The value at this place of the list: the others lie before and after it
    /// as their places do.
    Place(u64),
    /// What follows from the others: how many there are, or the order of their
    /// scores.
    Implied,
}

impl Piece {
    /// The Redis key that `key` holds something of, and what; `None` for a key
    /// that holds nothing of any.
    #[must_use]
    pub fn of(key: &[u8]) -> Option<(Vec<u8>, Self)> {
        let (name, rest) = group::split(key)?;
        let (tag, rest) = rest.split_first()?;
        let kind = Kind::of_tag(*tag)?;
        if rest.is_empty() {
            let is_whole = kind == Kind::String;
            let piece = if is_whole {
                Self::String
            } else {
                Self::Implied
            };
            return Some((name, piece));
        }
        let members = kind.members(&name)?;
        let member = key.strip_prefix(members.prefix())?;
        let piece = match kind {
            Kind::String => return None,
            Kind::Hash => Self::Field(member.to_vec()),
            Kind::Set => Self::Member(member.to_vec()),
            Kind::List => Self::Place(u64::from_be_bytes(member.try_into().ok()?)),
            Kind::Sorted if scores(&name).read_ranked(key).is_some() => Self::Implied,
            Kind::Sorted => {
                let named = scores(&name).scored(b"").key().to_vec();
                Self::Scored(key.strip_prefix(named.as_slice())?.to_vec())
            }
        };
        Some((name, piece))
    }
}

#[cfg(test)]
mod tests {
    use oleaph_storage::Score;

    use super::*;

    #[test]
    fn each_key_tells_what_it_holds_of_a_redis_key() {
        let score = Score::new(1.5).unwrap();
        for (key, piece) in [
            (string(b"k"), Piece::String),
            (head(b"k"), Piece::Implied),
            (set(b"k").head().to_vec(), Piece::Implied),
            (
                fields(b"k").member(b"gold").key().to_vec(),
                Piece::Field(b"gold".to_vec()),
            ),
            (
                set(b"k").member(b"").key().to_vec(),
                Piece::Member(Vec::new()),
            ),
            (
                scores(b"k").scored(b"ann").key().to_vec(),
                Piece::Scored(b"ann".to_vec()),
            ),
            (scores(b"k").ranked(score, b"ann"), Piece::Implied),
            (
                list(b"k").member(&7_u64.to_be_bytes()).key().to_vec(),
                Piece::Place(7),
            ),
        ] {
            assert_eq!(Piece::of(&key), Some((b"k".to_vec(), piece)));
        }
        let short = list(b"k").member(b"7").key().to_vec();
        for other in [&b"plain"[..], &short, &group::key(b"k", b"?")] {
            assert_eq!(Piece::of(other), None, "{other:?}");
        }
        assert_eq!(Piece::of(&group::key(b"k", b"sx")), None);
    }

    #[test]
    fn a_string_comes_back_with_its_name() {
        let key = string(b"player:1");
        assert_eq!(named(&key), Some((b"player:1".to_vec(), Kind::String)));
        assert_eq!(Kind::String.name(), "string");
    }

    #[test]
    fn a_hash_comes_back_by_its_head_alone() {
        assert_eq!(named(&head(b"h")), Some((b"h".to_vec(), Kind::Hash)));
        assert_eq!(Kind::Hash.name(), "hash");
        let field = fields(b"h").member(b"gold");
        assert_eq!(named(field.key()), None, "a field is no key of its own");
        let set_head = set(b"h").head().to_vec();
        let list_head = list(b"h").head().to_vec();
        assert_eq!(
            kinds(b"h"),
            [
                string(b"h"),
                head(b"h"),
                board(b"h"),
                set_head.clone(),
                list_head.clone()
            ]
        );
        assert_eq!(
            others(b"h", Kind::Hash).collect::<Vec<_>>(),
            [string(b"h"), board(b"h"), set_head, list_head]
        );
    }

    #[test]
    fn a_sorted_set_comes_back_by_its_head_alone() {
        assert_eq!(named(&board(b"z")), Some((b"z".to_vec(), Kind::Sorted)));
        assert_eq!(Kind::Sorted.name(), "zset");
        let member = scores(b"z").scored(b"ann");
        assert_eq!(named(member.key()), None, "a member is no key of its own");
        assert_eq!(scores(b"z").members().head(), board(b"z"));
        assert_eq!(
            Kind::held(&[None, None, Some(Vec::new())]),
            Some(Kind::Sorted)
        );
        assert_eq!(
            Kind::held(&[Some(Vec::new()), Some(Vec::new())]),
            Some(Kind::String)
        );
        assert_eq!(Kind::held(&[None, None, None]), None);
        let read = vec![None, Some(b"2".to_vec()), None];
        assert_eq!(Kind::Hash.of(read.clone()), Some(b"2".to_vec()));
        assert_eq!(Kind::Sorted.of(read), None);
    }

    #[test]
    fn a_set_comes_back_by_its_head_alone() {
        let members = set(b"s");
        assert_eq!(named(members.head()), Some((b"s".to_vec(), Kind::Set)));
        assert_eq!(Kind::Set.name(), "set");
        assert_eq!(named(members.member(b"ann").key()), None);
        assert_eq!(Kind::Set.members(b"s"), Some(members));
        assert_eq!(Kind::Hash.members(b"s"), Some(fields(b"s")));
        assert_eq!(
            Kind::Sorted.members(b"s"),
            Some(scores(b"s").members().clone())
        );
        assert_eq!(Kind::String.members(b"s"), None);
    }

    #[test]
    fn a_list_comes_back_by_its_head_alone() {
        let values = list(b"l");
        assert_eq!(named(values.head()), Some((b"l".to_vec(), Kind::List)));
        assert_eq!(Kind::List.name(), "list");
        assert_eq!(named(values.member(&[0; 8]).key()), None);
        assert_eq!(Kind::List.members(b"l"), Some(values));
        assert_eq!(
            Kind::held(&[None, None, None, None, Some(Vec::new())]),
            Some(Kind::List)
        );
    }

    #[test]
    fn other_keys_tell_of_no_redis_key() {
        assert_eq!(named(b"plain"), None);
        assert_eq!(named(&group::key(b"a", b"")), None);
        assert_eq!(named(&group::key(b"a", b"x")), None);
        assert_eq!(named(&group::key(b"a", b"ss")), None);
    }
}
