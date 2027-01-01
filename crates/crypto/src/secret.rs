//! A node's identity: one secret, and a key for each thing the node signs,
//! derived from it.
//!
//! ICP gives a node separate keys for separate purposes, so that a key
//! leaked or misused in one protocol proves nothing in another. Oleaph DB
//! does the same, but derives every key from one 32-byte [`NodeSecret`]
//! with BLAKE3's key derivation, so an operator keeps one file. Each
//! [`KeyPurpose`] has its own derivation context for each algorithm, and
//! contexts never change: changing one changes the key.
//!
//! A key that is to be gone one day cannot be derived so, for the secret it
//! derives from stays: a committee's vote keys are each a [`VoteSecret`] of
//! their own.

use std::fmt;

use zeroize::Zeroizing;

use crate::{Algorithm, Resistance, ResistantKey, SigningKey, VerifyingKey};

/// The one secret a node holds. Every key it uses is derived from it.
///
/// `Debug` shows nothing of it.
#[derive(Clone, PartialEq, Eq)]
pub struct NodeSecret([u8; 32]);

/// What a derived key is for. Keys for different purposes are unrelated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum KeyPurpose {
    /// Signs the node's own Raft logs, of the spaces that ask for it
    /// (`oleaph_wal::Integrity::Keyed`).
    WalSigning,
    /// Authenticates the node to other nodes in the transport's handshake.
    /// Its public half is the key in the node's `Peer`. ML-DSA-65 alone,
    /// since TLS 1.3 names no composite yet: the handshake only has to
    /// hold when it is made, and the charter or registry that lists the
    /// key is signed with composites.
    Transport,
    /// Signs which keys the node is to vote with in Byzantine fault
    /// tolerant shards, for the global registry (`oleaph_meta::global`).
    /// Its public half is the key the node's operator enrols it under. It
    /// votes nowhere itself: each key a node votes with is a
    /// [`VoteSecret`], which this node secret gives no hint of.
    Enrolment,
    /// Signs the requests the node makes of Byzantine fault tolerant
    /// shards on its own behalf, as a caller: its principal is the one
    /// their write permissions name.
    Caller,
    /// Signs the tokens of a machine that puts versions of apps, such as one
    /// that builds a repository (`oleaph_jobs::Machine`): its principal is the
    /// one that a publisher names. It lets the machine do nothing else.
    Publishing,
}

impl KeyPurpose {
    /// The algorithm of this purpose's keys.
    ///
    /// Each purpose moves to another algorithm on its own, when everything
    /// that checks its signatures can: a log can switch as soon as this
    /// build reads the new algorithm, the transport once TLS 1.3 names it
    /// and every peer speaks it.
    #[must_use]
    pub const fn algorithm(self) -> Algorithm {
        match self {
            Self::Transport => Algorithm::MlDsa65,
            Self::WalSigning | Self::Enrolment | Self::Caller | Self::Publishing => {
                Algorithm::MlDsa65Ed25519
            }
        }
    }

    /// The BLAKE3 derivation context of this purpose's `algorithm` keys:
    /// the purpose's own, then, for any algorithm but Ed25519, a space and
    /// the algorithm's name. Fixed forever: see the module docs.
    fn context(self, algorithm: Algorithm) -> String {
        let purpose = match self {
            Self::WalSigning => "oleaph 2026-11 replica WAL signing key",
            Self::Transport => "oleaph 2026-11 replica transport key",
            Self::Enrolment => "oleaph 2026-12 node enrolment key",
            Self::Caller => "oleaph 2026-11 node caller key",
            Self::Publishing => "oleaph 2026-12 publisher key",
        };
        match algorithm {
            Algorithm::Ed25519 => purpose.to_owned(),
            Algorithm::EcdsaP256
            | Algorithm::EcdsaSecp256k1
            | Algorithm::MlDsa65
            | Algorithm::MlDsa65Ed25519
            | Algorithm::SlhDsaSha2_128f
            | Algorithm::MlDsa87
            | Algorithm::SlhDsaSha2_128s => format!("{purpose} {algorithm}"),
        }
    }
}

impl NodeSecret {
    /// The secret `seed`. It must come from a cryptographically secure
    /// source and stay secret.
    #[must_use]
    pub const fn from_seed(seed: [u8; 32]) -> Self {
        Self(seed)
    }

