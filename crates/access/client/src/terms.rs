//! A Byzantine fault tolerant shard's terms for what a client asks and
//! is told: the claim whose proof answers a call, and what a client is
//! told of an ingress, as a member knows it.

use oleaph_bft::{Claim, IngressId, Lookup, Receipt, Settled, Time};
use oleaph_shard::Applied;
use oleaph_storage::{End, Span};

use crate::remote::{Call, Sought, Status};

/// Whether a member that proves the answer to `call` waits with it until there
/// is one.
pub(crate) const fn is_waited_for(call: &Call) -> bool {
    matches!(call, Call::Txn(..) | Call::Deliver(..))
}

/// The claim whose proof answers `call`, if one does.
pub(crate) fn claim(call: &Call) -> Option<Claim> {
    Some(match call {
        Call::Begin => Claim::State,
        Call::Get { key, at } => Claim::KeysAt(one(key)?.into(), *at),
        Call::Scan { window, at } => Claim::KeysAt(window.clone(), *at),
        Call::Status { ingress, expiry } => {
            Claim::Receipt(IngressId::new(*ingress), Time::new(*expiry))
        }
        Call::Txn(id, _) => Claim::Txn(*id),
        Call::Deliver(ids, _) => Claim::Taken(ids.clone()),
        Call::Mails(Sought::Shard(daemon, after)) => Claim::Mails(daemon.clone(), *after),
        Call::Mails(sought @ Sought::Area(..)) => Claim::Keys(sought.window()?),
        Call::LatestGraph(read) => Claim::Graph(*read),
        Call::Latest(keys, _) => Claim::Newest(keys.iter().cloned().collect()),
        Call::Stored(key) => Claim::Newest([key.clone()].into()),
        Call::LatestRange(_)
        | Call::LatestRanking(_)
        | Call::LatestIndexing(_)
        | Call::LatestSlice(..)
        | Call::AsOf(_)
        | Call::Moving(_)
        | Call::History(_)
        | Call::Fate(_)
        | Call::Locked(_)
        | Call::Search(_)
        | Call::Words(_)
        | Call::Route(_)
        | Call::Procedures
        | Call::Query(_)
        | Call::Face(_)
        | Call::Editions(_)
        | Call::Rollout(_)
        | Call::Live(_)
        | Call::Readiness(_)
        | Call::Parting(_)
        | Call::Publish(_)
        | Call::Hearing(_)
        | Call::Within(..)
        | Call::Run(_)
        | Call::Rehearse(_)
        | Call::Share(_)
        | Call::Hold(_)
        | Call::Await { .. }
        | Call::Watch { .. }
        | Call::Propose(_)
        | Call::Grounded(..)
        | Call::Submit(_)
        | Call::Certified(_)
        | Call::Listed(..)
        | Call::Successions(_)
        | Call::Reshaped
        | Call::Parcel { .. }
        | Call::Digests(_)
        | Call::Accept { .. }
        | Call::Witness { .. } => return None,
    })
}

/// The span of `key` alone.
pub(crate) fn one(key: &[u8]) -> Option<Span> {
    Span::new(key, End::Before([key, &[0]].concat()))
}

/// What a client is told of an ingress that a replica knows as `lookup`.
pub(crate) fn status(lookup: Lookup) -> Status {
    match lookup {
        Lookup::Settled(receipt) => receipted(receipt),
        Lookup::Pending => Status::Pending,
        Lookup::Expired => Status::Expired,
        Lookup::Forgotten | _ => Status::Forgotten,
    }
}

/// What a client is told of an ingress whose receipt is `receipt`.
fn receipted(receipt: Receipt) -> Status {
    match receipt {
        Receipt::Data(outcome) => Status::Applied(outcome),
        Receipt::Misrouted(shard) => Status::Misrouted(shard),
        Receipt::Forbidden => Status::Forbidden,
        Receipt::Imported => Status::Imported,
        Receipt::Drafted(part) => Status::Drafted(part),
        Receipt::Unimported(unimported) => Status::Unimported(unimported),
        Receipt::Unapplied | _ => Status::Unapplied,
    }
}

