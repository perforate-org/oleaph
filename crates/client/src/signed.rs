//! Writes a client signs itself, for a Byzantine fault tolerant shard: a
//! replica cannot change them, nor write in the client's name.
//!
//! The client makes the ingress, signs it, and hands it to the committee.
//! It knows the ingress's id, so it asks the committee what became of that
//! ingress and believes what enough members say alike, as it does a read.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use oleaph_bft::{
    DRIFT, Host, Ingress, IngressId, LIFETIME, Lookup, Nonce, Order, Receipt, Replica, Settled,
    SignedIngress, Time,
};
use oleaph_crypto::{Chain, SigningKey};
use oleaph_shard::{Applied, Shard};
use oleaph_storage::{Command, Deadline};

use crate::remote::{Call, Reply, Status, answer};

/// How long a client waits before it asks again what became of a write.
pub(crate) const STATUS_PAUSE: Duration = Duration::from_millis(250);

/// How many times a client asks what became of a write before it gives
/// up: until the write's ingress expired on every member's clock, when an
/// honest member can only say it applied or expired.
pub(crate) const STATUS_POLLS: u128 = match LIFETIME
    .saturating_add(DRIFT)
    .as_millis()
    .checked_div(STATUS_PAUSE.as_millis())
{
    Some(polls) => polls,
    None => 0,
};

/// Who a client writes as: a key that speaks for its sender, directly or
/// through a chain of delegations, as Internet Identity's are.
#[derive(Debug, Clone)]
pub struct Signer {
    chain: Chain,
    session: SigningKey,
    nonces: Nonces,
}

/// Where a signer's nonces come from.
#[derive(Debug, Clone)]
enum Nonces {
    /// [`Nonce::fresh`]: unlike any other process's.
    Fresh,
    /// `origin`, then how many came before: the same in every run.
    Counted { origin: u64, count: Arc<AtomicU64> },
}

impl Nonces {
    fn next(&self) -> Nonce {
        match self {
            Self::Fresh => Nonce::fresh(),
            Self::Counted { origin, count } => {
                let mut bytes = [0; 16];
                let (high, low) = bytes.split_at_mut(8);
                high.copy_from_slice(&origin.to_le_bytes());
                low.copy_from_slice(&count.fetch_add(1, Ordering::Relaxed).to_le_bytes());
                Nonce::new(bytes)
            }
        }
    }
}

impl Signer {
    /// Writes as `key`'s own principal.
    #[must_use]
    pub fn key(key: SigningKey) -> Self {
        Self {
            chain: Chain::direct(key.verifying_key()),
            session: key,
            nonces: Nonces::Fresh,
        }
    }

    /// Writes as the principal `chain`'s root authenticates, signing with
    /// `session`, the key its last delegation lets speak.
    #[must_use]
    pub const fn delegated(chain: Chain, session: SigningKey) -> Self {
        Self {
            chain,
            session,
            nonces: Nonces::Fresh,
        }
    }

    /// Numbers its ingress from `origin` on, instead of at random: the
    /// same in every run, as a deterministic simulation needs. No other
    /// signer for the same sender may count from the same origin, or a
    /// write of one would stand for the other's.
    #[must_use]
    pub fn counting(self, origin: u64) -> Self {
        Self {
            nonces: Nonces::Counted {
                origin,
                count: Arc::new(AtomicU64::new(0)),
            },
            ..self
        }
    }

    /// `command`, as an ingress for `shard` that expires a lifetime after
    /// `now`, signed: the call that hands it to a member, and the call
    /// that asks what became of it.
    pub(crate) fn sign(&self, shard: &Shard, command: Command, now: Deadline) -> Option<[Call; 2]> {
        let bytes = command.encode().ok()?.payload().to_vec();
        let now = Time::new(now.millis().saturating_mul(1_000_000));
        let ingress = Ingress::new(
            now.after(LIFETIME),
            self.nonces.next(),
            self.chain.sender(),
            bytes,
        );
        let status = Call::Status {
            ingress: *ingress.id().as_bytes(),
            expiry: ingress.expiry().get(),
        };
        let signed = SignedIngress::delegated(self.chain.clone(), &self.session, shard, ingress);
        Some([Call::Submit(Order::Command(signed).encode()), status])
    }
}

/// The reply a write stands for, once its ingress came to `status`; `None`
/// while it may still apply.
pub(crate) fn settled(status: Status) -> Option<Reply> {
    Some(match status {
        Status::Applied(outcome) => Reply::Applied(outcome),
        Status::Misrouted(shard) => Reply::Misrouted(shard),
        Status::Pending => return None,
        Status::Unapplied => Reply::Failed("the shard did not apply the command".to_owned()),
        Status::Forbidden => Reply::Failed("the sender may not write to the shard".to_owned()),
        Status::Expired => Reply::Failed("the ingress expired before it applied".to_owned()),
        Status::Forgotten => Reply::Failed("what became of the ingress is forgotten".to_owned()),
    })
}

/// Runs `call` on `replica`, this node's member of a BFT committee: what
/// a member answers a client.
///
/// It takes the ingress a client signed, and tells what became of one,
/// besides what [`answer`] answers.
pub async fn answer_bft<H: Host>(replica: &Replica<H>, call: Call) -> Reply {
    match call {
        Call::Submit(order) => match Order::decode(&order) {
            Ok(Order::Command(signed)) => match replica.offer(signed).await {
                Ok(settled) => Reply::Status(told(settled)),
                Err(error) => Reply::Failed(error.to_string()),
            },
            Ok(Order::Change(_) | _) | Err(_) => {
                Reply::Failed("a submission is a signed ingress".to_owned())
            }
        },
        Call::Status { ingress, expiry } => Reply::Status(status(
            replica.status(IngressId::new(ingress), Time::new(expiry)),
        )),
        other @ (Call::Begin | Call::Get { .. } | Call::Scan { .. } | Call::Propose(_)) => {
            answer(replica, other).await
        }
    }
}

