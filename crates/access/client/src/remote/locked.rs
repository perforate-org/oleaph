//! The keys that transactions across shards prepared on a shard are to
//! change, as [`Call::Locked`](crate::remote::Call::Locked) asks for: a hint
//! for who is about to change them too, of one replica, that proves nothing.
//!
//! ```text
//! locked call  = u32(count) span*
//! locked reply = u32(count) (bytes(key) lock)*
//! ```

use std::io;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::Replicated;
use oleaph_storage::{Lock, Span};

use super::{BESIDE, FATE, LOCKED, LOCKS, Reply, failed, put_count, put_tagged};

/// The most keys one answer names: of a hint, the rest does no harm to miss.
const MOST_KEYS: usize = 1 << 10;

/// Appends the call about `spans`, tagged.
pub(super) fn put_spans(out: &mut Vec<u8>, spans: &[Span]) -> io::Result<()> {
    out.push(LOCKED);
    put_count(out, spans.len())?;
    spans.iter().try_for_each(|span| span.encode(out))
}

/// Reads what [`put_spans`] wrote past its tag.
pub(super) fn read_spans(reader: &mut Reader<'_>) -> Result<Vec<Span>, DecodeError> {
    (0..reader.read::<u32>()?)
        .map(|_| Span::decode(reader))
        .collect()
}

/// Appends the reply that names `locked`, tagged.
pub(super) fn put_locked(out: &mut Vec<u8>, locked: &[(Vec<u8>, Lock)]) -> io::Result<()> {
    out.push(LOCKS);
    put_count(out, locked.len())?;
    locked.iter().try_for_each(|(key, lock)| {
        put_bytes(out, key)?;
        lock.encode(out)
    })
}

/// Reads what [`put_locked`] wrote past its tag.
pub(super) fn read_locked(reader: &mut Reader<'_>) -> Result<Vec<(Vec<u8>, Lock)>, DecodeError> {
    (0..reader.read::<u32>()?)
        .map(|_| Ok((reader.bytes()?.to_vec(), Lock::decode(reader)?)))
        .collect()
}

/// Appends [`Call::Fate`](super::Call::Fate) of `lock`.
pub(super) fn put_lock(out: &mut Vec<u8>, lock: &Lock) -> io::Result<()> {
    out.push(FATE);
    lock.encode(out)
}

/// Appends the reply that `found`, a reply as it encodes, came with `locks`,
/// tagged.
pub(super) fn put_beside(out: &mut Vec<u8>, found: &[u8], locks: &[Lock]) -> io::Result<()> {
    put_tagged(out, BESIDE, found)?;
    put_count(out, locks.len())?;
    locks.iter().try_for_each(|lock| lock.encode(out))
}

/// Reads what [`put_beside`] wrote past its tag. What was found is never
/// another such reply, so that no bytes nest without end.
pub(super) fn read_beside<'r>(
    reader: &mut Reader<'r>,
) -> Result<(&'r [u8], Vec<Lock>), DecodeError> {
    let found = reader.bytes()?;
    if found.first() == Some(&BESIDE) {
        return Err(DecodeError::Invalid);
    }
    let locks = (0..reader.read::<u32>()?).map(|_| Lock::decode(reader));
    Ok((found, locks.collect::<Result<_, _>>()?))
}

/// The answer of `replica` about the keys in `spans`.
pub(super) async fn answer(replica: &impl Replicated, spans: &[Span]) -> Reply {
    let told = replica
        .read(|state| {
            let kv = state.kv();
            let locked = spans.iter().flat_map(|span| kv.locked(span));
            Reply::Locked(locked.take(MOST_KEYS).collect())
        })
        .await;
    told.unwrap_or_else(failed)
}

#[cfg(test)]
mod tests {
    use futures_util::FutureExt as _;
    use oleaph_consensus::Route;
    use oleaph_shard::{Shard, ShardId, SpaceId};
    use oleaph_storage::{
        Command, Deadline, Draft, End, Lock, Prepare, Primary, Span, TxnId, Version,
    };

    use super::{Reply, answer};
    use crate::remote::tests::Fake;

    /// A hint names a bounded number of keys, however many are locked.
    #[test]
    fn a_replica_hints_at_some_of_the_locked_keys() {
        let shard = Shard::whole(SpaceId::DEFAULT, ShardId::FIRST);
        let replica = Fake::of(shard, Route::Here);
        let mut draft = Draft::new(Version::ZERO);
        for key in 0..1_030 {
            draft.put(format!("{key:04}"), "new");
        }
        let part = draft.into_part(SpaceId::DEFAULT);
        let primary = Primary::new(SpaceId::DEFAULT, "0000");
        let (id, deadline) = (TxnId::new(7), Deadline::from_millis(1_000));
        let prepare = Prepare::alone(id, primary.clone(), deadline, part).unwrap();
        let _prepared = replica.apply(Command::Prepare(prepare));
        let named = |start: &str, end: End| {
            let spans = [Span::new(start, end).unwrap()];
            match answer(&replica, &spans).now_or_never() {
                Some(Reply::Locked(named)) => named,
                other => panic!("not named: {other:?}"),
            }
        };
        let lock = Lock::new(id, primary, deadline);
        let two = ["0007", "0008"].map(|key| (key.into(), lock.clone()));
        assert_eq!(named("0007", End::Before("0009".into())), two);
        assert_eq!(named("", End::Unbounded).len(), 1_024);
    }
}
