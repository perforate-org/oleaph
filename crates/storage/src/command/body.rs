//! The bodies that scripts and versions of apps are, seen from outside:
//! the [`Digest`] that names one, and what one says of its procedures, so
//! that a question asked in words can be answered by calling one. A reader
//! picks a procedure by its [`Card`] and fills its arguments from the
//! question.
//!
//! An app's calls run a [`Release`]: a body, and the format that it writes the
//! app's data in, which [`Writing`] says since when. The random values that it
//! draws are made of a [`Chance`].

use std::fmt::Write as _;
use std::io;

use oleaph_codec::{DecodeError, Reader};
use oleaph_data::Format;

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

/// How many stamps each install of an app has to itself: more than it uses.
const CHANGES: u64 = 1 << 32;

/// The format that every version of an app writes the app's data in, whatever
/// newer ones it knows, so that those which run beside it can read it.
///
/// It goes by the stamps of the app's records, which each change of what the
/// app runs or writes raises: `specs/shapes` checks why.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Writing {
    format: Format,
    /// The stamp of the last change of the format, or 0 when there was none.
    changed: u64,
    /// That of the last change of any kind.
    stamp: u64,
}

impl Writing {
    /// That of an app whose data was only ever in the first format.
    pub const FIRST: Self = Self {
        format: Format::FIRST,
        changed: 0,
        stamp: 0,
    };

    /// That of an app as the space's install of the number `install` puts it
    /// there, whose data, if it has any, is all in `format`. Its stamps come
    /// after those of every app that was installed there before, so that a shard
    /// which has yet to hear that one of the same name went takes them.
    #[must_use]
    pub const fn begun(format: Format, install: u64) -> Self {
        Self {
            format,
            changed: 0,
            stamp: install.saturating_mul(CHANGES),
        }
    }

    /// The format.
    #[must_use]
    pub const fn format(self) -> Format {
        self.format
    }

    /// The stamp of the last change of the format, or 0 when there was none.
    #[must_use]
    pub const fn changed(self) -> u64 {
        self.changed
    }

    /// The stamp of the last change.
    #[must_use]
    pub const fn stamp(self) -> u64 {
        self.stamp
    }

    /// The same after a change of something else.
    #[must_use]
    pub const fn stamped(self) -> Self {
        Self {
            stamp: self.stamp.saturating_add(1),
            ..self
        }
    }

    /// The next, which writes `format`: what was written before may be in
    /// another.
    #[must_use]
    pub const fn switched(self, format: Format) -> Self {
        let stamp = self.stamp.saturating_add(1);
        Self {
            format,
            changed: stamp,
            stamp,
        }
    }

    /// Appends `format u32 | changed u64 | stamp u64`.
    pub fn encode(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.format.get().to_le_bytes());
        out.extend_from_slice(&self.changed.to_le_bytes());
        out.extend_from_slice(&self.stamp.to_le_bytes());
    }

    /// Reads what [`Writing::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it does not decode, or the format changed after the last change.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let writing = Self {
            format: Format::new(reader.read()?),
            changed: reader.read()?,
            stamp: reader.read()?,
        };
        if writing.changed > writing.stamp {
            return Err(DecodeError::Invalid);
        }
        Ok(writing)
    }
}

/// A version of an app as its calls run it: what it is, and the format that it
/// writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Release {
    digest: Digest,
    writing: Format,
}

impl Release {
    /// The version of `digest`, which writes the format `writing`.
    #[must_use]
    pub const fn new(digest: Digest, writing: Format) -> Self {
        Self { digest, writing }
    }

    /// The digest of its body.
    #[must_use]
    pub const fn digest(self) -> Digest {
        self.digest
    }

    /// The format that it writes.
    #[must_use]
    pub const fn writing(self) -> Format {
        self.writing
    }

    /// Appends `digest | format u32`.
    pub fn encode(self, out: &mut Vec<u8>) {
        self.digest.encode(out);
        out.extend_from_slice(&self.writing.get().to_le_bytes());
    }

