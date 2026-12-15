//! Keys known to stand against a quantum computer.

use std::fmt;
use std::str::FromStr;

use crate::{Algorithm, InvalidKey, Resistance, VerifyingKey};

/// A public key whose algorithm is [`Resistance::PostQuantum`].
///
/// Only such a key can be made, so a type that holds these, such as a
/// Byzantine fault tolerant committee, cannot hold a key a quantum
/// computer breaks. Its text form is that of a [`VerifyingKey`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ResistantKey(VerifyingKey);

impl ResistantKey {
    /// `key`, if its algorithm resists a quantum computer.
    ///
    /// # Errors
    ///
    /// [`Classical`] with the key's algorithm, when it does not.
    pub fn new(key: VerifyingKey) -> Result<Self, Classical> {
        match key.algorithm().resistance() {
            Resistance::PostQuantum => Ok(Self(key)),
            Resistance::Classical => Err(Classical(key.algorithm())),
        }
    }

    /// The key.
    #[must_use]
    pub const fn key(&self) -> &VerifyingKey {
        &self.0
    }

    /// The key, taken out.
    #[must_use]
    pub fn into_key(self) -> VerifyingKey {
        self.0
    }
}

impl TryFrom<VerifyingKey> for ResistantKey {
    type Error = Classical;

    fn try_from(key: VerifyingKey) -> Result<Self, Self::Error> {
        Self::new(key)
    }
}

impl From<ResistantKey> for VerifyingKey {
    fn from(key: ResistantKey) -> Self {
        key.0
    }
}

impl AsRef<VerifyingKey> for ResistantKey {
    fn as_ref(&self) -> &VerifyingKey {
        &self.0
    }
}

impl fmt::Display for ResistantKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl FromStr for ResistantKey {
    type Err = InvalidResistantKey;

    /// Reads a [`VerifyingKey`]'s text form, then refuses it if its
    /// algorithm is classical.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let key = text.parse().map_err(InvalidResistantKey::Key)?;
        Self::new(key).map_err(InvalidResistantKey::Classical)
    }
}

/// A key refused for being of an algorithm a quantum computer breaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{0} keys do not stand against a quantum computer")]
pub struct Classical(Algorithm);

impl Classical {
    /// The algorithm of the refused key.
    #[must_use]
    pub const fn algorithm(self) -> Algorithm {
        self.0
    }
}

/// Why text is not a [`ResistantKey`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum InvalidResistantKey {
    /// It is not a public key at all.
    #[error(transparent)]
    Key(InvalidKey),
    /// It is the key of a classical algorithm.
    #[error(transparent)]
    Classical(Classical),
}

#[cfg(test)]
mod tests {
    use super::{Classical, InvalidResistantKey, ResistantKey};
    use crate::{Algorithm, InvalidKey, Resistance, SigningKey, VerifyingKey};

    fn key(algorithm: Algorithm) -> VerifyingKey {
        SigningKey::from_seed(algorithm, [3; 32]).verifying_key()
    }

    #[test]
    fn only_post_quantum_keys_are_resistant() {
        for algorithm in Algorithm::ALL {
            let made = ResistantKey::new(key(algorithm));
            match algorithm.resistance() {
                Resistance::PostQuantum => {
                    assert_eq!(made.map(ResistantKey::into_key), Ok(key(algorithm)));
                }
                Resistance::Classical => {
                    assert_eq!(made, Err(Classical(algorithm)), "{algorithm}");
                }
            }
        }
    }

    #[test]
    fn the_text_form_is_a_verifying_keys() {
        let resistant = ResistantKey::new(key(Algorithm::MlDsa65Ed25519)).unwrap();
        let text = resistant.to_string();
        assert_eq!(
            text,
            key(Algorithm::MlDsa65Ed25519).to_string(),
            "same text"
        );
        assert_eq!(
            text.parse::<ResistantKey>(),
            Ok(resistant.clone()),
            "round trip"
        );
        assert_eq!(resistant.key(), resistant.as_ref(), "the key");
        assert_eq!(
            VerifyingKey::from(resistant.clone()),
            resistant.into_key(),
            "taken out"
        );
    }

    #[test]
    fn classical_or_broken_text_is_refused() {
        let classical = key(Algorithm::Ed25519).to_string();
        let refused = classical.parse::<ResistantKey>();
        assert_eq!(
            refused,
            Err(InvalidResistantKey::Classical(Classical(
                Algorithm::Ed25519
            ))),
            "classical"
        );
        assert_eq!(
            refused.map_err(|error| error.to_string()),
            Err("ed25519 keys do not stand against a quantum computer".to_owned()),
            "message"
        );
        assert_eq!(
            Classical(Algorithm::EcdsaP256).algorithm(),
            Algorithm::EcdsaP256,
            "algorithm"
        );
        assert_eq!(
            "rsa:00".parse::<ResistantKey>(),
            Err(InvalidResistantKey::Key(InvalidKey::Algorithm)),
            "not a key"
        );
        assert_eq!(
            ResistantKey::try_from(key(Algorithm::EcdsaSecp256k1)),
            Err(Classical(Algorithm::EcdsaSecp256k1)),
            "try_from"
        );
    }
}
