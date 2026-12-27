//! How a client runs a round of a flush: it writes a span of a crash fault
//! tolerant namespace's keys into another crash fault tolerant namespace,
//! a parcel at a time.
//!
//! The client reads the span a parcel at a time, cut by
//! [`Cut::DEFAULT`](oleaph_storage::Cut::DEFAULT) as an import cuts it,
//! each shard of it at the version its leader applied last when the round
//! reached it. A flush that keeps its keys where they are skips a parcel
//! it wrote in the round before, as the progress the meta shard records
//! says: one that starts and ends where it did and has the same digest.
//! Every other parcel it writes as one transaction across shards: each
//! key of the parcel put into the other namespace, and, as the flow says,
//!
//! - for a flush that carries deletes, every other key the other
//!   namespace holds between the parcel before and this one's last key
//!   deleted there, and so every key it holds after the last parcel;
//! - for a flush that evicts its keys, each deleted where it came from:
//!   the transaction then reads the parcel's keys again, and puts and
//!   deletes them as it read them, so a key written since aborts it.
//!
//! The transaction reads no key the parcel holds with a deadline: a part
//! that held one alive could see it expire before the transaction is
//! decided, and is not prepared. It puts such a key as the parcel holds
//! it, deadline and all, and a flush that evicts leaves it where it came
//! from, to expire there.
//!
//! A parcel whose transaction aborted is written again in the next round.
//! The round comes to the marks of the parcels it wrote or skipped, which
//! the meta shard records as the round after the one it read, with
//! [`note`](oleaph_meta::note).

use oleaph_meta::{After, Deletes, Flushing, Mark, Note, Pick};
use oleaph_shard::{NamespaceId, ShardId};
use oleaph_storage::{Abort, End, KeyValue, Lifetime, Parcel, Span, Version};

use crate::across::telling::caught_up_on;
use crate::across::{Across, Coordinator, Transacted};
use crate::remote::{Call, Reply};
use crate::shards::{Error, Shards};

/// The most parcels a round reads: what bounds it even if a shard never
/// stopped answering with more.
const MOST_PARCELS: usize = 1 << 20;

/// What a round of a flush came to: the progress to record, and how many
/// parcels it wrote, skipped as unchanged, and left for the next round.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Round {
    note: Note,
    written: u32,
    unchanged: u32,
    aborted: u32,
}

impl Round {
    /// The progress to record.
    #[must_use]
    pub const fn note(&self) -> &Note {
        &self.note
    }

    /// How many parcels it wrote.
    #[must_use]
    pub const fn written(&self) -> u32 {
        self.written
    }

    /// How many parcels it skipped, as the round before wrote them.
    #[must_use]
    pub const fn unchanged(&self) -> u32 {
        self.unchanged
    }

    /// How many parcels it did not write, as a transaction aborted: the
    /// next round writes them.
    #[must_use]
    pub const fn aborted(&self) -> u32 {
        self.aborted
    }
}

/// Why a round of a flush stopped. What it wrote before stays written.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unflushed {
    /// The client knows no shard of the namespace, or none that holds a
    /// key of the span.
    #[error("no shard of {0} is known")]
    Unmapped(NamespaceId),
    /// No leader of a shard answered in time.
    #[error("no leader answered")]
    Unanswered,
    /// A shard the span is read from could not read it, for the reason
    /// given.
    #[error("a parcel could not be read: {0}")]
    Unread(Abort),
    /// A step of a transaction failed.
    #[error(transparent)]
    Step(#[from] Error),
    /// A transaction may or may not have written its parcel.
    #[error("a parcel may or may not be written")]
    Undecided,
}

