//! Reading the commands on hashes.

use super::{Words, bounds, integer};
use crate::command::{Added, Command, Hash, Whole};
use crate::refusal::Refusal;

/// `HSET key field value ...` and `HMSET`.
pub(super) fn set(mut words: Words, added: Added) -> Result<Command, Refusal> {
    let name = words.name;
    let key = words.next()?;
    let mut pairs = Vec::new();
    while let Some(field) = words.words.next() {
        let value = words.words.next().ok_or(Refusal::Arity(name))?;
        pairs.push((field, value));
    }
    if pairs.is_empty() {
        return Err(Refusal::Arity(name));
    }
    Ok(Command::Hash(Hash::Set { key, pairs, added }))
}

/// `HSETNX key field value`.
pub(super) fn set_nx(mut words: Words) -> Result<Command, Refusal> {
    let key = words.next()?;
    let field = words.next()?;
    let value = words.last()?;
    Ok(Command::Hash(Hash::SetNx { key, field, value }))
}

/// `HGET key field`.
pub(super) fn get(mut words: Words) -> Result<Command, Refusal> {
    let key = words.next()?;
    let field = words.last()?;
    Ok(Command::Hash(Hash::Get { key, field }))
}

/// `HMGET key field ...`.
pub(super) fn mget(mut words: Words) -> Result<Command, Refusal> {
    let key = words.next()?;
    let fields = words.rest()?;
    Ok(Command::Hash(Hash::MGet { key, fields }))
}

/// `HEXISTS key field`.
pub(super) fn exists(mut words: Words) -> Result<Command, Refusal> {
    let key = words.next()?;
    let field = words.last()?;
    Ok(Command::Hash(Hash::Exists { key, field }))
}

/// `HSTRLEN key field`.
pub(super) fn strlen(mut words: Words) -> Result<Command, Refusal> {
    let key = words.next()?;
    let field = words.last()?;
    Ok(Command::Hash(Hash::Strlen { key, field }))
}

/// `HDEL key field ...`.
pub(super) fn del(mut words: Words) -> Result<Command, Refusal> {
    let key = words.next()?;
    let fields = words.rest()?;
    Ok(Command::Hash(Hash::Del { key, fields }))
}

/// `HINCRBY key field by [MIN n] [MAX n]`.
pub(super) fn incr_by(mut words: Words) -> Result<Command, Refusal> {
    let key = words.next()?;
    let field = words.next()?;
    let by = integer(&words.next()?)?;
    let within = bounds(words)?;
    Ok(Command::Hash(Hash::IncrBy {
        key,
        field,
        by,
        within,
    }))
}

/// `HGETALL key`, `HKEYS key` and `HVALS key`.
pub(super) fn all(words: Words, whole: Whole) -> Result<Command, Refusal> {
    Ok(Command::Hash(Hash::All(words.last()?, whole)))
}

#[cfg(test)]
mod tests {
    use crate::command::{Added, Bounds, Command, Hash, Whole};
    use crate::frame::Request;
    use crate::refusal::Refusal;

    fn read(line: &str) -> Result<Command, Refusal> {
        let words = line
            .split(' ')
            .map(|word| word.as_bytes().to_vec())
            .collect();
        crate::read(Request::new(words))
    }

    fn bytes(text: &str) -> Vec<u8> {
        text.as_bytes().to_vec()
    }

    #[test]
    fn hset_takes_pairs() {
        assert_eq!(
            read("HSET h a 1 b 2"),
            Ok(Command::Hash(Hash::Set {
                key: bytes("h"),
                pairs: vec![(bytes("a"), bytes("1")), (bytes("b"), bytes("2"))],
                added: Added::Count,
            }))
        );
        assert_eq!(read("HSET h a"), Err(Refusal::Arity("hset")), "no value");
        assert_eq!(read("HMSET h"), Err(Refusal::Arity("hmset")), "no pair");
        assert!(matches!(
            read("hmset h a 1"),
            Ok(Command::Hash(Hash::Set {
                added: Added::Done,
                ..
            }))
        ));
    }

    #[test]
    fn hash_reads_name_their_fields() {
        let field = |key: &str, field: &str| (bytes(key), bytes(field));
        assert_eq!(
            read("HGET h a"),
            Ok(Command::Hash(Hash::Get {
                key: field("h", "a").0,
                field: field("h", "a").1
            }))
        );
        assert_eq!(read("HGET h"), Err(Refusal::Arity("hget")));
        assert_eq!(read("HGET h a b"), Err(Refusal::Arity("hget")));
        assert_eq!(
            read("HMGET h a b"),
            Ok(Command::Hash(Hash::MGet {
                key: bytes("h"),
                fields: vec![bytes("a"), bytes("b")]
            }))
        );
        assert_eq!(read("HMGET h"), Err(Refusal::Arity("hmget")));
        assert_eq!(
            read("HEXISTS h a"),
            Ok(Command::Hash(Hash::Exists {
                key: bytes("h"),
                field: bytes("a")
            }))
        );
        assert_eq!(
            read("HSTRLEN h a"),
            Ok(Command::Hash(Hash::Strlen {
                key: bytes("h"),
                field: bytes("a")
            }))
        );
        assert_eq!(read("HLEN h"), Ok(Command::Hash(Hash::Len(bytes("h")))));
        assert_eq!(
            read("HGETALL h"),
            Ok(Command::Hash(Hash::All(bytes("h"), Whole::Pairs)))
        );
        assert_eq!(
            read("HKEYS h"),
            Ok(Command::Hash(Hash::All(bytes("h"), Whole::Fields)))
        );
        assert_eq!(
            read("HVALS h"),
            Ok(Command::Hash(Hash::All(bytes("h"), Whole::Values)))
        );
        assert_eq!(read("HVALS h x"), Err(Refusal::Arity("hvals")));
    }

    #[test]
    fn hash_writes_name_their_fields() {
        assert_eq!(
            read("HSETNX h a 1"),
            Ok(Command::Hash(Hash::SetNx {
                key: bytes("h"),
                field: bytes("a"),
                value: bytes("1")
            }))
        );
        assert_eq!(
            read("HDEL h a b"),
            Ok(Command::Hash(Hash::Del {
                key: bytes("h"),
                fields: vec![bytes("a"), bytes("b")]
            }))
        );
        assert_eq!(read("HDEL h"), Err(Refusal::Arity("hdel")));
        assert_eq!(
            read("HINCRBY h gold -5 MIN 0"),
            Ok(Command::Hash(Hash::IncrBy {
                key: bytes("h"),
                field: bytes("gold"),
                by: -5,
                within: Bounds::new(0, i64::MAX).unwrap(),
            }))
        );
        assert_eq!(read("HINCRBY h gold x"), Err(Refusal::NotInteger));
        assert_eq!(read("HINCRBY h gold 1 MIN"), Err(Refusal::Syntax));
    }
}