/// What a client is told of an ingress it handed in, which `settled` as
/// the block that held it decided.
pub(crate) fn told(settled: Settled) -> Status {
    match settled {
        Settled::Applied(Applied::Data(outcome)) => Status::Applied(outcome),
        Settled::Applied(Applied::Misrouted(shard)) => Status::Misrouted(shard),
        Settled::Disallowed(why) => Status::Applied(why.outcome()),
        Settled::Repeated(receipt) => receipted(receipt),
        Settled::Forbidden(_) => Status::Forbidden,
        Settled::Ungrounded(_) => Status::Ungrounded,
        Settled::Imported(_) | Settled::Asked(_) => Status::Imported,
        Settled::Drafted(_, part) => Status::Drafted(part),
        Settled::Unimported(unimported) => Status::Unimported(unimported),
        // A call that awaits answers is not done: what it comes to is known once
        // it is. And nothing is settled by a block that was made by a clock that
        // was behind, as after most members were cut off: another that holds the
        // same may apply it yet, until it expires.
        Settled::Awaiting | Settled::Untimely => Status::Pending,
        Settled::Applied(_)
        | Settled::Garbled
        | Settled::Exhausted
        | Settled::Change(_)
        | Settled::Endorsed
        | Settled::Answered
        | Settled::Carried
        | Settled::Ticked
        | Settled::Refused(_)
        | Settled::Forged(_)
        | _ => Status::Unapplied,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use oleaph_bft::{
        Claim, Disallowed, ImportId, IngressId, Lookup, Receipt, Settled, Time, Ungrounded,
        Unimported,
    };
    use oleaph_codec::Order;
    use oleaph_crypto::{Algorithm, Principal, SigningKey};
    use oleaph_shard::{Applied, Shard};
    use oleaph_storage::{
        Abort, Barred, Command, End, Limit, MessageId, Outcome, PartDigest, Quota, Span, TxnId,
        Version, Window, WriteBatch,
    };

    use super::{claim, is_waited_for, one, status, told};
    use crate::remote::{Call, Progress, Status};

    fn key(seed: u8) -> SigningKey {
        SigningKey::from_seed(Algorithm::Ed25519, [seed; 32])
    }

    #[test]
    fn each_read_is_proved_by_its_own_claim() {
        let at = Version::new(1);
        assert_eq!(claim(&Call::Begin), Some(Claim::State), "begin");
        let key = b"a".to_vec();
        assert_eq!(
            claim(&Call::Get { at, key }),
            Some(Claim::KeysAt(one(b"a").unwrap().into(), at)),
            "get"
        );
        let span = Span::new("b", End::Unbounded).unwrap();
        let window = Window::new(span, Order::Descending, Limit::entries(3));
        assert_eq!(
            claim(&Call::Scan {
                at,
                window: window.clone()
            }),
            Some(Claim::KeysAt(window, at)),
            "scan"
        );
        let ingress = [7; 32];
        assert_eq!(
            claim(&Call::Status { ingress, expiry: 9 }),
            Some(Claim::Receipt(IngressId::new(ingress), Time::new(9))),
            "status"
        );
        let id = TxnId::new(5);
        assert_eq!(
            claim(&Call::Txn(id, Progress::Prepared)),
            Some(Claim::Txn(id)),
            "txn"
        );
        let messages = BTreeSet::from([6, 7].map(|byte| MessageId::new([byte; 20])));
        assert_eq!(
            claim(&Call::Deliver(messages.clone(), Vec::new())),
            Some(Claim::Taken(messages)),
            "message"
        );
        let write = Call::Propose(Command::Kv(WriteBatch::new()));
        for call in [
            write,
            Call::Submit(Vec::new()),
            Call::Grounded(Box::new(Command::Kv(WriteBatch::new())), vec![Vec::new()]),
            Call::Certified(Box::new(Call::Begin)),
        ] {
            assert_eq!(claim(&call), None, "{call:?}");
        }
        let one = one(b"a").unwrap();
        assert!(one.contains(b"a") && !one.contains(b"a\0"), "the key alone");
    }

    #[test]
    fn only_what_another_shard_did_is_waited_for() {
        let txn = Call::Txn(TxnId::new(5), Progress::Prepared);
        for call in [txn, Call::Deliver(BTreeSet::new(), Vec::new())] {
            assert!(is_waited_for(&call), "{call:?}");
        }
        for call in [Call::Begin, Call::Latest(Vec::new(), Quota::MOST)] {
            assert!(!is_waited_for(&call), "{call:?}");
        }
    }

    #[test]
    fn a_client_is_told_what_became_of_its_ingress() {
        let committed = Outcome::Committed(Version::new(3));
        let shard = Shard::first();
        let sender = Principal::of(&key(1).verifying_key());
        for (settled, expected) in [
            (
                Settled::Applied(Applied::Data(committed.clone())),
                Status::Applied(committed.clone()),
            ),
            (
                Settled::Applied(Applied::Misrouted(shard.clone())),
                Status::Misrouted(shard.clone()),
            ),
            (Settled::Applied(Applied::Locked), Status::Unapplied),
            (
                Settled::Repeated(Receipt::Data(committed.clone())),
                Status::Applied(committed.clone()),
            ),
            (Settled::Forbidden(sender), Status::Forbidden),
            (
                Settled::Ungrounded(Ungrounded::Undecided),
                Status::Ungrounded,
            ),
            (Settled::Untimely, Status::Pending),
            (Settled::Awaiting, Status::Pending),
            (Settled::Garbled, Status::Unapplied),
            (
                Settled::Disallowed(Disallowed::new("not by these rules")),
                Status::Applied(Outcome::Aborted(Abort::Barred(Barred::Unallowed))),
            ),
            (Settled::Imported(ImportId::new(4)), Status::Imported),
            (Settled::Asked(b"k".to_vec()), Status::Imported),
            (
                Settled::Drafted(ImportId::new(4), PartDigest::new([4; 32])),
                Status::Drafted(PartDigest::new([4; 32])),
            ),
            (
                Settled::Unimported(Unimported::Unfed),
                Status::Unimported(Unimported::Unfed),
            ),
        ] {
            assert_eq!(told(settled.clone()), expected, "{settled:?}");
        }
        for (lookup, expected) in [
            (
                Lookup::Settled(Receipt::Misrouted(shard.clone())),
                Status::Misrouted(shard),
            ),
            (Lookup::Settled(Receipt::Forbidden), Status::Forbidden),
            (Lookup::Settled(Receipt::Unapplied), Status::Unapplied),
            (
                Lookup::Settled(Receipt::Data(committed.clone())),
                Status::Applied(committed),
            ),
            (Lookup::Settled(Receipt::Imported), Status::Imported),
            (
                Lookup::Settled(Receipt::Drafted(PartDigest::new([5; 32]))),
                Status::Drafted(PartDigest::new([5; 32])),
            ),
            (
                Lookup::Settled(Receipt::Unimported(Unimported::Missing(2))),
                Status::Unimported(Unimported::Missing(2)),
            ),
            (Lookup::Pending, Status::Pending),
            (Lookup::Expired, Status::Expired),
            (Lookup::Forgotten, Status::Forgotten),
        ] {
            assert_eq!(status(lookup.clone()), expected, "{lookup:?}");
        }
    }
}