/// Runs a round of `flushing`, which reads the namespace `from` and writes
/// into the namespace `into`, on `shards`.
///
/// # Errors
///
/// [`Unflushed`]: the parcels before it are written, and the round is not
/// to be recorded.
pub async fn flush<S: Shards>(
    shards: &S,
    (from, into): (NamespaceId, NamespaceId),
    flushing: &Flushing,
) -> Result<Round, Unflushed> {
    let (_, span) = flushing.source();
    let flow = flushing.flow();
    let mut round = Tally::default();
    let mut source = Source::new(span);
    // The last key of the parcel before.
    let mut before: Option<Vec<u8>> = None;
    for _ in 0..MOST_PARCELS {
        let Some(parcel) = source.next(shards, from).await? else {
            break;
        };
        let digest = parcel.digest().ok();
        let unchanged = flow.leaves() != After::Evict
            && flow.pick() == Pick::Changed
            && digest.as_ref().is_some_and(|digest| {
                flushing
                    .flushed()
                    .holds(before.as_deref(), parcel.last(), digest)
            });
        let wrote = if unchanged {
            round.unchanged = round.unchanged.saturating_add(1);
            Wrote::Written
        } else {
            let keys = interval(span, before.as_deref(), Some(parcel.last()));
            write(
                shards,
                (from, into),
                (flow.leaves(), keys.as_ref()),
                &parcel,
            )
            .await?
        };
        match (wrote, digest) {
            (Wrote::Aborted, _) => round.aborted = round.aborted.saturating_add(1),
            (Wrote::Written, digest) => {
                round.written = round.written.saturating_add(u32::from(!unchanged));
                if let Some(digest) = digest {
                    round.marks.push(Mark::new(parcel.last().to_vec(), digest));
                }
            }
        }
        before = Some(parcel.last().to_vec());
    }
    if flow.leaves() == After::Keep(Deletes::Carry)
        && let Some(rest) = interval(span, before.as_deref(), None)
    {
        clear(shards, into, &rest).await?;
    }
    Ok(Round {
        note: flushing.noting(round.marks),
        written: round.written,
        unchanged: round.unchanged,
        aborted: round.aborted,
    })
}

/// What a round counted so far, and the marks of the parcels it wrote or
/// skipped.
#[derive(Debug, Default)]
struct Tally {
    marks: Vec<Mark>,
    written: u32,
    unchanged: u32,
    aborted: u32,
}

/// The parcels of a span, read a shard at a time, each at the version its
/// leader applied last when the round reached it.
#[derive(Debug)]
struct Source<'a> {
    span: &'a Span,
    /// Where the rest of the span starts; `None`, or a key past its end,
    /// once it is all read.
    next: Option<Vec<u8>>,
    /// The shard being read, at its version, and where its keys end.
    shard: Option<(ShardId, Version, End)>,
}

impl<'a> Source<'a> {
    fn new(span: &'a Span) -> Self {
        Self {
            span,
            next: Some(span.start().to_vec()),
            shard: None,
        }
    }

    /// The next parcel of the span, of `namespace` on `shards`, or `None`
    /// when no key is left.
    async fn next<S: Shards>(
        &mut self,
        shards: &S,
        namespace: NamespaceId,
    ) -> Result<Option<Parcel>, Unflushed> {
        // A shard after each one with no key left, at most as many as
        // the parcels bound.
        for _ in 0..MOST_PARCELS {
            let Some(start) = self
                .next
                .clone()
                .filter(|start| self.span.end().is_after(start))
            else {
                return Ok(None);
            };
            let (shard, at, held) = match &self.shard {
                Some(reading) => reading.clone(),
                None => self.begin(shards, namespace, &start).await?,
            };
            let parcel = match Span::new(start, narrower(&held, self.span.end())) {
                Some(span) => match shards.call(shard, Call::Parcel { at, span }).await {
                    Some(Reply::Parcel(parcel)) => parcel,
                    Some(Reply::Refused(abort)) => return Err(Unflushed::Unread(abort)),
                    Some(other) => return Err(Error::of(other).into()),
                    None => return Err(Unflushed::Unanswered),
                },
                None => None,
            };
            if let Some(parcel) = parcel {
                self.next = Some(successor(parcel.last()));
                return Ok(Some(parcel));
            }
            // The shard holds no more of the span: on to the next.
            self.shard = None;
            self.next = match held {
                End::Before(next) => Some(next),
                End::Unbounded | _ => None,
            };
        }
        Ok(None)
    }

    /// Starts to read the shard of `namespace` that holds `key`: it, the
    /// version its leader applied last, and where its keys end.
    async fn begin<S: Shards>(
        &mut self,
        shards: &S,
        namespace: NamespaceId,
        key: &[u8],
    ) -> Result<(ShardId, Version, End), Unflushed> {
        let shard = shards
            .locate(namespace, key)
            .ok_or(Unflushed::Unmapped(namespace))?;
        // The version read tells of all this client committed here.
        caught_up_on(shards, shard, |_| true).await;
        let reading = match shards.call(shard, Call::Begin).await {
            Some(Reply::Begun { shard, at }) => match shard
                .keys()
                .head(&Span::new(key, End::Unbounded).unwrap_or(Span::FULL))
            {
                Some((held, _)) => (shard.id(), at, held.end().clone()),
                None => return Err(Error::Misrouted(Box::new(shard)).into()),
            },
            Some(other) => return Err(Error::of(other).into()),
            None => return Err(Unflushed::Unanswered),
        };
        self.shard = Some(reading.clone());
        Ok(reading)
    }
}

