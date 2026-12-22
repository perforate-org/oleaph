//! The digest that names a script, or the body of a version of an app.

use std::fmt::Write as _;

use oleaph_codec::{DecodeError, Reader};

/// The key derivation context of the digest of a component.
const COMPONENT_CONTEXT: &str = "oleaph 2026-12 component digest";

/// The kind of a script's digest.
const SCRIPT: u8 = 0;
/// The kind of a component's digest.
const COMPONENT: u8 = 1;

/// What names a body that runs: a script's SHA-1, as Redis names scripts,
/// or the BLAKE3 of a Wasm component.
///
/// A process keeps the bodies of apps, and what it compiled of them, by
/// digest alone, for every shard it holds. SHA-1 would let whoever writes
/// an app make two bodies of one digest, and have the replicas of a shard
/// run different ones, each the one it met first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Digest(Kind);

/// The hash of each kind of body.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Kind {
    Script([u8; 20]),
    Component([u8; 32]),
}

impl Digest {
    /// The digest of the script whose SHA-1 is `sha1`.
    #[must_use]
    pub const fn new(sha1: [u8; 20]) -> Self {
        Self(Kind::Script(sha1))
    }

    /// The digest of the script `body`.
    #[must_use]
    pub fn of(body: &[u8]) -> Self {
        Self::new(sha1_smol::Sha1::from(body).digest().bytes())
    }

    /// The digest of the Wasm component `body`, or of a part of one.
    #[must_use]
    pub fn component(body: &[u8]) -> Self {
        Self(Kind::Component(blake3::derive_key(COMPONENT_CONTEXT, body)))
    }

    /// Whether it is the digest of the component `body`: a script's never
    /// is.
    #[must_use]
    pub fn names_component(&self, body: &[u8]) -> bool {
        *self == Self::component(body)
    }

    /// Its bytes: 20 of a script's, 32 of a component's.
    #[must_use]
    pub const fn bytes(&self) -> &[u8] {
        match &self.0 {
            Kind::Script(bytes) => bytes,
            Kind::Component(bytes) => bytes,
        }
    }

    /// Its bytes in lower case hexadecimal, as Redis writes a script's.
    #[must_use]
    pub fn hex(&self) -> String {
        self.bytes()
            .iter()
            .fold(String::with_capacity(64), |mut out, byte| {
                let _infallible = write!(out, "{byte:02x}");
                out
            })
    }

    /// Appends `0 | sha1 [20]` for a script's, `1 | blake3 [32]` for a
    /// component's.
    pub fn encode(&self, out: &mut Vec<u8>) {
        out.push(match self.0 {
            Kind::Script(_) => SCRIPT,
            Kind::Component(_) => COMPONENT,
        });
        out.extend_from_slice(self.bytes());
    }

    /// Reads what [`Digest::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When the bytes end too soon, or are of no kind.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self(match reader.read::<u8>()? {
            SCRIPT => Kind::Script(reader.read()?),
            COMPONENT => Kind::Component(reader.read()?),
            tag => return Err(DecodeError::Tag(tag)),
        }))
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader};

    use super::Digest;

    #[test]
    fn a_component_s_digest_is_no_script_s() {
        let (script, component) = (Digest::of(b"body"), Digest::component(b"body"));
        assert_ne!(script, component, "kinds apart");
        assert!(component.names_component(b"body"), "its own");
        assert!(!component.names_component(b"other"), "another's");
        assert!(!script.names_component(b"body"), "a script's");
        assert_eq!(script.hex(), "02083f4579e08a612425c0c1a17ee47add783b94");
        assert_eq!(component.hex().len(), 64, "all of its bytes");
    }

    #[test]
    fn a_digest_survives_its_encoding() {
        for digest in [Digest::of(b"body"), Digest::component(b"body")] {
            let mut bytes = Vec::new();
            digest.encode(&mut bytes);
            let mut reader = Reader::new(&bytes);
            assert_eq!(Digest::decode(&mut reader), Ok(digest));
            assert_eq!(reader.finish(), Ok(()), "whole");
        }
        assert_eq!(
            Digest::decode(&mut Reader::new(&[2; 33])),
            Err(DecodeError::Tag(2))
        );
    }
}
