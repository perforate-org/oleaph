//! The bytes that cross between a language and Rust. `napi/ts/frame.ts` and
//! `python/oleaph/_frame.py` are the other side of each function here.

use std::io;

use oleaph_client::Page;
use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_sdk::{Batch, Guarded, Map, Raw};
use oleaph_shard::NamespaceId;
use oleaph_storage::{Bounds, End, Span};

use crate::failure::Failure;

/// The tags of [`Act`]s.
const PUT: u8 = 0;
const DELETE: u8 = 1;
const INSERT: u8 = 2;
const ADD: u8 = 3;

/// What says whether a value follows, or a failure.
const NONE: u8 = 0;
const HELD: u8 = 1;
const FAILED: u8 = 2;

/// What a call is answered: the bytes it asked for, if there are any.
pub type Answer = Result<Option<Vec<u8>>, Failure>;

/// One write asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Act {
    Put { key: Raw, value: Vec<u8> },
    Delete { key: Raw },
    Insert { key: Raw, value: Vec<u8> },
    Add { key: Raw, by: i64, within: Bounds },
}

impl Act {
    fn read(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let tag: u8 = reader.read()?;
        let key = Raw::new(reader.bytes()?);
        Ok(match tag {
            PUT => Self::Put {
                key,
                value: reader.bytes()?.to_vec(),
            },
            DELETE => Self::Delete { key },
            INSERT => Self::Insert {
                key,
                value: reader.bytes()?.to_vec(),
            },
            ADD => {
                let by = signed(reader)?;
                let (least, most) = (signed(reader)?, signed(reader)?);
                let within = Bounds::new(least, most).ok_or(DecodeError::Invalid)?;
                Self::Add { key, by, within }
            }
            other => return Err(DecodeError::Tag(other)),
        })
    }
}

fn signed(reader: &mut Reader<'_>) -> Result<i64, DecodeError> {
    reader.read().map(i64::from_le_bytes)
}

/// The writes `frame` holds, in order. What follows one that does not
/// read means nothing.
fn acts(frame: &[u8]) -> impl Iterator<Item = Result<Act, DecodeError>> {
    let mut reader = Reader::new(frame);
    std::iter::from_fn(move || (reader.remaining() > 0).then(|| Act::read(&mut reader)))
}

/// Every key of `namespace`, holding bytes.
pub(crate) const fn whole(namespace: NamespaceId) -> Map<Raw, Vec<u8>> {
    Map::whole(namespace)
}

/// The keys from `start` on, before `end` if there is one: `None` when no
/// key is.
pub(crate) fn span(start: &[u8], end: Option<&[u8]>) -> Option<Span> {
    let end = end.map_or(End::Unbounded, |end| End::Before(end.to_vec()));
    Span::new(start, end)
}

/// The writes a frame holds, by what may apply them.
#[derive(Debug)]
pub(crate) enum Writes {
    /// Puts and deletes alone: their keys may lie on any shards.
    Plain(Batch),
    /// Some has a condition, which the one shard that holds all the keys
    /// checks.
    Guarded(Guarded),
}

/// The writes `frame` holds, on `namespace`.
///
/// # Errors
///
/// When the frame does not read.
pub(crate) fn writes(namespace: NamespaceId, frame: &[u8]) -> Result<Writes, DecodeError> {
    let map = whole(namespace);
    let acts: Vec<Act> = acts(frame).collect::<Result<_, _>>()?;
    let plain = acts.iter().try_fold(Batch::new(), |batch, act| match act {
        Act::Put { key, value } => Some(batch.put(&map, key, value)),
        Act::Delete { key } => Some(batch.remove(&map, key)),
        Act::Insert { .. } | Act::Add { .. } => None,
    });
    Ok(plain.map_or_else(
        || Writes::Guarded(together(namespace, &acts)),
        Writes::Plain,
    ))
}

/// The writes `frame` holds, on `namespace`, for one shard to apply
/// whether or not they have conditions.
///
/// # Errors
///
/// When the frame does not read.
pub(crate) fn guarded(namespace: NamespaceId, frame: &[u8]) -> Result<Guarded, DecodeError> {
    let acts: Vec<Act> = acts(frame).collect::<Result<_, _>>()?;
    Ok(together(namespace, &acts))
}