    /// The secret bytes, to store them.
    #[must_use]
    pub const fn to_seed(&self) -> [u8; 32] {
        self.0
    }

    /// The seed of the key for `purpose`.
    fn derive(&self, purpose: KeyPurpose, algorithm: Algorithm) -> [u8; 32] {
        blake3::derive_key(&purpose.context(algorithm), &self.0)
    }

    /// The signing key for `purpose`, of [`KeyPurpose::algorithm`].
    #[must_use]
    pub fn signing_key(&self, purpose: KeyPurpose) -> SigningKey {
        let algorithm = purpose.algorithm();
        SigningKey::from_seed(algorithm, self.derive(purpose, algorithm))
    }

    /// The public key of [`KeyPurpose::Transport`], by which other nodes
    /// know this one.
    #[must_use]
    pub fn transport_key(&self) -> ResistantKey {
        const {
            assert!(
                matches!(
                    KeyPurpose::Transport.algorithm().resistance(),
                    Resistance::PostQuantum
                ),
                "nodes know each other by post-quantum keys"
            );
        }
        ResistantKey::known(self.public_key(KeyPurpose::Transport))
    }

    /// The public key for `purpose`.
    #[must_use]
    pub fn public_key(&self, purpose: KeyPurpose) -> VerifyingKey {
        self.signing_key(purpose).verifying_key()
    }
}

impl fmt::Debug for NodeSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("NodeSecret(..)")
    }
}

/// The secret of a key a node votes with in one epoch of a shard, drawn at
/// random and derived from nothing, so that the key is gone once its bytes
/// are.
///
/// They are held in one place and zeroed when it is dropped. `Debug` shows
/// nothing of them.
pub struct VoteSecret(Box<Zeroizing<[u8; Self::LEN]>>);

impl VoteSecret {
    /// How many bytes it is.
    pub const LEN: usize = 32;

    /// The algorithm of the keys nodes vote with.
    const ALGORITHM: Algorithm = Algorithm::MlDsa65Ed25519;

    /// A secret `fill` fills, which must do so from a cryptographically
    /// secure source.
    ///
    /// # Errors
    ///
    /// As `fill`.
    pub fn draw<E>(fill: impl FnOnce(&mut [u8; Self::LEN]) -> Result<(), E>) -> Result<Self, E> {
        let mut bytes = Box::new(Zeroizing::new([0; Self::LEN]));
        fill(&mut bytes)?;
        Ok(Self(bytes))
    }

    /// The secret bytes, to store them.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8; Self::LEN] {
        &self.0
    }

    /// The key.
    #[must_use]
    pub fn signing_key(&self) -> SigningKey {
        SigningKey::from_seed(Self::ALGORITHM, **self.0)
    }
}

impl fmt::Debug for VoteSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("VoteSecret(..)")
    }
}

#[cfg(test)]
mod tests {
    use super::{KeyPurpose, NodeSecret, VoteSecret};
    use crate::{Algorithm, SigningKey};

    #[test]
    fn purposes_get_unrelated_keys_and_secrets_stay_hidden() {
        let secret = NodeSecret::from_seed([7; 32]);
        let wal = secret.public_key(KeyPurpose::WalSigning);
        let transport = secret.public_key(KeyPurpose::Transport);
        let enrolment = secret.public_key(KeyPurpose::Enrolment);
        let caller = secret.public_key(KeyPurpose::Caller);
        assert!(
            [wal.clone(), transport.clone(), enrolment.clone()]
                .iter()
                .all(|other| *other != caller),
            "caller is none of the others"
        );
        assert_ne!(wal, transport, "one key per purpose");
        assert_ne!(enrolment, transport, "enrolment is not transport");
        assert_ne!(enrolment, wal, "enrolment is not WAL");
        assert_ne!(
            transport,
            SigningKey::from_seed(Algorithm::MlDsa65, [7; 32]).verifying_key(),
            "derived, not the seed itself"
        );
        assert_eq!(
            NodeSecret::from_seed(secret.to_seed()).public_key(KeyPurpose::Transport),
            transport,
            "the same seed gives the same keys"
        );
        assert_ne!(
            NodeSecret::from_seed([8; 32]).public_key(KeyPurpose::Transport),
            transport,
            "another seed gives other keys"
        );
        assert_eq!(format!("{secret:?}"), "NodeSecret(..)", "debug hides it");
    }

