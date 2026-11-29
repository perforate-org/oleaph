//! Writes a client signs itself, for a Byzantine fault tolerant shard: a
//! replica cannot change them, nor write in the client's name.
//!
//! The client makes the ingress, signs it, and hands it to the committee.
//! It knows the ingress's id, so it asks the committee what became of that
//! ingress and believes what enough members say alike, as it does a read.

use oleaph_bft::{Ingress, LIFETIME, Nonce, Order, SignedIngress, Time};
use oleaph_crypto::{Chain, SigningKey};
use oleaph_shard::Shard;
use oleaph_storage::{Command, Deadline};

use crate::remote::{Call, Reply, Status};

/// Who a client writes as: a key that speaks for its sender, directly or
/// through a chain of delegations, as Internet Identity's are.
#[derive(Debug, Clone)]
pub struct Signer {
    chain: Chain,
    session: SigningKey,
}

impl Signer {
    /// Writes as `key`'s own principal.
    #[must_use]
    pub fn key(key: SigningKey) -> Self {
        Self {
            chain: Chain::direct(key.verifying_key()),
            session: key,
        }
    }

    /// Writes as the principal `chain`'s root authenticates, signing with
    /// `session`, the key its last delegation lets speak.
    #[must_use]
    pub const fn delegated(chain: Chain, session: SigningKey) -> Self {
        Self { chain, session }
    }

    /// `command`, as an ingress for `shard` that expires a lifetime after
    /// `now`, signed: the call that hands it to a member, and the call
    /// that asks what became of it.
    pub(crate) fn sign(&self, shard: &Shard, command: Command, now: Deadline) -> Option<[Call; 2]> {
        let bytes = command.encode().ok()?.payload().to_vec();
        let now = Time::new(now.millis().saturating_mul(1_000_000));
        let ingress = Ingress::new(
            now.after(LIFETIME),
            Nonce::fresh(),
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

#[cfg(test)]
mod tests {
    use oleaph_bft::{Order, Time};
    use oleaph_crypto::{Algorithm, Principal, SigningKey, Trust};
    use oleaph_shard::{NamespaceId, Shard, ShardId};
    use oleaph_storage::{Command, Deadline, Outcome, Version, WriteBatch};

    use super::{Signer, settled};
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
}