/// `acts`, on `namespace`, to run as one.
fn together(namespace: NamespaceId, acts: &[Act]) -> Guarded {
    let map = whole(namespace);
    let counters: Map<Raw, i64> = Map::whole(namespace);
    acts.iter().fold(Guarded::new(), |guarded, act| match act {
        Act::Put { key, value } => guarded.put(&map, key, value),
        Act::Delete { key } => guarded.remove(&map, key),
        Act::Insert { key, value } => guarded.insert(&map, key, value),
        Act::Add { key, by, within } => guarded.add_within(&counters, key, *by, *within),
    })
}

/// What the adds of some writes came to, in order.
pub(crate) fn sums(sums: &[i64]) -> Vec<u8> {
    sums.iter().flat_map(|sum| sum.to_le_bytes()).collect()
}

/// `held`, or nothing: a byte that says which, then its bytes.
fn put_held(out: &mut Vec<u8>, held: Option<&[u8]>) -> io::Result<()> {
    let Some(bytes) = held else {
        out.push(NONE);
        return Ok(());
    };
    out.push(HELD);
    put_bytes(out, bytes)
}

/// Lays out what the call `id` is answered.
///
/// It is for a language that takes one buffer more cheaply than an object for
/// each call: the call's number, then the bytes it asked for, or nothing, or
/// the code and the message of its failure.
pub fn put_answer(out: &mut Vec<u8>, id: u32, answer: Answer) {
    let start = out.len();
    out.extend(id.to_le_bytes());
    let laid = match answer {
        Ok(held) => put_held(out, held.as_deref()),
        Err(failure) => put_failure(out, &failure),
    };
    if let Err(error) = laid {
        // Longer than a frame can say: how it failed is not.
        out.truncate(start);
        out.extend(id.to_le_bytes());
        put_failure(out, &error.into()).unwrap_or_default();
    }
}

fn put_failure(out: &mut Vec<u8>, failure: &Failure) -> io::Result<()> {
    out.push(FAILED);
    put_bytes(out, failure.code().as_bytes())?;
    put_bytes(out, failure.message().as_bytes())
}

/// The values some keys held, in their order.
///
/// # Errors
///
/// When a value is longer than a frame can say.
pub(crate) fn values(held: &[Option<Vec<u8>>]) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    for value in held {
        put_held(&mut out, value.as_deref())?;
    }
    Ok(out)
}

/// Entries, in their order.
///
/// # Errors
///
/// As [`values`].
pub(crate) fn entries(entries: &[(Raw, Vec<u8>)]) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    for (key, value) in entries {
        put_bytes(&mut out, key.as_bytes())?;
        put_bytes(&mut out, value)?;
    }
    Ok(out)
}

/// A page: where the next starts, if one does, then its entries.
///
/// # Errors
///
/// As [`values`].
pub(crate) fn page(page: Page) -> io::Result<Vec<u8>> {
    let (entries, next) = page.into_parts();
    let mut out = Vec::new();
    put_held(&mut out, next.as_deref())?;
    for (key, value) in &entries {
        put_bytes(&mut out, key)?;
        put_bytes(&mut out, value)?;
    }
    Ok(out)
}

/// The keys `frame` holds, in their order.
///
/// # Errors
///
/// When the frame does not read.
pub(crate) fn keys(frame: &[u8]) -> Result<Vec<Raw>, DecodeError> {
    let mut reader = Reader::new(frame);
    std::iter::from_fn(|| (reader.remaining() > 0).then(|| reader.bytes().map(Raw::new))).collect()
}

#[cfg(test)]
mod tests {
    use oleaph_client::Page;
    use oleaph_codec::{DecodeError, put_bytes};
    use oleaph_sdk::{Batch, Guarded, Map, Raw};
    use oleaph_shard::NamespaceId;
    use oleaph_storage::Bounds;
    use proptest::collection::vec;
    use proptest::prelude::{Strategy, any, prop_oneof, proptest};
    use proptest::prop_assert_eq;

