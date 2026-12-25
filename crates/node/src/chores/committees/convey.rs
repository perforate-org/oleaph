//! Handing keys over between two BFT shards of a namespace.
//!
//! The operators of both committees agree on a span, the shard to take it,
//! and the moment it is to have changed hands by, and each has its node
//! consent to it through the blocks of the shard it is a member of
//! ([`consent`]). Once a quorum of either did, a member of the registry's
//! committee registers it ([`record::reshape`](super::record::reshape)),
//! and both shards learn of it as they follow the registry. Then anyone who
//! may write to them carries the keys ([`carry`]), while both go on
//! serving.
//!
//! A member goes on to see that the shard is rid of the keys it gave, and
//! that its clock passes the moment of a handover no one carried, which
//! tells the registry that none will ([`keep_up`]).

use std::time::{Duration, SystemTime};

use oleaph_bft::{Conveyance, Reshaping};
use oleaph_client::{Coordinator, Signer};
use oleaph_consensus::Replicated as _;
use oleaph_crypto::SigningKey;
use oleaph_meta::NamespaceName;
use oleaph_meta::global::Between;
use oleaph_net::{Quic, Store};
use oleaph_shard::ShardId;
use oleaph_storage::group::Slot;
use oleaph_storage::{Command, Deadline, End, Hand, Span, Version};

use super::endorse::{Unendorsed, read};
use crate::charter::Committees;
use crate::{client, transacting};
use oleaph_join::Anchors;

/// A handover of keys that both shards' operators agreed on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wanted {
    /// The shard that holds the span.
    from: ShardId,
    /// The one to take it.
    to: ShardId,
    span: Span,
    by: By,
}

/// The moment a handover is to have changed hands by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum By {
    /// This one, which every other member names too.
    Until(Deadline),
    /// So long from now by the node's clock, for the first member to name
    /// it.
    Within(Duration),
}

impl By {
    /// It, as the console's `words` name it: `until <ms since 1970>` or
    /// `within <ms>`.
    fn read(words: [&str; 2]) -> Option<Self> {
        let [when, millis] = words;
        let millis = millis.parse().ok()?;
        match when {
            "until" => Some(Self::Until(Deadline::from_millis(millis))),
            "within" => Some(Self::Within(Duration::from_millis(millis))),
            _ => None,
        }
    }

    /// The moment, as of now.
    fn moment(self) -> Deadline {
        match self {
            Self::Until(moment) => moment,
            Self::Within(length) => {
                // Whole milliseconds, as the console tells the other members.
                let until = Deadline::of(SystemTime::now()).after(length);
                Deadline::from_millis(until.millis())
            }
        }
    }
}

impl Wanted {
    /// `span`, handed over from the shard `from` to `to` by `by`.
    #[must_use]
    pub const fn new((from, to): (ShardId, ShardId), span: Span, by: By) -> Self {
        Self { from, to, span, by }
    }

    /// The handover the console's `words` name: `<from> <to>
    /// <start>..[<end>]`, or `<from> <to> slots <first>..<end>` for where
    /// the keys and partitions of those slots are, and then `until <ms>` or
    /// `within <ms>`.
    #[must_use]
    pub fn read(words: &[&str]) -> Option<Self> {
        let shard = |id: &str| Some(ShardId::new(id.parse().ok()?));
        let slot = |at: &str| Some(Slot::new(at.parse().ok()?)?.start().to_vec());
        let (from, to, span, by) = match words {
            [from, to, keys, when, millis] => {
                let (start, end) = keys.split_once("..")?;
                let end = if end.is_empty() {
                    End::Unbounded
                } else {
                    End::Before(end.into())
                };
                (from, to, Span::new(start, end)?, [*when, *millis])
            }
            [from, to, "slots", slots, when, millis] => {
                let (first, end) = slots.split_once("..")?;
                let span = Span::new(slot(first)?, End::Before(slot(end)?))?;
                (from, to, span, [*when, *millis])
            }
            _ => return None,
        };
        Some(Self::new((shard(from)?, shard(to)?), span, By::read(by)?))
    }
}

/// Has this node's replicas of the shards `wanted` is between consent to
/// it, as the members they are, and returns the shards they did it for and
/// the moment it is to have changed hands by.
///
/// Each reads both shards' spans from the registry its shard follows, so
/// that every member that reads the same consents to the same. One that
/// consented already does not again.
///
/// # Errors
///
/// [`Unendorsed`]; what it consented to before stays so.
pub async fn consent(
    store: &Store,
    committees: &Committees,
    quic: &Quic,
    wanted: &Wanted,
) -> Result<(Vec<ShardId>, Deadline), Unendorsed> {
    let (from, to, until) = (wanted.from, wanted.to, wanted.by.moment());
    let client = client(store, quic);
    let mut consented = Vec::new();
    let held = [from, to].into_iter().filter_map(|id| committees.get(&id));
    for replica in held {
        let shard = replica.shard().id();
        if replica.vouchers().committee().key(replica.node()).is_none() {
            continue;
        }
        let (registry, _version) = replica
            .terms()
            .following()
            .ok_or(Unendorsed::Unfollowing(shard))?;
        let entries = read(
            committees,
            &client,
            (replica, registry),
            &Between::spans(from, to),
        )
        .await
        .ok_or(Unendorsed::Unread { shard, registry })?;
        let conveyance = Between::new(&entries, from, to)?
            .and_then(|between| between.convey(wanted.span.clone(), until))
            .ok_or(Unendorsed::Unhanded { from, to })?;
        let reshaping = Reshaping::Convey(conveyance);
        if !replica.reshapes(&reshaping) {
            replica.reshape(reshaping).await?;
            consented.push(shard);
        }
    }
    Ok((consented, until))
}