    /// Reads what [`Release::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it does not decode.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            digest: Digest::decode(reader)?,
            writing: Format::new(reader.read()?),
        })
    }
}

/// The version of a body that keeps no data, or none that ever changed.
impl From<Digest> for Release {
    fn from(digest: Digest) -> Self {
        Self::new(digest, Format::FIRST)
    }
}

/// The tags of a [`Chance`].
const CALL: u8 = 0;
const DRAWN: u8 = 1;
const MISSING: u8 = 2;
const GIVEN: u8 = 3;

/// What the random values that a call draws are made of, where it draws those
/// that nobody may know ahead: `crypto` of the web, `wasi:random/random`.
///
/// Whatever it is, every replica that runs the call as its shard applies it
/// finds the same.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Chance {
    /// The call alone, and the moment it runs at: whoever knows both can work
    /// them out. So does a script, and a try that nobody gets to see.
    #[default]
    Call,
    /// The call, and this, which nobody knew before the call had its place in
    /// the log of its shard; or, where it only reads, but who asks it.
    Drawn([u8; 32]),
    /// This alone, which the shard of the call's first key gave the call
    /// ([`Random::Given`](crate::Random::Given)): not the moment, which whoever runs
    /// it may choose.
    Given([u8; 32]),
    /// Nothing: the shard has yet to be asked for that. A call that draws any
    /// comes to nothing ([`Abort::Undrawn`](crate::Abort::Undrawn)).
    Missing,
}

impl Chance {
    /// One that nobody knew before now, drawn from the system: for whoever
    /// alone says what a call comes to, and tells the others.
    ///
    /// # Errors
    ///
    /// When the system has no random bytes.
    pub fn fresh() -> io::Result<Self> {
        let mut drawn = [0; 32];
        getrandom::fill(&mut drawn).map_err(io::Error::other)?;
        Ok(Self::Drawn(drawn))
    }

    /// Appends `tag u8 | value [u8; 32]?`.
    pub fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Self::Drawn(value) => {
                out.push(DRAWN);
                out.extend_from_slice(value);
            }
            Self::Given(value) => {
                out.push(GIVEN);
                out.extend_from_slice(value);
            }
            Self::Call => out.push(CALL),
            Self::Missing => out.push(MISSING),
        }
    }

    /// Reads what [`Chance::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When it did not write it.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            CALL => Ok(Self::Call),
            MISSING => Ok(Self::Missing),
            DRAWN => Ok(Self::Drawn(reader.read()?)),
            GIVEN => Ok(Self::Given(reader.read()?)),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// It does not say what is drawn, which is to be known to the call alone.
impl std::fmt::Debug for Chance {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Call => "Call",
            Self::Drawn(_) => "Drawn",
            Self::Given(_) => "Given",
            Self::Missing => "Missing",
        })
    }
}

/// The tag of no [`Random`].
const UNDRAWN: u8 = 0;
/// The tag of [`Random::Wanted`].
const WANTED: u8 = 1;
/// The tag of [`Random::Given`].
const HELD: u8 = 2;

/// What a call across shards that draws random values makes them of.
#[derive(Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "a call awaits its value or has it")]
pub enum Random {
    /// The value that it asks the shard of its first key for, with a pledge
    /// that it runs.
    Wanted,
    /// This one, which that shard gave it.
    Given([u8; 32]),
}

impl Random {
    /// Appends `0` for none, `1` for one that is wanted, or `2 | value [u8; 32]`.
    pub(crate) fn put(draw: Option<Self>, out: &mut Vec<u8>) {
        match draw {
            None => out.push(UNDRAWN),
            Some(Self::Wanted) => out.push(WANTED),
            Some(Self::Given(value)) => {
                out.push(HELD);
                out.extend_from_slice(&value);
            }
        }
    }