    use super::{
        Act, Writes, acts, entries, guarded, keys, page, put_answer, span, sums, values, whole,
        writes,
    };
    use crate::failure::{Code, Failure};

    const HERE: NamespaceId = NamespaceId::DEFAULT;

    /// A write, and the bytes `napi/ts/batch.ts` lays it out as.
    type Laid = (Act, Vec<u8>);

    /// The bytes of a write: its tag, its key, then `rest`.
    fn lay(tag: u8, key: &Raw, rest: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        put_bytes(&mut out, key.as_bytes()).unwrap();
        out.extend(rest);
        out
    }

    fn after_length(value: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        put_bytes(&mut out, value).unwrap();
        out
    }

    fn put(key: &[u8], value: &[u8]) -> Laid {
        let (key, laid) = (Raw::new(key), after_length(value));
        let bytes = lay(0, &key, &laid);
        let value = value.to_vec();
        (Act::Put { key, value }, bytes)
    }

    fn delete(key: &[u8]) -> Laid {
        let key = Raw::new(key);
        let bytes = lay(1, &key, &[]);
        (Act::Delete { key }, bytes)
    }

    fn insert(key: &[u8], value: &[u8]) -> Laid {
        let (key, laid) = (Raw::new(key), after_length(value));
        let bytes = lay(2, &key, &laid);
        let value = value.to_vec();
        (Act::Insert { key, value }, bytes)
    }

    fn add(key: &[u8], by: i64, [least, most]: [i64; 2]) -> Laid {
        let key = Raw::new(key);
        let numbers = [by, least, most].map(i64::to_le_bytes).concat();
        let bytes = lay(3, &key, &numbers);
        let within = Bounds::new(least, most).unwrap();
        (Act::Add { key, by, within }, bytes)
    }

    fn some_bytes() -> impl Strategy<Value = Vec<u8>> {
        vec(any::<u8>(), 0..8)
    }

    fn some_write() -> impl Strategy<Value = Laid> {
        let number = any::<i64>();
        prop_oneof![
            (some_bytes(), some_bytes()).prop_map(|(key, value)| put(&key, &value)),
            some_bytes().prop_map(|key| delete(&key)),
            (some_bytes(), some_bytes()).prop_map(|(key, value)| insert(&key, &value)),
            (some_bytes(), number, any::<[i64; 2]>()).prop_map(|(key, by, [a, b])| add(
                &key,
                by,
                [a.min(b), a.max(b)]
            )),
        ]
    }

    proptest! {
        #[test]
        fn writes_read_as_they_were_laid_out(laid in vec(some_write(), 0..6)) {
            let (written, frames): (Vec<Act>, Vec<Vec<u8>>) = laid.into_iter().unzip();
            let frame = frames.concat();
            let read: Result<Vec<Act>, _> = acts(&frame).collect();
            prop_assert_eq!(read, Ok(written));
        }

        #[test]
        fn a_frame_of_anything_reads_or_is_refused(frame in vec(any::<u8>(), 0..64)) {
            let _guarded = guarded(HERE, &frame);
            let _keys = keys(&frame);
        }

        #[test]
        fn keys_read_as_they_were_laid_out(laid in vec(some_bytes(), 0..6)) {
            let mut frame = Vec::new();
            for key in &laid {
                put_bytes(&mut frame, key).unwrap();
            }
            let expected = laid.into_iter().map(Raw::new).collect();
            prop_assert_eq!(keys(&frame), Ok(expected));
        }
    }

    #[test]
    fn puts_and_deletes_alone_may_lie_on_any_shards() {
        let frame = [put(b"a", b"1").1, delete(b"b").1].concat();
        let map = whole(HERE);
        let expected = Batch::new()
            .put(&map, &Raw::new("a"), &b"1".to_vec())
            .remove(&map, &Raw::new("b"));
        let read = writes(HERE, &frame).unwrap();
        let expected = Writes::Plain(expected);
        assert_eq!(format!("{read:?}"), format!("{expected:?}"));
    }