    #[test]
    fn a_vote_secret_is_what_was_drawn_and_stays_hidden() {
        let drawn = |byte| {
            VoteSecret::draw(|bytes| {
                *bytes = [byte; 32];
                Ok::<_, ()>(())
            })
            .unwrap()
        };
        let secret = drawn(7);
        assert_eq!(secret.as_bytes(), &[7; 32]);
        assert_eq!(secret.signing_key(), drawn(7).signing_key());
        assert_ne!(secret.signing_key(), drawn(8).signing_key());
        assert!(VoteSecret::draw(|_| Err(())).is_err(), "no randomness");
        assert_eq!(format!("{secret:?}"), "VoteSecret(..)");
    }

    #[test]
    fn keys_use_their_purposes_algorithm() {
        let secret = NodeSecret::from_seed([7; 32]);
        for purpose in [
            KeyPurpose::WalSigning,
            KeyPurpose::Transport,
            KeyPurpose::Enrolment,
            KeyPurpose::Caller,
            KeyPurpose::Publishing,
        ] {
            assert_eq!(
                secret.signing_key(purpose).algorithm(),
                purpose.algorithm(),
                "{purpose:?}"
            );
        }
    }

    #[test]
    fn derivation_contexts_are_fixed() {
        // A changed context silently changes every node's keys.
        let secret = NodeSecret::from_seed([0; 32]);
        // Transport keys are ML-DSA-65 now, the others composites; the
        // Ed25519 keys derived for each purpose stay what they were.
        let ed25519 = |purpose| {
            let seed = secret.derive(purpose, Algorithm::Ed25519);
            SigningKey::from_seed(Algorithm::Ed25519, seed)
                .verifying_key()
                .to_string()
        };
        assert_eq!(
            ed25519(KeyPurpose::Transport),
            TRANSPORT_KEY_OF_ZERO_SEED,
            "transport"
        );
        assert_eq!(ed25519(KeyPurpose::WalSigning), WAL_KEY_OF_ZERO_SEED, "WAL");
        assert_eq!(
            ed25519(KeyPurpose::Enrolment),
            ENROLMENT_KEY_OF_ZERO_SEED,
            "enrolment"
        );
    }

    #[test]
    fn contexts_name_the_purpose_then_the_algorithm() {
        let fixed = [
            (
                KeyPurpose::WalSigning,
                Algorithm::Ed25519,
                "oleaph 2026-11 replica WAL signing key",
            ),
            (
                KeyPurpose::Transport,
                Algorithm::EcdsaP256,
                "oleaph 2026-11 replica transport key ecdsa-p256",
            ),
            (
                KeyPurpose::Enrolment,
                Algorithm::EcdsaSecp256k1,
                "oleaph 2026-12 node enrolment key ecdsa-secp256k1",
            ),
            (
                KeyPurpose::Caller,
                Algorithm::MlDsa65,
                "oleaph 2026-11 node caller key ml-dsa-65",
            ),
            (
                KeyPurpose::Enrolment,
                Algorithm::MlDsa65Ed25519,
                "oleaph 2026-12 node enrolment key ml-dsa-65-ed25519",
            ),
            (
                KeyPurpose::Publishing,
                Algorithm::MlDsa65Ed25519,
                "oleaph 2026-12 publisher key ml-dsa-65-ed25519",
            ),
        ];
        for (purpose, algorithm, context) in fixed {
            assert_eq!(
                purpose.context(algorithm),
                context,
                "{purpose:?} {algorithm}"
            );
        }
    }

    const TRANSPORT_KEY_OF_ZERO_SEED: &str =
        "ed25519:1773822247ce58520144ecc85a4190bde926a8bd25c7e17048912c4fa8d83fca";
    const WAL_KEY_OF_ZERO_SEED: &str =
        "ed25519:670dd6f300a52516da98edd757e4f313381f35dc8ef36e4885673358a1a19f69";
    const ENROLMENT_KEY_OF_ZERO_SEED: &str =
        "ed25519:94f036274b6ea27b7b060bf910bd01a4f85554297f058d8e7c9903931b22a01d";
}
