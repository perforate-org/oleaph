//! How many nodes answer the calls of an app that only read.

use std::collections::BTreeMap;
use std::str::FromStr;
use std::{fmt, io};

use oleaph_codec::{DecodeError, Reader};

use crate::command::app::AppName;

/// How many members of a Byzantine fault tolerant shard answer a call of an
/// app that only reads, when it comes to a node that keeps the shard.
///
/// Whoever asks a node over HTTP takes that node's word for the reply it
/// passes on. What more members running the call adds is that a fault of that
/// one node, such as damage to the data it keeps, does not go unnoticed. An
/// app that would rather have the speed goes without.
///
/// A client that is in no such node has the members agree, whatever an app
/// chose: it would take the word of one member that may lie.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Reads {
    /// Enough of them that one at least is honest, alike: the default.
    #[default]
    Agreed,
    /// The node that was asked, alone.
    OneNode,
}

/// Text that names no [`Reads`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
#[error("reads are `agreed` or `one-node`")]
pub struct BadReads;

impl FromStr for Reads {
    type Err = BadReads;

    fn from_str(name: &str) -> Result<Self, BadReads> {
        match name {
            "agreed" => Ok(Self::Agreed),
            "one-node" => Ok(Self::OneNode),
            _ => Err(BadReads),
        }
    }
}

/// `agreed` or `one-node`.
impl fmt::Display for Reads {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Agreed => "agreed",
            Self::OneNode => "one-node",
        })
    }
}

/// The tag of [`Reads::Agreed`].
const AGREED: u8 = 0;
/// The tag of [`Reads::OneNode`].
const ONE_NODE: u8 = 1;

impl Reads {
    /// Appends its tag.
    pub fn encode(self, out: &mut Vec<u8>) {
        out.push(match self {
            Self::Agreed => AGREED,
            Self::OneNode => ONE_NODE,
        });
    }

    /// Reads what [`Reads::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it is no such tag.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            AGREED => Ok(Self::Agreed),
            ONE_NODE => Ok(Self::OneNode),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// How many nodes answer the calls of each app that only read, for the apps
/// that chose another than [`Reads::Agreed`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Readings(BTreeMap<AppName, Reads>);

impl Readings {
    /// What `app` chose.
    pub(crate) fn of(&self, app: &AppName) -> Reads {
        self.0.get(app).copied().unwrap_or_default()
    }

    /// `app` chooses `reads`.
    pub(crate) fn choose(&mut self, app: &AppName, reads: Reads) {
        let _was = match reads {
            Reads::Agreed => self.0.remove(app),
            chosen @ Reads::OneNode => self.0.insert(app.clone(), chosen),
        };
    }

    /// Appends `count u32 | (app | reads u8)*`, in app name order.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        let count = u32::try_from(self.0.len()).map_err(io::Error::other)?;
        out.extend_from_slice(&count.to_le_bytes());
        self.0.iter().try_for_each(|(app, reads)| {
            app.encode(out).map_err(io::Error::other)?;
            reads.encode(out);
            Ok(())
        })
    }

    /// Reads what [`Readings::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut chosen: BTreeMap<AppName, Reads> = BTreeMap::new();
        for _ in 0..reader.read::<u32>()? {
            let (app, reads) = (AppName::decode(reader)?, Reads::decode(reader)?);
            let in_order = chosen
                .last_key_value()
                .is_none_or(|(before, _)| *before < app);
            if !in_order || reads == Reads::Agreed {
                return Err(DecodeError::Invalid);
            }
            let _new = chosen.insert(app, reads);
        }
        Ok(Self(chosen))
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader, put_bytes};

    use super::{BadReads, Readings, Reads};
    use crate::command::app::AppName;

    #[test]
    fn reads_are_as_they_show_and_as_they_are_written() {
        for (reads, name) in [(Reads::Agreed, "agreed"), (Reads::OneNode, "one-node")] {
            assert_eq!(reads.to_string(), name);
            assert_eq!(name.parse(), Ok(reads));
            let mut out = Vec::new();
            reads.encode(&mut out);
            assert_eq!(Reads::decode(&mut Reader::new(&out)), Ok(reads));
        }
        assert_eq!(Reads::default(), Reads::Agreed);
        assert_eq!("one".parse::<Reads>(), Err(BadReads));
        assert_eq!(
            Reads::decode(&mut Reader::new(&[2])),
            Err(DecodeError::Tag(2))
        );
    }

    fn named(name: &str) -> AppName {
        name.parse().unwrap()
    }

    #[test]
    fn an_app_s_reads_are_agreed_unless_it_chose_otherwise() {
        let mut readings = Readings::default();
        assert_eq!(readings.of(&named("shop")), Reads::Agreed);
        readings.choose(&named("shop"), Reads::OneNode);
        assert_eq!(readings.of(&named("shop")), Reads::OneNode);
        assert_eq!(readings.of(&named("cart")), Reads::Agreed, "another's");
        readings.choose(&named("shop"), Reads::Agreed);
        assert_eq!(readings, Readings::default(), "as if it never had");
    }

    #[test]
    fn choices_decode_only_in_order_and_never_the_default() {
        let read = |chosen: &[(&str, Reads)]| {
            let mut out = u32::try_from(chosen.len()).unwrap().to_le_bytes().to_vec();
            for (app, reads) in chosen {
                put_bytes(&mut out, app.as_bytes()).unwrap();
                reads.encode(&mut out);
            }
            Readings::decode(&mut Reader::new(&out)).map(|readings| (readings, out))
        };
        let one = Reads::OneNode;
        let (readings, written) = read(&[("cart", one), ("shop", one)]).unwrap();
        assert_eq!(readings.of(&named("shop")), one);
        let mut out = Vec::new();
        readings.encode(&mut out).unwrap();
        assert_eq!(out, written);
        for bad in [
            &[("shop", one), ("cart", one)][..],
            &[("shop", one), ("shop", one)],
            &[("shop", Reads::Agreed)],
        ] {
            assert_eq!(read(bad).err(), Some(DecodeError::Invalid), "{bad:?}");
        }
    }
}
