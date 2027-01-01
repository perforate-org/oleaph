//! The bytes that cross between a language and Rust. `napi/ts/frame.ts` and
//! `python/oleaph/_frame.py` are the other side of each function here.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::time::Duration;

use oleaph_codec::{DecodeError, Reader, put_bytes, put_count};
use oleaph_sdk::{Batch, Guarded, Map, Raw};
use oleaph_shard::SpaceId;
use oleaph_storage::{Bounds, Ends, KeyValue, Window, WriteBatch};

use crate::failure::Failure;

/// The tags of [`Act`]s.
const PUT: u8 = 0;
const DELETE: u8 = 1;
const INSERT: u8 = 2;
const ADD: u8 = 3;

/// The tags of [`Stays`].
const LASTING: u8 = 0;
const EXPIRING: u8 = 1;
const AS_BEFORE: u8 = 2;

/// How many nanoseconds a millisecond has.
const NANOS_A_MILLI: u128 = 1_000_000;

/// What says whether a value follows, or a failure.
const NONE: u8 = 0;
const HELD: u8 = 1;
const FAILED: u8 = 2;

/// What a call is answered: the bytes it asked for, if there are any.
pub type Answer = Result<Option<Vec<u8>>, Failure>;

/// An answer that is on its way.
pub type Coming = Pin<Box<dyn Future<Output = Answer> + Send>>;

/// How long a value put stays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stays {
    /// It lasts.
    Lasting,
    /// So long from the moment it is written at.
    Expiring(Duration),
    /// As long as the value it replaces would have.
    AsBefore,
}

