//! Ingresses one key signs at once: a client that writes faster than it
//! signs, as a gateway does, signs each batch once, and each replica
//! checks the batch once.

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_crypto::{Chain, Signature, SigningKey, Trust};
use oleaph_shard::Shard;

use super::{Forgery, Ingress, Time};
use crate::wire::{put_chain, put_count, put_signature, read_chain, read_count, read_signature};

/// What a batch signature is over, before the shard and the ids.
const BATCH_SIGNATURE: &[u8] = b"oleaph-bft ingress batch";

/// [`Ingress`]es from one sender for one shard, signed together by a key
/// that speaks for the sender, as a [`SignedIngress`](super::SignedIngress)
/// is signed alone.
///
/// The signature is over the shard's namespace and id, the count of the
/// ingresses and each one's id, in order: it counts in no other shard,
/// and for no other set of ingresses. Each ingress is its own, with its
/// own expiry and nonce: the [`Ledger`](crate::Ledger) applies each once,
/// keeps a receipt for each, and refuses one that expired or applied
/// before without refusing the rest.
///
/// It encodes as the chain, the signature, the count of the ingresses,
/// and each one with its length.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedBatch {
    chain: Chain,
    signature: Signature,
    ingresses: Vec<Ingress>,
}

impl SignedBatch {
    /// The most ingresses a batch holds.
    pub const MAX: usize = 64;

    /// `ingresses`, for `shard`, signed by `session`, the key the last of
    /// `chain`'s delegations lets speak for its root, whose principal must
    /// be each one's sender. `None` when there are none, or more than
    /// [`SignedBatch::MAX`].
    #[must_use]
    pub fn delegated(
        chain: Chain,
        session: &SigningKey,
        shard: &Shard,
        ingresses: Vec<Ingress>,
    ) -> Option<Self> {
        if ingresses.is_empty() || ingresses.len() > Self::MAX {
            return None;
        }
        let signature = session.sign(&signed(shard, &ingresses));
        Some(Self {
            chain,
            signature,
            ingresses,
        })
    }

    /// The ingresses, once they show they speak for their sender in
    /// `shard`, in a block made at `time`, with `trust` to check a chain
    /// from a canister.
    ///
    /// # Errors
    ///
    /// The [`Forgery`] it is: one ingress from another sender forges them
    /// all, as the signature covers them all.
    pub fn verify(&self, shard: &Shard, time: Time, trust: &Trust) -> Result<&[Ingress], Forgery> {
        let sender = self.chain.sender();
        if self
            .ingresses
            .iter()
            .any(|ingress| ingress.sender() != sender)
        {
            return Err(Forgery::Sender);
        }
        let session = self
            .chain
            .session(time.get(), trust)
            .map_err(Forgery::Delegation)?;
        if !session.verify(&signed(shard, &self.ingresses), &self.signature) {
            return Err(Forgery::Signature);
        }
        Ok(&self.ingresses)
    }

    /// The ingresses, whether or not they are signed.
    #[must_use]
    pub fn ingresses(&self) -> &[Ingress] {
        &self.ingresses
    }

    /// The ingresses, taken out.
    #[must_use]
    pub fn into_ingresses(self) -> Vec<Ingress> {
        self.ingresses
    }

    pub(crate) fn encode(&self, out: &mut Vec<u8>) {
        // Writing to a vector does not fail, keys and signatures are
        // shorter than a `u32` counts, a decoded chain's root is of a kind
        // this build encodes, and a batch holds at most `MAX` ingresses.
        let _chain = put_chain(out, &self.chain);
        let _signature = put_signature(out, &self.signature);
        let _count = put_count(out, self.ingresses.len());
        for ingress in &self.ingresses {
            let mut encoded = Vec::new();
            ingress.encode(&mut encoded);
            let _ingress = put_bytes(out, &encoded);
        }
    }

    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let chain = read_chain(reader)?;
        let signature = read_signature(reader)?;
        let count = usize::try_from(read_count(reader)?).map_err(|_| DecodeError::Invalid)?;
        if count == 0 || count > Self::MAX {
            return Err(DecodeError::Invalid);
        }
        let ingresses = (0..count)
            .map(|_| Ingress::decode(&mut Reader::new(reader.bytes()?)))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            chain,
            signature,
            ingresses,
        })
    }
}

/// What the signature of `ingresses` for `shard` is over.
fn signed(shard: &Shard, ingresses: &[Ingress]) -> Vec<u8> {
    let count = u32::try_from(ingresses.len()).unwrap_or(u32::MAX);
    let mut message = [
        BATCH_SIGNATURE,
        &shard.namespace().get().to_le_bytes(),
        &shard.id().get().to_le_bytes(),
        &count.to_le_bytes(),
    ]
    .concat();
    for ingress in ingresses {
        message.extend_from_slice(ingress.id().as_bytes());
    }
    message
}