/// Why a node did not carry a handover.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Uncarried {
    /// The node keeps no replica of the shard.
    #[error("no replica of {0} here")]
    NoReplica(ShardId),
    /// The registry the shard follows holds no handover of it open, as far
    /// as the shard followed it.
    #[error("{0} is to hand over nothing")]
    Nothing(ShardId),
    /// No charter this node has leads to the namespace.
    #[error("{0} is not found")]
    Unfound(NamespaceName),
    /// The node did not start its client.
    #[error("no client here: {0}")]
    Unstarted(String),
    /// The shards did not hand it over.
    #[error("the shards did not hand it over: {0:?}")]
    Failed(oleaph_client::Error),
}

/// Carries the keys of the handover that `shard`, of the namespace
/// `name`, knows the registry holds open, as `caller`, and returns the
/// handover and the version of the giver at which it gave them.
///
/// # Errors
///
/// [`Uncarried`]. The handover may then be open still, for a while.
pub async fn carry(
    (store, committees): (&Store, &Committees),
    quic: &Quic,
    (anchors, caller): (&Anchors, &SigningKey),
    (name, shard): (&NamespaceName, ShardId),
) -> Result<(Conveyance, Version), Uncarried> {
    let replica = committees.get(&shard).ok_or(Uncarried::NoReplica(shard))?;
    let terms = replica.terms();
    let conveyance = terms.giving(shard).ok_or(Uncarried::Nothing(shard))?;
    let client = transacting(store, quic, anchors)
        .map_err(|error| Uncarried::Unstarted(error.to_string()))?
        .signing(Signer::key(caller.clone()));
    let namespace = client
        .learn_named(name)
        .await
        .ok_or_else(|| Uncarried::Unfound(name.clone()))?;
    let carried = Coordinator::new(&client).convey(namespace, conveyance);
    let at = carried.await.map_err(Uncarried::Failed)?;
    Ok((conveyance.clone(), at))
}

/// Has this node's replica of `shard` remove some of what a handover left,
/// and see that the shard's clock passes the moment of an open one.
///
/// A shard no one writes to would not tell that the moment passed. It does
/// nothing unless the node is a member of the shard's committee.
pub async fn keep_up(committees: &Committees, shard: ShardId) {
    let Some(replica) = committees.get(&shard) else {
        return;
    };
    if replica.vouchers().committee().key(replica.node()).is_none() {
        return;
    }
    let now = Deadline::of(SystemTime::now());
    let terms = replica.terms();
    let late = terms
        .giving(shard)
        .is_some_and(|open| open.until().has_passed(now));
    let littered = replica.read(|state| state.kv().moving().is_littered());
    let littered = matches!(littered.await, Ok(Ok(true)));
    let due = [
        late.then_some(Command::Tick),
        littered.then_some(Command::Hand(Hand::Sweep)),
    ];
    for command in due.into_iter().flatten() {
        // One that did not apply is made again on the next round.
        if let Ok(encoded) = command.encode() {
            drop(replica.issue(encoded.payload().to_vec()).await);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use oleaph_shard::ShardId;
    use oleaph_storage::group::Slot;
    use oleaph_storage::{Deadline, End, Span};

    use super::{By, Wanted};

    #[test]
    fn a_handover_is_wanted_of_a_span_of_keys_or_slots() {
        let read = |line: &str| Wanted::read(&line.split(' ').collect::<Vec<_>>());
        let wanted = |start: &[u8], end| {
            let span = Span::new(start.to_vec(), end).unwrap();
            let shards = (ShardId::new(40), ShardId::new(91));
            Some(Wanted::new(
                shards,
                span,
                By::Until(Deadline::from_millis(7)),
            ))
        };
        let slot = |at| Slot::new(at).unwrap().start().to_vec();
        for (line, expected) in [
            (
                "40 91 a..m until 7",
                wanted(b"a", End::Before(b"m".to_vec())),
            ),
            ("40 91 a.. until 7", wanted(b"a", End::Unbounded)),
            (
                "40 91 slots 2..5 until 7",
                wanted(&slot(2), End::Before(slot(5))),
            ),
            ("40 91 m..a until 7", None),
            ("40 91 slots 5..2 until 7", None),
            ("40 91 slots 2.. until 7", None),
            ("40 91 a until 7", None),
            ("40 91 a..m until soon", None),
            ("40 a..m until 7", None),
            ("s40 91 a..m until 7", None),
        ] {
            assert_eq!(read(line), expected, "{line}");
        }
        let within = read("40 91 a.. within 7").unwrap();
        assert_eq!(within.by, By::Within(Duration::from_millis(7)));
        assert_eq!(read("40 91 a.. by 7"), None);
    }
}
