//! How a client shows a node whom it speaks for.
//!
//! A node knows whom it talks to by the key the connection was opened with,
//! which is not the one a client signs its writes with, nor need be of the
//! same party: the caller may have delegated the session that signs. The
//! client therefore signs, once for all its connections, that the holder of
//! the connection's key speaks for the caller. It is of no use to a node that
//! was told it: another node takes it only from who holds that key.

use std::fmt;
use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader};
use oleaph_crypto::{Chain, Signature, VerifyingKey};

use super::Signer;

/// What a session signs, before the key of the connection: it signs nothing
/// else that starts so.
const DOMAIN: &[u8] = b"oleaph 2026-12 introduction";

/// A session's word that whoever holds a connection's key speaks for its
/// caller.
///
/// It encodes as the chain of the session, then its signature.
#[derive(Clone, PartialEq, Eq)]
pub struct Introduction {
    chain: Chain,
    signature: Signature,
}

impl Introduction {
    /// `signer`'s word that the holder of `key` speaks for its sender.
    #[must_use]
    pub fn new(signer: &Signer, key: &VerifyingKey) -> Self {
        let (chain, signature) = signer.states(&statement(key));
        Self { chain, signature }
    }

    /// The chain whose last key gave this word, if it did for the holder of
    /// `key`. Whether that key speaks for the caller is for each shard to
    /// say, and may end.
    #[must_use]
    pub fn of(self, key: &VerifyingKey) -> Option<Chain> {
        let session = self.chain.last();
        session
            .verify(&statement(key), &self.signature)
            .then_some(self.chain)
    }

    /// Appends its bytes.
    ///
    /// # Errors
    ///
    /// When `out` fails, or the chain does not encode.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.chain.encode(out)?;
        self.signature.encode(out)
    }

    /// Reads what [`Introduction::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When the bytes do not spell one.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            chain: Chain::decode(reader)?,
            signature: Signature::decode(reader)?,
        })
    }
}

impl fmt::Debug for Introduction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Introduction")
            .field(&self.chain.sender())
            .finish()
    }
}

/// What the session signs for the holder of `key`.
fn statement(key: &VerifyingKey) -> Vec<u8> {
    [DOMAIN, &key.to_spki()].concat()
}

#[cfg(test)]
mod tests {
    use oleaph_codec::Reader;
    use oleaph_crypto::{Algorithm, Chain, Delegation, SignedDelegation, SigningKey};

    use super::{Introduction, Signer};

    fn key(seed: u8) -> SigningKey {
        SigningKey::from_seed(Algorithm::MlDsa65, [seed; 32])
    }

    #[test]
    fn it_speaks_for_the_holder_of_the_connections_key_alone() {
        let given = Delegation::new(key(2).verifying_key(), u64::MAX);
        let chain = Chain::new(
            key(1).verifying_key(),
            vec![SignedDelegation::sign(&key(1), given)],
        );
        let signer = Signer::delegated(chain.clone(), key(2));
        let connection = key(3).verifying_key();
        let introduction = Introduction::new(&signer, &connection);
        let mut bytes = Vec::new();
        introduction.encode(&mut bytes).unwrap();
        let read = Introduction::decode(&mut Reader::new(&bytes)).unwrap();
        assert_eq!(read, introduction, "round trip");
        assert_eq!(read.clone().of(&connection), Some(chain.clone()));
        assert_eq!(read.of(&key(4).verifying_key()), None, "another's");

        // One that did not get the session's key.
        let forged = Introduction::new(&Signer::delegated(chain, key(5)), &connection);
        assert_eq!(forged.of(&connection), None, "forged");
        let shown = format!("{introduction:?}");
        assert!(shown.contains(&signer.sender().to_string()), "{shown}");
    }
}
