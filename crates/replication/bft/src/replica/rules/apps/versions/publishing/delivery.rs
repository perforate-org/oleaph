//! What whoever has a job's token brings a shard.

use std::io;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_crypto::ResistantKey;
use oleaph_jobs::{Ask, Contents, PublisherId, Right};
use oleaph_shard::Applied;
use oleaph_storage::{Manifest, Packed};

use crate::replica::Disallowed;
use crate::wire::{put_key, read_key};

/// What a token that a shard took goes by from then on: the
/// [fingerprint](oleaph_jobs::Vouched::fingerprint) of the token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Pass([u8; 32]);

impl Pass {
    /// That of the token with this fingerprint.
    #[must_use]
    pub const fn new(fingerprint: [u8; 32]) -> Self {
        Self(fingerprint)
    }

    /// Its bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

/// What a job asks, by a token of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commission {
    token: String,
    key: Option<Box<ResistantKey>>,
    ask: Ask,
    manifest: Option<Manifest>,
}

impl Commission {
    /// Writes `token | key | ask | manifest`.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_bytes(out, self.token.as_bytes())?;
        match &self.key {
            None => out.push(KEYLESS),
            Some(key) => {
                out.push(KEYED);
                put_key(out, key.key())?;
            }
        }
        put_ask(out, &self.ask)?;
        match &self.manifest {
            None => out.push(BARE),
            Some(manifest) => {
                out.push(LADEN);
                manifest.encode(out).map_err(io::Error::other)?;
            }
        }
        Ok(())
    }

    /// Reads what [`Commission::encode`] wrote off the front of `reader`.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            token: text(reader)?.to_owned(),
            key: match reader.read::<u8>()? {
                KEYLESS => None,
                KEYED => {
                    let key = ResistantKey::new(read_key(reader)?);
                    Some(Box::new(key.map_err(|_| DecodeError::Invalid)?))
                }
                other => return Err(DecodeError::Tag(other)),
            },
            ask: read_ask(reader)?,
            manifest: match reader.read::<u8>()? {
                BARE => None,
                LADEN => Some(Manifest::decode(reader)?),
                other => return Err(DecodeError::Tag(other)),
            },
        })
    }

    /// What `ask` says, of the version that `manifest` lists, by `token` as
    /// its service, or the machine, signed it. A machine shows its own `key`.
    #[must_use]
    pub fn new(token: String, key: Option<ResistantKey>, ask: Ask, manifest: Manifest) -> Self {
        Self {
            token,
            key: key.map(Box::new),
            ask,
            manifest: Some(manifest),
        }
    }

    /// What `ask` says, which is of no version, by `token` and `key` as
    /// [`Commission::new`] takes them.
    #[must_use]
    pub fn bare(token: String, key: Option<ResistantKey>, ask: Ask) -> Self {
        Self {
            token,
            key: key.map(Box::new),
            ask,
            manifest: None,
        }
    }

    /// The token, with the key that a machine showed.
    pub(super) fn token(&self) -> (&str, Option<&ResistantKey>) {
        (&self.token, self.key.as_deref())
    }

    /// What is asked by it.
    pub(super) const fn ask(&self) -> &Ask {
        &self.ask
    }

    /// What the version is made of, if it is of one.
    #[must_use]
    pub const fn manifest(&self) -> Option<&Manifest> {
        self.manifest.as_ref()
    }
}

/// A step in putting a version of an app that a job, or a machine with a key
/// of its own, may put. Nobody signs it but for the token: it says all that is
/// asked, and what comes after is checked against it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Delivery {
    /// The token, and what is asked by it. One to remove the app for a pull
    /// request does so at once; for a version, more is to come.
    Token(Box<Commission>),
    /// A part of the version that the token of this pass is for.
    Part(Pass, Packed),
    /// The version of this pass, whose parts are all there, is to be tried
    /// before it runs: a shard that has data it does not read refuses it, and
    /// then no shard of the space is to run it.
    Trial(Pass),
    /// The version of this pass, whose parts are all there, is to be put in
    /// place.
    Version(Pass),
    /// Every shard of the space runs the version of this pass by now: the app
    /// writes its data from then on in the newest format that the version
    /// knows.
    Format(Pass),
}