/// How a parcel's transaction came out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wrote {
    /// It wrote the parcel.
    Written,
    /// It wrote nothing: a key it read changed, or a lock was in the way.
    Aborted,
}

/// Writes `parcel`, whose keys lie in `keys`, from the namespace `from`
/// into the one `into` on `shards`, doing with them as `after` says.
async fn write<S: Shards>(
    shards: &S,
    (from, into): (NamespaceId, NamespaceId),
    (after, keys): (After, Option<&Span>),
    parcel: &Parcel,
) -> Result<Wrote, Unflushed> {
    let Some(keys) = keys else {
        return Ok(Wrote::Written);
    };
    let mut txn = Coordinator::new(shards).begin(into);
    // The transaction reads no key the parcel holds with a deadline: a
    // part that read one alive could see it expire before it is decided,
    // so it would not be prepared (`Abort::Expiring`). Such a key is put
    // as the parcel holds it, and an evicting flush leaves it where it is
    // to expire there.
    let expiring: Vec<&[u8]> = parcel
        .entries()
        .filter(|(_, stored)| stored.lifetime() != Lifetime::Lasting)
        .map(|(key, _)| key)
        .collect();
    let pieces = gaps(keys, &expiring);
    let entries: Vec<(KeyValue, Lifetime)> = match after {
        After::Evict => scan(&mut txn, from, &pieces)
            .await?
            .into_iter()
            .map(|entry| (entry, Lifetime::Lasting))
            .collect(),
        After::Keep(_) | _ => parcel
            .entries()
            .map(|(key, stored)| ((key.to_vec(), stored.value().to_vec()), stored.lifetime()))
            .collect(),
    };
    if after == After::Keep(Deletes::Carry) {
        for (key, _) in scan(&mut txn, into, &pieces).await? {
            if entries
                .binary_search_by(|((at, _), _)| at.cmp(&key))
                .is_err()
            {
                txn.delete_in(into, &key).await?;
            }
        }
    }
    for ((key, value), lifetime) in entries {
        txn.put_in_for(into, &key, value, lifetime).await?;
        if after == After::Evict {
            txn.delete_in(from, &key).await?;
        }
    }
    decided(txn.try_commit().await?)
}

/// The keys of `pieces` of `namespace` and their values, read by `txn`.
async fn scan<S: Shards>(
    txn: &mut Across<'_, S>,
    namespace: NamespaceId,
    pieces: &[Span],
) -> Result<Vec<KeyValue>, Unflushed> {
    let mut entries = Vec::new();
    for piece in pieces {
        entries.extend(txn.scan_in(namespace, piece).await?);
    }
    Ok(entries)
}

/// The pieces of `keys` between the keys of `around`, which are in key
/// order: every key of `keys` but those.
fn gaps(keys: &Span, around: &[&[u8]]) -> Vec<Span> {
    let mut pieces = Vec::new();
    let mut start = keys.start().to_vec();
    for key in around {
        pieces.extend(Span::new(
            start,
            narrower(&End::Before(key.to_vec()), keys.end()),
        ));
        start = successor(key);
    }
    pieces.extend(Span::new(start, keys.end().clone()));
    pieces
}

/// Deletes every key of `keys` the namespace `into` holds, on `shards`.
async fn clear<S: Shards>(shards: &S, into: NamespaceId, keys: &Span) -> Result<(), Unflushed> {
    let mut txn = Coordinator::new(shards).begin(into);
    for (key, _) in txn.scan_in(into, keys).await? {
        txn.delete_in(into, &key).await?;
    }
    // Keys written there since are someone else's: they stay.
    decided(txn.try_commit().await?).map(drop)
}