    /// Reads what [`Random::put`] wrote off the front of `reader`.
    pub(crate) fn read(reader: &mut Reader<'_>) -> Result<Option<Self>, DecodeError> {
        match reader.read::<u8>()? {
            UNDRAWN => Ok(None),
            WANTED => Ok(Some(Self::Wanted)),
            HELD => Ok(Some(Self::Given(reader.read()?))),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// It does not say the value, which is to be known to the call alone.
impl std::fmt::Debug for Random {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Wanted => "Wanted",
            Self::Given(_) => "Given",
        })
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader};
    use oleaph_data::Format;

    use super::{Chance, Digest, Kind, Random, Release, Writing};

    #[test]
    fn what_a_call_is_to_draw_of_reads_back_and_tells_no_value() {
        for draw in [None, Some(Random::Wanted), Some(Random::Given([7; 32]))] {
            let mut bytes = Vec::new();
            Random::put(draw, &mut bytes);
            assert_eq!(Random::read(&mut Reader::new(&bytes)), Ok(draw));
        }
        let read = Random::read(&mut Reader::new(&[9]));
        assert_eq!(read, Err(DecodeError::Tag(9)));
        assert_eq!(format!("{:?}", Random::Given([7; 32])), "Given");
        assert_eq!(format!("{:?}", Random::Wanted), "Wanted");
    }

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

    #[test]
    fn a_release_is_a_body_and_the_format_it_writes() {
        let digest = Digest::component(b"shop");
        let release = Release::new(digest, Format::new(2));
        assert_eq!((release.digest(), release.writing().get()), (digest, 2));
        assert_ne!(release, Release::from(digest));
        let mut encoded = Vec::new();
        release.encode(&mut encoded);
        assert_eq!(Release::decode(&mut Reader::new(&encoded)), Ok(release));
    }

    #[test]
    fn a_change_raises_the_stamp_and_only_one_of_the_format_says_so() {
        let of = |writing: Writing| (writing.format().get(), writing.changed(), writing.stamp());
        assert_eq!(of(Writing::FIRST), (1, 0, 0));
        let ran = Writing::FIRST.stamped();
        assert_eq!(of(ran), (1, 0, 1));
        let switched = ran.switched(Format::new(3));
        assert_eq!(of(switched), (3, 2, 2));
        assert_eq!(of(switched.stamped()), (3, 2, 3));
    }

    #[test]
    fn an_install_comes_after_all_that_the_one_before_changed() {
        let before = Writing::begun(Format::new(3), 1);
        assert_eq!((before.format().get(), before.changed()), (3, 0));
        let changed = before.stamped().switched(Format::new(4));
        let next = Writing::begun(Format::FIRST, 2);
        assert!(next.stamp() > changed.stamp());
        assert!(before.stamp() > Writing::FIRST.stamp());
    }

    #[test]
    fn what_changed_after_the_last_change_does_not_decode() {
        let read = |writing: Writing| {
            let mut encoded = Vec::new();
            writing.encode(&mut encoded);
            let mut reader = Reader::new(&encoded);
            let read = Writing::decode(&mut reader);
            reader.finish().and(read)
        };
        let switched = Writing::FIRST.stamped().switched(Format::new(3)).stamped();
        assert_eq!(read(switched), Ok(switched));
        let wrong = Writing {
            changed: 4,
            ..switched
        };
        assert!(read(wrong).is_err());
    }

    /// What is read of what `chance` is written as.
    fn told(chance: Chance) -> Result<Chance, DecodeError> {
        let mut written = Vec::new();
        chance.encode(&mut written);
        let mut reader = Reader::new(&written);
        let read = Chance::decode(&mut reader)?;
        reader.finish().map(|()| read)
    }

    #[test]
    fn each_chance_reads_back() {
        for chance in [
            Chance::Call,
            Chance::Drawn([7; 32]),
            Chance::Given([8; 32]),
            Chance::Missing,
        ] {
            assert_eq!(told(chance), Ok(chance));
        }
        assert!(Chance::decode(&mut Reader::new(&[3])).is_err(), "no tag");
    }
}
