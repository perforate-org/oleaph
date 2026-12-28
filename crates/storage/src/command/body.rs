//! The bodies that scripts and versions of apps are, seen from outside:
//! the [`Digest`] that names one, and what one says of its procedures, so
//! that a question asked in words can be answered by calling one. A reader
//! picks a procedure by its [`Card`] and fills its arguments from the
//! question.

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
pub struct Digest(Hashed);

/// The hash of each kind of body.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Hashed {
    Script([u8; 20]),
    Component([u8; 32]),
}

impl Digest {
    /// The digest of the script whose SHA-1 is `sha1`.
    #[must_use]
    pub const fn new(sha1: [u8; 20]) -> Self {
        Self(Hashed::Script(sha1))
    }

    /// The digest of the script `body`.
    #[must_use]
    pub fn of(body: &[u8]) -> Self {
        Self::new(sha1_smol::Sha1::from(body).digest().bytes())
    }

    /// The digest of the Wasm component `body`, or of a part of one.
    #[must_use]
    pub fn component(body: &[u8]) -> Self {
        Self(Hashed::Component(blake3::derive_key(
            COMPONENT_CONTEXT,
            body,
        )))
    }

    /// The digest whose [bytes](Self::bytes) `hash` is, of a component.
    #[must_use]
    pub const fn of_component(hash: [u8; 32]) -> Self {
        Self(Hashed::Component(hash))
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
            Hashed::Script(bytes) => bytes,
            Hashed::Component(bytes) => bytes,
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
            Hashed::Script(_) => SCRIPT,
            Hashed::Component(_) => COMPONENT,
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
            SCRIPT => Hashed::Script(reader.read()?),
            COMPONENT => Hashed::Component(reader.read()?),
            tag => return Err(DecodeError::Tag(tag)),
        }))
    }
}

/// Whether a call may write: `EVAL_RO`, `FCALL_RO`, a call of a
/// function flagged `no-writes` and a procedure whose card says it only
/// reads must not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Access {
    /// It may.
    Write,
    /// It must not: its script fails if it tries.
    Read,
}

/// What an argument holds, as its bytes spell it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Kind {
    /// UTF-8 text.
    Text,
    /// A signed 64-bit integer in decimal.
    Integer,
    /// `true` or `false`.
    Boolean,
    /// Bytes as they are.
    Bytes,
}

impl Kind {
    /// The bytes that spell `text` as an argument of this kind, if it can
    /// be one: text and bytes as they are; an integer in decimal, around
    /// spaces; a boolean as `true` or `false`, which `yes` and `no` also
    /// say, in any case.
    #[must_use]
    pub fn argument(self, text: &str) -> Option<Vec<u8>> {
        match self {
            Self::Text | Self::Bytes => Some(text.as_bytes().to_vec()),
            Self::Integer => text
                .trim()
                .parse::<i64>()
                .ok()
                .map(|number| number.to_string().into_bytes()),
            Self::Boolean => match text.to_lowercase().as_str() {
                "true" | "yes" => Some(b"true".to_vec()),
                "false" | "no" => Some(b"false".to_vec()),
                _ => None,
            },
        }
    }
}

/// Whether a call must give an argument.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Need {
    /// It must.
    Required,
    /// It may leave it out, and every argument after it.
    Optional,
}

/// One argument of a procedure.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Parameter {
    name: String,
    description: String,
    kind: Kind,
    need: Need,
}

impl Parameter {
    /// The argument `name`, which holds a `kind`, means what
    /// `description` says, and which a call gives as `need` says.
    #[must_use]
    pub const fn new(name: String, description: String, kind: Kind, need: Need) -> Self {
        Self {
            name,
            description,
            kind,
            need,
        }
    }

    /// Its name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// What it means.
    #[must_use]
    pub fn description(&self) -> &str {
        &self.description
    }

    /// What it holds.
    #[must_use]
    pub const fn kind(&self) -> Kind {
        self.kind
    }

    /// Whether a call must give it.
    #[must_use]
    pub const fn need(&self) -> Need {
        self.need
    }
}

/// One procedure, as a reader picks it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Card {
    name: String,
    description: String,
    access: Access,
    prefixes: Vec<Vec<u8>>,
    parameters: Vec<Parameter>,
    results: Vec<String>,
}

impl Card {
    /// The procedure `name`, which does what `description` says, with
    /// `access`, reaching the keys under `prefixes`.
    #[must_use]
    pub const fn new(
        name: String,
        description: String,
        access: Access,
        prefixes: Vec<Vec<u8>>,
    ) -> Self {
        Self {
            name,
            description,
            access,
            prefixes,
            parameters: Vec::new(),
            results: Vec::new(),
        }
    }

    /// Taking `parameters`, in order.
    #[must_use]
    pub fn taking(mut self, parameters: Vec<Parameter>) -> Self {
        self.parameters = parameters;
        self
    }

    /// Its reply holding what `results` name.
    #[must_use]
    pub fn answering(mut self, results: Vec<String>) -> Self {
        self.results = results;
        self
    }

    /// The procedure's name, as a call names it.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// What it does.
    #[must_use]
    pub fn description(&self) -> &str {
        &self.description
    }

    /// Whether it only reads: a question calls only those that do.
    #[must_use]
    pub const fn access(&self) -> Access {
        self.access
    }

    /// The prefixes of the keys it reaches, which a call of it declares.
    #[must_use]
    pub fn prefixes(&self) -> &[Vec<u8>] {
        &self.prefixes
    }

    /// Its arguments, in order.
    #[must_use]
    pub fn parameters(&self) -> &[Parameter] {
        &self.parameters
    }

    /// The names of what its reply holds.
    #[must_use]
    pub fn results(&self) -> &[String] {
        &self.results
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader};

    use super::{Digest, Kind};

    #[test]
    fn text_spells_an_argument_of_each_kind() {
        let cases: [(Kind, &str, Option<&[u8]>); 10] = [
            (Kind::Text, " tea ", Some(b" tea ")),
            (Kind::Bytes, "tea", Some(b"tea")),
            (Kind::Integer, " 012 ", Some(b"12")),
            (Kind::Integer, "-3", Some(b"-3")),
            (Kind::Integer, "twelve", None),
            (Kind::Boolean, "Yes", Some(b"true")),
            (Kind::Boolean, "TRUE", Some(b"true")),
            (Kind::Boolean, "no", Some(b"false")),
            (Kind::Boolean, "False", Some(b"false")),
            (Kind::Boolean, "maybe", None),
        ];
        for (kind, text, spelled) in cases {
            assert_eq!(kind.argument(text).as_deref(), spelled, "{kind:?} {text:?}");
        }
    }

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