#[cfg(test)]
mod tests {
    use oleaph_codec::DecodeError;
    use oleaph_crypto::{Chain, Trust};
    use oleaph_shard::{Shard, ShardId};

    use super::SignedBatch;
    use crate::block::{Forgery, Ingress, Order};
    use crate::fixture::{self, key};
    use crate::view::Time;

    const KEYS: Trust = Trust::keys_only();

    /// A batch of `ingresses` the tests' client signs for `shard`.
    fn batch(shard: &Shard, ingresses: Vec<Ingress>) -> Option<SignedBatch> {
        let caller = fixture::caller();
        SignedBatch::delegated(
            Chain::new(caller.verifying_key(), Vec::new()),
            &caller,
            shard,
            ingresses,
        )
    }

    fn ingresses(count: u8) -> Vec<Ingress> {
        (0..count)
            .map(|nonce| fixture::ingress(5, nonce, vec![nonce]))
            .collect()
    }

    #[test]
    fn a_batch_speaks_for_its_sender_in_its_shard_alone() {
        let shard = fixture::shard();
        let signed = batch(&shard, ingresses(3)).unwrap();
        assert_eq!(
            signed.verify(&shard, Time::ZERO, &KEYS),
            Ok(ingresses(3).as_slice()),
            "signed"
        );
        let other = Shard::whole(shard.namespace(), ShardId::new(7));
        assert_eq!(
            signed.verify(&other, Time::ZERO, &KEYS),
            Err(Forgery::Signature),
            "another shard"
        );
        // One ingress of another sender forges them all.
        let mut mixed = ingresses(2);
        mixed.push(Ingress::new(
            Time::new(5),
            crate::block::Nonce::new([9; 16]),
            oleaph_crypto::Principal::of(&key(1).verifying_key()),
            b"x".to_vec(),
        ));
        assert_eq!(
            batch(&shard, mixed)
                .unwrap()
                .verify(&shard, Time::ZERO, &KEYS),
            Err(Forgery::Sender),
            "another sender"
        );
        // The signature covers which ingresses, in which order.
        let mut swapped = ingresses(3);
        swapped.swap(0, 1);
        let forged = SignedBatch {
            ingresses: swapped,
            ..signed.clone()
        };
        assert_eq!(
            forged.verify(&shard, Time::ZERO, &KEYS),
            Err(Forgery::Signature),
            "reordered"
        );
        let fewer = SignedBatch {
            ingresses: ingresses(2),
            ..signed.clone()
        };
        assert_eq!(
            fewer.verify(&shard, Time::ZERO, &KEYS),
            Err(Forgery::Signature),
            "one dropped"
        );
        assert_eq!(signed.into_ingresses(), ingresses(3), "taken out");
    }

    #[test]
    fn a_batch_holds_one_to_its_most() {
        let shard = fixture::shard();
        assert_eq!(batch(&shard, Vec::new()), None, "none");
        let most = u8::try_from(SignedBatch::MAX).unwrap();
        assert!(batch(&shard, ingresses(most)).is_some(), "the most");
        assert_eq!(
            batch(&shard, ingresses(most + 1)),
            None,
            "more than the most"
        );
    }

    #[test]
    fn a_batch_round_trips_as_an_order() {
        let shard = fixture::shard();
        let most = u8::try_from(SignedBatch::MAX).unwrap();
        for count in [1, 2, most] {
            let order = Order::Batch(batch(&shard, ingresses(count)).unwrap());
            assert_eq!(Order::decode(&order.encode()), Ok(order.clone()), "{count}");
            let mut longer = order.encode();
            longer.push(0);
            assert_eq!(
                Order::decode(&longer),
                Err(DecodeError::Trailing),
                "trailing"
            );
        }
        // A count of none, or past the most, does not decode.
        let one = Order::Batch(batch(&shard, ingresses(1)).unwrap()).encode();
        let signed = batch(&shard, ingresses(1)).unwrap();
        let mut head = vec![one[0]];
        crate::wire::put_chain(&mut head, &signed.chain).unwrap();
        crate::wire::put_signature(&mut head, &signed.signature).unwrap();
        for count in [0_u32, 65] {
            let mut bytes = head.clone();
            bytes.extend_from_slice(&count.to_le_bytes());
            assert_eq!(Order::decode(&bytes), Err(DecodeError::Invalid), "{count}");
        }
    }
}