/// What a shard did with a [`Delivery`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Delivered {
    /// It took it: more is to come, if it is of a version.
    Taken,
    /// It was the last, and this came of the version.
    Applied(Applied),
    /// It did not take it, for this reason.
    Refused(Disallowed),
}

const TOKEN: u8 = 1;
const PART: u8 = 2;
const VERSION: u8 = 3;
const TRIAL: u8 = 4;
const FORMAT: u8 = 5;

const BARE: u8 = 0;
const LADEN: u8 = 1;

const KEYLESS: u8 = 0;
const KEYED: u8 = 1;

impl Delivery {
    /// Its bytes, as an [`Order::Deliver`](crate::Order::Deliver) holds them.
    ///
    /// # Errors
    ///
    /// When something is too long for its prefix.
    pub fn encode(&self) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        match self {
            Self::Token(commission) => {
                out.push(TOKEN);
                commission.encode(&mut out)?;
            }
            Self::Part(pass, packed) => {
                out.push(PART);
                out.extend_from_slice(&pass.0);
                put_bytes(&mut out, packed.bytes())?;
            }
            Self::Trial(pass) => put_step(&mut out, TRIAL, *pass),
            Self::Version(pass) => put_step(&mut out, VERSION, *pass),
            Self::Format(pass) => put_step(&mut out, FORMAT, *pass),
        }
        Ok(out)
    }

    /// Reads what [`Delivery::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When it is something else.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let delivery = match reader.read::<u8>()? {
            TOKEN => Self::Token(Box::new(Commission::decode(&mut reader)?)),
            PART => Self::Part(Pass(reader.read()?), Packed::kept(reader.bytes()?)),
            TRIAL => Self::Trial(Pass(reader.read()?)),
            VERSION => Self::Version(Pass(reader.read()?)),
            FORMAT => Self::Format(Pass(reader.read()?)),
            other => return Err(DecodeError::Tag(other)),
        };
        reader.finish()?;
        Ok(delivery)
    }
}

/// Appends the `tag` of a step that is told with its `pass` alone, and that.
fn put_step(out: &mut Vec<u8>, tag: u8, pass: Pass) {
    out.push(tag);
    out.extend_from_slice(&pass.0);
}

/// Reads a length-prefixed text off the front of `reader`.
pub(super) fn text<'r>(reader: &mut Reader<'r>) -> Result<&'r str, DecodeError> {
    std::str::from_utf8(reader.bytes()?).map_err(|_| DecodeError::Invalid)
}

/// Appends the text of `right`, length prefixed.
pub(super) fn put_right(out: &mut Vec<u8>, right: Right) -> io::Result<()> {
    put_bytes(out, right.to_string().as_bytes())
}

/// Reads what [`put_right`] wrote off the front of `reader`.
pub(super) fn read_right(reader: &mut Reader<'_>) -> Result<Right, DecodeError> {
    text(reader)?.parse().map_err(|_| DecodeError::Invalid)
}

/// Appends `publisher | right | body | files | turn u64`, the right as its
/// text, length prefixed.
fn put_ask(out: &mut Vec<u8>, ask: &Ask) -> io::Result<()> {
    out.extend_from_slice(ask.publisher().as_bytes());
    put_right(out, ask.right())?;
    out.extend_from_slice(ask.contents().body());
    out.extend_from_slice(ask.contents().files());
    out.extend_from_slice(&ask.turn().to_le_bytes());
    Ok(())
}

/// Reads what [`put_ask`] wrote off the front of `reader`.
fn read_ask(reader: &mut Reader<'_>) -> Result<Ask, DecodeError> {
    let publisher = PublisherId::new(reader.read()?);
    let right = read_right(reader)?;
    let contents = Contents::new(reader.read()?, reader.read()?);
    Ok(Ask::new(publisher, right, contents, reader.read()?))
}