/// What a client is told of an ingress that a replica knows as `lookup`.
fn status(lookup: Lookup) -> Status {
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
        Receipt::Unapplied | _ => Status::Unapplied,
    }
}

/// What a client is told of an ingress it handed in, which `settled` as
/// the block that held it decided.
fn told(settled: Settled) -> Status {
    match settled {
        Settled::Applied(Applied::Data(outcome)) => Status::Applied(outcome),
        Settled::Applied(Applied::Misrouted(shard)) => Status::Misrouted(shard),
        Settled::Repeated(receipt) => receipted(receipt),
        Settled::Forbidden(_) => Status::Forbidden,
        Settled::Applied(_)
        | Settled::Garbled
        | Settled::Exhausted
        | Settled::Change(_)
        | Settled::Refused(_)
        | Settled::Untimely
        | Settled::Forged(_)
        | _ => Status::Unapplied,
    }
}

#[cfg(test)]
mod tests {
    use oleaph_bft::{Lookup, Order, Receipt, Settled, Time};
    use oleaph_crypto::{Algorithm, Principal, SigningKey, Trust};
    use oleaph_shard::{Applied, NamespaceId, Shard, ShardId};
    use oleaph_storage::{Command, Deadline, Outcome, Version, WriteBatch};

    use super::{Signer, settled, status, told};
    use crate::remote::{Call, Reply, Status};

    fn key(seed: u8) -> SigningKey {
        SigningKey::from_seed(Algorithm::Ed25519, [seed; 32])
    }

    #[test]
    fn a_signed_write_speaks_for_its_key_in_its_shard_alone() {
        let shard = Shard::whole(NamespaceId::new(2), ShardId::new(5));
        let command = Command::Kv(WriteBatch::new().put("k", "v"));
        let writer = Signer::key(key(1));
        let [submit, status] = writer
            .sign(&shard, command.clone(), Deadline::new(3))
            .unwrap();
        let Call::Submit(order) = submit else {
            panic!("{submit:?}");
        };
        let Ok(Order::Command(signed)) = Order::decode(&order) else {
            panic!("not a command");
        };
        let now = Time::new(3_000_000);
        let ingress = signed.verify(&shard, now, &Trust::keys_only()).unwrap();
        assert_eq!(
            ingress.sender(),
            Principal::of(&key(1).verifying_key()),
            "the key's principal"
        );
        assert_eq!(
            ingress.command(),
            command.clone().encode().unwrap().payload(),
            "the command"
        );
        assert_eq!(
            ingress.expiry(),
            now.after(oleaph_bft::LIFETIME),
            "a lifetime from now"
        );
        assert_eq!(
            status,
            Call::Status {
                ingress: *ingress.id().as_bytes(),
                expiry: ingress.expiry().get(),
            },
            "asks after this ingress"
        );
        let elsewhere = Shard::whole(NamespaceId::new(2), ShardId::new(6));
        assert!(
            signed.verify(&elsewhere, now, &Trust::keys_only()).is_err(),
            "no other shard"
        );
        let [_, again] = writer.sign(&shard, command, Deadline::new(3)).unwrap();
        assert_ne!(again, status, "a fresh nonce each time");
    }

    #[test]
    fn a_counting_signer_numbers_its_ingress_alike_in_every_run() {
        let shard = Shard::first();
        let command = Command::Kv(WriteBatch::new().put("k", "v"));
        let calls = |writer: &Signer| {
            (0..2)
                .map(|_| {
                    writer
                        .sign(&shard, command.clone(), Deadline::new(3))
                        .unwrap()
                })
                .collect::<Vec<_>>()
        };
        let once = calls(&Signer::key(key(1)).counting(7));
        assert_eq!(once, calls(&Signer::key(key(1)).counting(7)), "alike");
        assert_ne!(once[0], once[1], "numbered");
        assert_ne!(once, calls(&Signer::key(key(1)).counting(8)), "by origin");
    }

    #[test]
    fn a_status_settles_a_write_unless_it_is_pending() {
        let committed = Outcome::Committed(Version::new(4));
        let shard = Shard::first();
        assert_eq!(
            settled(Status::Applied(committed.clone())),
            Some(Reply::Applied(committed)),
            "applied"
        );
        assert_eq!(
            settled(Status::Misrouted(shard.clone())),
            Some(Reply::Misrouted(shard)),
            "misrouted"
        );
        assert_eq!(settled(Status::Pending), None, "pending");
        for failed in [
            Status::Unapplied,
            Status::Forbidden,
            Status::Expired,
            Status::Forgotten,
        ] {
            assert!(
                matches!(settled(failed.clone()), Some(Reply::Failed(_))),
                "{failed:?}"
            );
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
            (Settled::Untimely, Status::Unapplied),
            (Settled::Garbled, Status::Unapplied),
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
            (Lookup::Pending, Status::Pending),
            (Lookup::Expired, Status::Expired),
            (Lookup::Forgotten, Status::Forgotten),
        ] {
            assert_eq!(status(lookup.clone()), expected, "{lookup:?}");
        }
    }
}