    #[test]
    fn a_condition_has_one_shard_apply_every_write() {
        let plain = || [put(b"a", b"1").1, delete(b"b").1].concat();
        let (map, key) = (whole(HERE), Raw::new("c"));
        let counters: Map<Raw, i64> = Map::whole(HERE);
        let expected = || {
            Guarded::new()
                .put(&map, &Raw::new("a"), &b"1".to_vec())
                .remove(&map, &Raw::new("b"))
        };
        let within = Bounds::new(0, 9).unwrap();
        for (laid, whole) in [
            (
                insert(b"c", b"2").1,
                expected().insert(&map, &key, &b"2".to_vec()),
            ),
            (
                add(b"c", 4, [0, 9]).1,
                expected().add_within(&counters, &key, 4, within),
            ),
        ] {
            let read = writes(HERE, &[plain(), laid].concat()).unwrap();
            let whole = Writes::Guarded(whole);
            assert_eq!(format!("{read:?}"), format!("{whole:?}"));
        }
        let read = guarded(HERE, &plain()).unwrap();
        assert_eq!(format!("{read:?}"), format!("{:?}", expected()));
    }

    #[test]
    fn a_write_that_means_nothing_is_refused() {
        let backwards = [
            &[3, 0, 0, 0, 0][..],
            &1_i64.to_le_bytes(),
            &2_i64.to_le_bytes(),
            &1_i64.to_le_bytes(),
        ]
        .concat();
        let refused = writes(HERE, &backwards).unwrap_err();
        assert_eq!(refused, DecodeError::Invalid, "bounds the wrong way round");
        let unknown = guarded(HERE, &[9, 0, 0, 0, 0]).unwrap_err();
        assert_eq!(unknown, DecodeError::Tag(9), "no such write");
        assert!(writes(HERE, &[0, 1]).is_err(), "cut short");
    }

    #[test]
    fn sums_lie_one_after_another() {
        assert_eq!(sums(&[]), Vec::<u8>::new(), "none");
        let laid = [&1_i64.to_le_bytes()[..], &(-2_i64).to_le_bytes()].concat();
        assert_eq!(sums(&[1, -2]), laid, "in order");
    }

    #[test]
    fn answers_lie_as_the_languages_read_them() {
        let held = [None, Some(Vec::new()), Some(vec![8])];
        let laid = [0, 1, 0, 0, 0, 0, 1, 1, 0, 0, 0, 8];
        assert_eq!(values(&held).unwrap(), laid, "nothing held, and what is");
        let entry = [1, 0, 0, 0, b'k', 1, 0, 0, 0, 7];
        let read = [(Raw::new("k"), vec![7])];
        assert_eq!(entries(&read).unwrap(), entry, "a key, then its value");
        let paged = vec![(b"k".to_vec(), vec![7])];
        let last = page(Page::new(paged.clone(), None)).unwrap();
        assert_eq!(last, [&[0][..], &entry].concat(), "the last page");
        let more = page(Page::new(paged, Some(vec![b'l']))).unwrap();
        let next = [1, 1, 0, 0, 0, b'l'];
        assert_eq!(more, [&next[..], &entry].concat(), "a page before another");
    }

    #[test]
    fn answers_name_their_call() {
        let mut out = Vec::new();
        put_answer(&mut out, 7, Ok(None));
        put_answer(&mut out, 256, Ok(Some(vec![9])));
        put_answer(&mut out, 8, Err(Failure::new(Code::Io, &"no")));
        let held = [0, 1, 0, 0, 1, 1, 0, 0, 0, 9];
        let failed = [
            8, 0, 0, 0, 2, 2, 0, 0, 0, b'i', b'o', 2, 0, 0, 0, b'n', b'o',
        ];
        assert_eq!(out, [&[7, 0, 0, 0, 0][..], &held, &failed].concat());
    }

    #[test]
    fn a_span_ends_before_its_end() {
        let bounded = span(b"a", Some(b"c")).unwrap();
        assert!(bounded.contains(b"b"), "between");
        assert!(!bounded.contains(b"c"), "the end is out");
        assert!(span(b"a", None).unwrap().contains(b"z"), "no end");
        assert_eq!(span(b"c", Some(b"c")), None, "no key is within");
    }
}