/// How a parcel's transaction that came out as `transacted` went.
const fn decided(transacted: Transacted) -> Result<Wrote, Unflushed> {
    match transacted {
        Transacted::Committed(_) => Ok(Wrote::Written),
        Transacted::Aborted => Ok(Wrote::Aborted),
        Transacted::Barred(why) => Err(Unflushed::Step(Error::Refused(Abort::Barred(why)))),
        Transacted::Rejected | Transacted::Unknown => Err(Unflushed::Undecided),
    }
}

/// The keys of `span` after `before`, if any, up to `last`, if any, and
/// to the span's end otherwise; `None` when that holds no key.
fn interval(span: &Span, before: Option<&[u8]>, last: Option<&[u8]>) -> Option<Span> {
    let start = before.map_or_else(|| span.start().to_vec(), successor);
    let end = last.map_or_else(
        || span.end().clone(),
        |last| narrower(&End::Before(successor(last)), span.end()),
    );
    Span::new(start, end)
}

/// The nearer of two ends.
fn narrower(one: &End, other: &End) -> End {
    match (one, other) {
        (End::Before(one), End::Before(other)) => End::Before(one.min(other).clone()),
        (End::Before(end), End::Unbounded | _) | (End::Unbounded | _, End::Before(end)) => {
            End::Before(end.clone())
        }
        (End::Unbounded | _, End::Unbounded | _) => End::Unbounded,
    }
}

/// The first key after `key`.
fn successor(key: &[u8]) -> Vec<u8> {
    [key, &[0]].concat()
}

#[cfg(test)]
mod tests {
    use oleaph_storage::{End, Span};

    use oleaph_meta::{Flow, Flushed, Flushing, NamespaceName};

    use super::{Round, gaps, interval, narrower, successor};

    fn span(start: &str, end: Option<&str>) -> Span {
        let end = end.map_or(End::Unbounded, |end| End::Before(end.as_bytes().to_vec()));
        Span::new(start, end).unwrap()
    }

    #[test]
    fn a_round_tells_what_it_counted() {
        let flushing = Flushing::new(
            0,
            (NamespaceName::default_name(), span("a", None)),
            Flow::new(NamespaceName::default_name()),
            Flushed::default(),
        );
        let round = Round {
            note: flushing.noting(Vec::new()),
            written: 3,
            unchanged: 2,
            aborted: 1,
        };
        assert_eq!(
            (round.written(), round.unchanged(), round.aborted()),
            (3, 2, 1),
            "each count"
        );
    }

    #[test]
    fn a_parcel_owns_the_keys_after_the_one_before_up_to_its_last() {
        let keys = span("b", Some("m"));
        assert_eq!(
            interval(&keys, None, Some(b"d")),
            Some(span("b", Some("d\0"))),
            "the first, from the span's start"
        );
        assert_eq!(
            interval(&keys, Some(b"d"), Some(b"f")),
            Some(span("d\0", Some("f\0"))),
            "after the one before"
        );
        assert_eq!(
            interval(&keys, Some(b"f"), None),
            Some(span("f\0", Some("m"))),
            "the rest, to the span's end"
        );
        assert_eq!(interval(&keys, Some(b"m"), None), None, "none left");
        assert_eq!(
            interval(&span("b", None), Some(b"z"), None),
            Some(span("z\0", None)),
            "to no end"
        );
        assert_eq!(successor(b"a"), b"a\0", "the next key");
        let around: [&[u8]; 2] = [b"c", b"e"];
        assert_eq!(
            gaps(&keys, &around),
            vec![
                span("b", Some("c")),
                span("c\0", Some("e")),
                span("e\0", Some("m"))
            ],
            "the keys between"
        );
        let edges: [&[u8]; 2] = [b"b", b"l"];
        assert_eq!(
            gaps(&span("b", Some("l\0")), &edges),
            vec![span("b\0", Some("l"))],
            "none before the first or after the last"
        );
        assert_eq!(gaps(&keys, &[]), vec![keys.clone()], "the whole");
        let before = |end: &str| End::Before(end.as_bytes().to_vec());
        assert_eq!(narrower(&before("c"), &before("b")), before("b"), "nearer");
        assert_eq!(
            narrower(&End::Unbounded, &before("b")),
            before("b"),
            "bounded"
        );
        assert_eq!(
            narrower(&before("c"), &End::Unbounded),
            before("c"),
            "bounded"
        );
        assert_eq!(
            narrower(&End::Unbounded, &End::Unbounded),
            End::Unbounded,
            "neither"
        );
    }
}