impl Stays {
    fn read(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read()? {
            LASTING => Ok(Self::Lasting),
            EXPIRING => reader.read().map(Duration::from_millis).map(Self::Expiring),
            AS_BEFORE => Ok(Self::AsBefore),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// One write asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Act {
    Put {
        key: Raw,
        value: Vec<u8>,
        stays: Stays,
    },
    Delete {
        key: Raw,
    },
    Insert {
        key: Raw,
        value: Vec<u8>,
        /// How long it stays, unless it lasts.
        expires_in: Option<Duration>,
    },
    Add {
        key: Raw,
        by: i64,
        within: Bounds,
    },
}

impl Act {
    fn read(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let tag: u8 = reader.read()?;
        let key = Raw::new(reader.bytes()?);
        Ok(match tag {
            PUT => Self::Put {
                key,
                value: reader.bytes()?.to_vec(),
                stays: Stays::read(reader)?,
            },
            DELETE => Self::Delete { key },
            INSERT => Self::Insert {
                key,
                value: reader.bytes()?.to_vec(),
                expires_in: match Stays::read(reader)? {
                    Stays::Lasting => None,
                    Stays::Expiring(length) => Some(length),
                    Stays::AsBefore => return Err(DecodeError::Invalid),
                },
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

/// Every key of `space`, holding bytes.
pub(crate) const fn whole(space: SpaceId) -> Map<Raw, Vec<u8>> {
    Map::whole(space)
}

/// The window `frame` holds, as [`Window::encode`] lays it.
///
/// # Errors
///
/// When the frame does not read.
pub(crate) fn window(frame: &[u8]) -> Result<Window, DecodeError> {
    let mut reader = Reader::new(frame);
    let window = Window::decode(&mut reader)?;
    reader.finish()?;
    Ok(window)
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

/// The writes `frame` holds, on `space`, and their keys.
///
/// # Errors
///
/// When the frame does not read.
pub(crate) fn writes(space: SpaceId, frame: &[u8]) -> Result<(Writes, Vec<Raw>), DecodeError> {
    let map = whole(space);
    let acts: Vec<Act> = acts(frame).collect::<Result<_, _>>()?;
    let plain = acts.iter().try_fold(Batch::new(), |batch, act| match act {
        Act::Put { key, value, stays } => match *stays {
            Stays::Lasting => Some(batch.put(&map, key, value)),
            Stays::Expiring(length) => Some(batch.put_expiring(&map, key, value, length)),
            Stays::AsBefore => None,
        },
        Act::Delete { key } => Some(batch.remove(&map, key)),
        Act::Insert { .. } | Act::Add { .. } => None,
    });
    let writes = plain.map_or_else(|| Writes::Guarded(together(space, &acts)), Writes::Plain);
    Ok((writes, keys_of(acts)))
}

/// The writes `frame` holds, each a put or a delete.
///
/// # Errors
///
/// When the frame does not read, or holds another write.
pub(crate) fn plain(frame: &[u8]) -> Result<WriteBatch, DecodeError> {
    acts(frame).try_fold(WriteBatch::new(), |batch, act| match act? {
        Act::Put { key, value, stays } => {
            let ends = match stays {
                Stays::Lasting => Ends::Never,
                Stays::Expiring(length) => Ends::After(length),
                Stays::AsBefore => return Err(DecodeError::Invalid),
            };
            Ok(batch.put_for(key.as_bytes(), value, ends))
        }
        Act::Delete { key } => Ok(batch.delete(key.as_bytes())),
        Act::Insert { .. } | Act::Add { .. } => Err(DecodeError::Invalid),
    })
}

/// The writes `frame` holds, on `space`, for one shard to apply
/// whether or not they have conditions, and their keys.
///
/// # Errors
///
/// When the frame does not read.
pub(crate) fn guarded(space: SpaceId, frame: &[u8]) -> Result<(Guarded, Vec<Raw>), DecodeError> {
    let acts: Vec<Act> = acts(frame).collect::<Result<_, _>>()?;
    Ok((together(space, &acts), keys_of(acts)))
}

/// The keys that `acts` write.
fn keys_of(acts: Vec<Act>) -> Vec<Raw> {
    let key = |act| match act {
        Act::Put { key, .. }
        | Act::Delete { key }
        | Act::Insert { key, .. }
        | Act::Add { key, .. } => key,
    };
    acts.into_iter().map(key).collect()
}

/// `acts`, on `space`, to run as one.
fn together(space: SpaceId, acts: &[Act]) -> Guarded {
    let map = whole(space);
    let counters: Map<Raw, i64> = Map::whole(space);
    acts.iter().fold(Guarded::new(), |guarded, act| match act {
        Act::Put { key, value, stays } => match *stays {
            Stays::Lasting => guarded.put(&map, key, value),
            Stays::Expiring(length) => guarded.put_expiring(&map, key, value, length),
            Stays::AsBefore => guarded.replace(&map, key, value),
        },
        Act::Delete { key } => guarded.remove(&map, key),
        Act::Insert {
            key,
            value,
            expires_in: None,
        } => guarded.insert(&map, key, value),
        Act::Insert {
            key,
            value,
            expires_in: Some(length),
        } => guarded.insert_expiring(&map, key, value, *length),
        Act::Add { key, by, within } => guarded.add_within(&counters, key, *by, *within),
    })
}

/// What the adds of some writes came to, in order.
pub(crate) fn sums(sums: &[i64]) -> Vec<u8> {
    sums.iter().flat_map(|sum| sum.to_le_bytes()).collect()
}

/// Appends `held`, or nothing: a byte that says which, then its bytes.
///
/// # Errors
///
/// When it is longer than a frame can say.
pub(crate) fn put_held(out: &mut Vec<u8>, held: Option<&[u8]>) -> io::Result<()> {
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
pub(crate) fn values<V: AsRef<[u8]>>(held: &[Option<V>]) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    for value in held {
        put_held(&mut out, value.as_ref().map(AsRef::as_ref))?;
    }
    Ok(out)
}

/// A value, after how much longer it is there, in whole milliseconds and no
/// shorter than it is: so one that is there has some left.
pub(crate) fn expiring(value: &[u8], left: Option<Duration>) -> Vec<u8> {
    let mut out = Vec::new();
    match left {
        None => out.push(LASTING),
        Some(left) => {
            out.push(EXPIRING);
            let millis = left.as_nanos().div_ceil(NANOS_A_MILLI);
            out.extend(u64::try_from(millis).unwrap_or(u64::MAX).to_le_bytes());
        }
    }
    out.extend(value);
    out
}

/// Entries, in their order.
///
/// # Errors
///
/// As [`values`].
pub(crate) fn entries(entries: &[KeyValue]) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    put_entries(&mut out, entries)?;
    Ok(out)
}

fn put_entries(out: &mut Vec<u8>, entries: &[KeyValue]) -> io::Result<()> {
    entries.iter().try_for_each(|entry| put_entry(out, entry))
}

/// Appends an entry: its key, then its value.
///
/// # Errors
///
/// As [`values`].
pub(crate) fn put_entry(out: &mut Vec<u8>, (key, value): &KeyValue) -> io::Result<()> {
    put_bytes(out, key)?;
    put_bytes(out, value)
}

/// Appends what is told of the answer at `place` among the questions, after that.
///
/// # Errors
///
/// As [`values`].
pub(crate) fn put_placed(out: &mut Vec<u8>, place: usize, told: &[u8]) -> io::Result<()> {
    put_count(out, place)?;
    put_bytes(out, told)
}

/// A page: the window to ask for the next with, if there may be one, then
/// its entries.
///
/// # Errors
///
/// As [`values`].
pub(crate) fn page(entries: &[KeyValue], next: Option<&Window>) -> io::Result<Vec<u8>> {
    let next = next.map(|window| {
        let mut laid = Vec::new();
        window.encode(&mut laid).map(|()| laid)
    });
    let mut out = Vec::new();
    put_held(&mut out, next.transpose()?.as_deref())?;
    put_entries(&mut out, entries)?;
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
    use std::time::Duration;

    use oleaph_codec::{DecodeError, put_bytes};
    use oleaph_sdk::{Batch, Guarded, Map, Raw};
    use oleaph_shard::SpaceId;
    use oleaph_storage::{Bounds, Ends, Span, Window, WriteBatch};
    use proptest::collection::vec;
    use proptest::prelude::{Strategy, any, prop_oneof, proptest};
    use proptest::prop_assert_eq;

    use super::{
        Act, Stays, Writes, acts, entries, expiring, guarded, keys, page, plain, put_answer,
        put_placed, sums, values, whole, window, writes,
    };
    use crate::failure::{Code, Failure};

    const HERE: SpaceId = SpaceId::DEFAULT;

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

    /// A put, with the bytes that say how long it stays.
    fn put_for(key: &[u8], value: &[u8], (stays, tag): (Stays, &[u8])) -> Laid {
        let (key, laid) = (Raw::new(key), after_length(value));
        let bytes = lay(0, &key, &[&laid, tag].concat());
        let value = value.to_vec();
        (Act::Put { key, value, stays }, bytes)
    }

    fn put(key: &[u8], value: &[u8]) -> Laid {
        put_for(key, value, (Stays::Lasting, &[0]))
    }

    /// The bytes that say that a value lives for `millis`.
    fn lasts_for(millis: u64) -> Vec<u8> {
        [&[1][..], &millis.to_le_bytes()].concat()
    }

    fn delete(key: &[u8]) -> Laid {
        let key = Raw::new(key);
        let bytes = lay(1, &key, &[]);
        (Act::Delete { key }, bytes)
    }

    fn insert(key: &[u8], value: &[u8], millis: Option<u64>) -> Laid {
        let (key, laid) = (Raw::new(key), after_length(value));
        let says = millis.map_or_else(|| vec![0], lasts_for);
        let bytes = lay(2, &key, &[laid, says].concat());
        let act = Act::Insert {
            key,
            value: value.to_vec(),
            expires_in: millis.map(Duration::from_millis),
        };
        (act, bytes)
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
            (some_bytes(), any::<u64>()).prop_map(|(key, millis)| {
                let stays = Stays::Expiring(Duration::from_millis(millis));
                put_for(&key, b"v", (stays, &lasts_for(millis)))
            }),
            some_bytes().prop_map(|key| put_for(&key, b"v", (Stays::AsBefore, &[2]))),
            some_bytes().prop_map(|key| delete(&key)),
            (some_bytes(), some_bytes(), any::<Option<u64>>())
                .prop_map(|(key, value, millis)| insert(&key, &value, millis)),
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
        let length = Duration::from_millis(9);
        let brief = put_for(b"c", b"2", (Stays::Expiring(length), &lasts_for(9)));
        let frame = [put(b"a", b"1").1, delete(b"b").1, brief.1].concat();
        let map = whole(HERE);
        let expected = Batch::new()
            .put(&map, &Raw::new("a"), &b"1".to_vec())
            .remove(&map, &Raw::new("b"))
            .put_expiring(&map, &Raw::new("c"), &b"2".to_vec(), length);
        let (read, keys) = writes(HERE, &frame).unwrap();
        assert_eq!(keys, ["a", "b", "c"].map(Raw::new));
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
        let brief = Duration::from_millis(9);
        let says = lasts_for(9);
        let lives = (Stays::Expiring(brief), says.as_slice());
        for (laid, whole) in [
            (
                insert(b"c", b"2", None).1,
                expected().insert(&map, &key, &b"2".to_vec()),
            ),
            (
                insert(b"c", b"2", Some(9)).1,
                expected().insert_expiring(&map, &key, &b"2".to_vec(), brief),
            ),
            (
                put_for(b"c", b"2", (Stays::AsBefore, &[2])).1,
                expected().replace(&map, &key, &b"2".to_vec()),
            ),
            (
                [put_for(b"c", b"2", lives).1, insert(b"d", b"3", None).1].concat(),
                expected()
                    .put_expiring(&map, &key, &b"2".to_vec(), brief)
                    .insert(&map, &Raw::new("d"), &b"3".to_vec()),
            ),
            (
                add(b"c", 4, [0, 9]).1,
                expected().add_within(&counters, &key, 4, within),
            ),
        ] {
            let (read, keys) = writes(HERE, &[plain(), laid].concat()).unwrap();
            assert_eq!(keys.get(..3), Some(&["a", "b", "c"].map(Raw::new)[..]));
            let whole = Writes::Guarded(whole);
            assert_eq!(format!("{read:?}"), format!("{whole:?}"));
        }
        let (read, keys) = guarded(HERE, &plain()).unwrap();
        assert_eq!(keys, ["a", "b"].map(Raw::new));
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
        let endless = [&insert(b"a", b"1", None).1[..11], &[2]].concat();
        let replaces = guarded(HERE, &endless).unwrap_err();
        assert_eq!(replaces, DecodeError::Invalid, "it replaces no value");
        let brief = Duration::from_millis(9);
        let expires = put_for(b"c", b"2", (Stays::Expiring(brief), &lasts_for(9)));
        let frame = [put(b"a", b"1").1, delete(b"b").1, expires.1].concat();
        let written = WriteBatch::new().put("a", "1").delete("b");
        let written = written.put_for("c", "2", Ends::After(brief));
        assert_eq!(plain(&frame), Ok(written), "a transaction's writes");
        for reads in [
            insert(b"c", b"2", None),
            put_for(b"c", b"2", (Stays::AsBefore, &[2])),
        ] {
            let frame = [frame.clone(), reads.1].concat();
            assert_eq!(plain(&frame), Err(DecodeError::Invalid), "it reads first");
        }
    }

    #[test]
    fn a_value_comes_after_how_much_longer_it_is_there() {
        assert_eq!(expiring(b"v", None), b"\x00v", "it lasts");
        let left = |nanos| expiring(b"v", Some(Duration::from_nanos(nanos)));
        assert_eq!(left(1), b"\x01\x01\0\0\0\0\0\0\0v", "no shorter than it is");
        assert_eq!(left(2_000_000), b"\x01\x02\0\0\0\0\0\0\0v");
        assert_eq!(left(2_000_001), b"\x01\x03\0\0\0\0\0\0\0v");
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
        let read = [(b"k".to_vec(), vec![7])];
        assert_eq!(entries(&read).unwrap(), entry, "a key, then its value");
        let last = page(&read, None).unwrap();
        assert_eq!(last, [&[0][..], &entry].concat(), "the last page");
        let next = Window::from(Span::FULL);
        let more = page(&read, Some(&next)).unwrap();
        let (again, rest) = more.split_at(more.len() - entry.len());
        assert_eq!((again[0], rest), (1, &entry[..]), "a page before another");
        assert_eq!(
            window(&again[5..]),
            Ok(next),
            "which it says how to ask for"
        );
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
    fn each_answer_comes_after_its_place() {
        let mut frame = Vec::new();
        put_placed(&mut frame, 0, b"ab").unwrap();
        put_placed(&mut frame, 258, b"").unwrap();
        let first = [&0_u32.to_le_bytes(), after_length(b"ab").as_slice()].concat();
        let second = [&258_u32.to_le_bytes(), after_length(b"").as_slice()].concat();
        assert_eq!(frame, [first, second].concat());
    }
}
