//! Where a node routes a question asked in words: to a call of a
//! procedure of the space's apps whose card answers it, to one that
//! needs more from the asker, or to none, when search answers it.
//!
//! ```text
//! routed = 0 abstained
//!        | 1 call bytes(app) bytes(procedure) count u32 bytes(prefix)* count u32 bytes(arg)*
//!        | 2 needs-input bytes(app) bytes(procedure) count u32 bytes(name)*
//! ```

use std::io;
use std::str::FromStr;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_storage::{Access, AppName, Call};

use crate::remote::{ROUTED, put_count};

/// The tag of [`Routed::Abstained`].
const ABSTAINED: u8 = 0;
/// The tag of [`Routed::Call`].
const CALL: u8 = 1;
/// The tag of [`Routed::NeedsInput`].
const NEEDS_INPUT: u8 = 2;

/// The most prefixes, arguments or missing names a routed question
/// carries.
const MOST_PARTS: u32 = 64;

/// Reads [`Call::Route`](crate::remote::Call::Route) after its tag: the
/// question, `bytes(question)`.
pub(in crate::remote) fn read_route(reader: &mut Reader<'_>) -> Result<String, DecodeError> {
    utf8(reader)
}

/// Where a node routed a question.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Routed {
    /// To this call of a procedure that only reads.
    Call(Chosen),
    /// To a procedure, once the asker gives what the question left out.
    NeedsInput(Asking),
    /// To no procedure: search answers it.
    Abstained,
}

impl Routed {
    /// Writes [`Reply::Routed`](crate::remote::Reply::Routed): its tag, then
    /// `routed`.
    pub(in crate::remote) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.push(ROUTED);
        match self {
            Self::Abstained => out.push(ABSTAINED),
            Self::Call(chosen) => {
                out.push(CALL);
                put_named(out, &chosen.app, &chosen.procedure)?;
                put_all(out, &chosen.prefixes)?;
                put_all(out, &chosen.args)?;
            }
            Self::NeedsInput(asking) => {
                out.push(NEEDS_INPUT);
                put_named(out, &asking.app, &asking.procedure)?;
                put_all(out, &asking.missing)?;
            }
        }
        Ok(())
    }

    /// Reads what [`Routed::encode`] wrote after its tag.
    pub(in crate::remote) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            ABSTAINED => Ok(Self::Abstained),
            CALL => {
                let (app, procedure) = read_named(reader)?;
                let prefixes = read_all(reader, |bytes| Ok(bytes.to_vec()))?;
                let args = read_all(reader, |bytes| Ok(bytes.to_vec()))?;
                Ok(Self::Call(Chosen {
                    app,
                    procedure,
                    prefixes,
                    args,
                }))
            }
            NEEDS_INPUT => {
                let (app, procedure) = read_named(reader)?;
                let missing = read_all(reader, text)?;
                Ok(Self::NeedsInput(Asking {
                    app,
                    procedure,
                    missing,
                }))
            }
            _ => Err(DecodeError::Invalid),
        }
    }
}

/// The call of a procedure that only reads, which a question goes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chosen {
    app: AppName,
    procedure: String,
    prefixes: Vec<Vec<u8>>,
    args: Vec<Vec<u8>>,
}

impl Chosen {
    /// The procedure `procedure` of `app`, reaching the keys under
    /// `prefixes`, given `args`.
    #[must_use]
    pub const fn new(
        app: AppName,
        procedure: String,
        prefixes: Vec<Vec<u8>>,
        args: Vec<Vec<u8>>,
    ) -> Self {
        Self {
            app,
            procedure,
            prefixes,
            args,
        }
    }

    /// The app whose procedure it calls.
    #[must_use]
    pub const fn app(&self) -> &AppName {
        &self.app
    }

    /// The procedure it calls.
    #[must_use]
    pub fn procedure(&self) -> &str {
        &self.procedure
    }

    /// The prefixes the call declares, as the procedure's card says.
    #[must_use]
    pub fn prefixes(&self) -> &[Vec<u8>] {
        &self.prefixes
    }

    /// Its arguments, in order, as the question gave them.
    #[must_use]
    pub fn args(&self) -> &[Vec<u8>] {
        &self.args
    }

    /// The call it is, which may only read: the shard checks it as any
    /// call of the app, so a route grants nothing a caller could not ask
    /// for itself.
    #[must_use]
    pub fn call(&self) -> Call {
        Call::app(
            self.app.clone(),
            self.procedure.clone().into_bytes(),
            self.prefixes.clone(),
            self.args.clone(),
        )
        .with_access(Access::Read)
    }
}

/// A procedure a question goes to once the asker gives what it left out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asking {
    app: AppName,
    procedure: String,
    missing: Vec<String>,
}

impl Asking {
    /// The procedure `procedure` of `app`, which needs the arguments
    /// `missing` names.
    #[must_use]
    pub const fn new(app: AppName, procedure: String, missing: Vec<String>) -> Self {
        Self {
            app,
            procedure,
            missing,
        }
    }

    /// The app whose procedure it would call.
    #[must_use]
    pub const fn app(&self) -> &AppName {
        &self.app
    }

    /// The procedure it would call.
    #[must_use]
    pub fn procedure(&self) -> &str {
        &self.procedure
    }

    /// The arguments the question left out or left unclear, by name.
    #[must_use]
    pub fn missing(&self) -> &[String] {
        &self.missing
    }
}

/// Writes the app and the procedure, each length prefixed.
pub(in crate::remote) fn put_named(
    out: &mut Vec<u8>,
    app: &AppName,
    procedure: &str,
) -> io::Result<()> {
    put_bytes(out, app.as_str().as_bytes())?;
    put_bytes(out, procedure.as_bytes())
}

/// Reads what [`put_named`] wrote.
pub(in crate::remote) fn read_named(
    reader: &mut Reader<'_>,
) -> Result<(AppName, String), DecodeError> {
    Ok((spelled(reader)?, utf8(reader)?))
}

/// Writes how many of `parts` there are, then each length prefixed.
pub(in crate::remote) fn put_all(out: &mut Vec<u8>, parts: &[impl AsRef<[u8]>]) -> io::Result<()> {
    put_count(out, parts.len())?;
    parts
        .iter()
        .try_for_each(|part| put_bytes(out, part.as_ref()))
}

/// Reads what [`put_all`] wrote, each part as `read` takes it.
pub(in crate::remote) fn read_all<T>(
    reader: &mut Reader<'_>,
    read: impl Fn(&[u8]) -> Result<T, DecodeError>,
) -> Result<Vec<T>, DecodeError> {
    let count = reader.read::<u32>()?;
    if count > MOST_PARTS {
        return Err(DecodeError::Invalid);
    }
    (0..count).map(|_| read(reader.bytes()?)).collect()
}

/// Length-prefixed bytes that are UTF-8.
pub(in crate::remote) fn utf8(reader: &mut Reader<'_>) -> Result<String, DecodeError> {
    text(reader.bytes()?)
}

/// Reads what is written as length prefixed text off the front of `reader`.
pub(in crate::remote) fn spelled<T: FromStr>(reader: &mut Reader<'_>) -> Result<T, DecodeError> {
    utf8(reader)?.parse().map_err(|_| DecodeError::Invalid)
}

/// `bytes` as UTF-8.
pub(in crate::remote) fn text(bytes: &[u8]) -> Result<String, DecodeError> {
    String::from_utf8(bytes.to_vec()).map_err(|_| DecodeError::Invalid)
}

#[cfg(test)]
mod tests {
    use oleaph_codec::Reader;
    use oleaph_storage::Access;

    use super::{Asking, Chosen, MOST_PARTS, Routed, read_route};
    use crate::remote::{Call, ROUTE};

    /// What follows the tag `out` starts with.
    fn after_tag(out: &[u8]) -> &[u8] {
        out.split_first().map_or(&[], |(_, rest)| rest)
    }

    fn round_trip(routed: &Routed) -> Routed {
        let mut out = Vec::new();
        routed.encode(&mut out).unwrap();
        Routed::decode(&mut Reader::new(after_tag(&out))).unwrap()
    }

    #[test]
    fn every_route_reads_back() {
        let app = "notes".parse().unwrap();
        let chosen = Chosen::new(
            app,
            "about".to_owned(),
            vec![b"note/".to_vec()],
            vec![b"tea".to_vec(), b"2".to_vec()],
        );
        let asking = Asking::new(
            chosen.app().clone(),
            "about".to_owned(),
            vec!["topic".to_owned()],
        );
        let most = (0..MOST_PARTS)
            .map(|arg| arg.to_le_bytes().to_vec())
            .collect();
        let full = Chosen::new(chosen.app().clone(), "about".to_owned(), Vec::new(), most);
        for routed in [
            Routed::Abstained,
            Routed::Call(chosen),
            Routed::Call(full),
            Routed::NeedsInput(asking),
        ] {
            assert_eq!(round_trip(&routed), routed);
        }
    }

    #[test]
    fn a_question_reads_back() {
        let mut out = Vec::new();
        Call::Route("what did I note about tea?".to_owned())
            .encode(&mut out)
            .unwrap();
        assert_eq!(out.first(), Some(&ROUTE));
        assert_eq!(
            read_route(&mut Reader::new(after_tag(&out))).unwrap(),
            "what did I note about tea?"
        );
    }

    #[test]
    fn a_chosen_call_only_reads_and_says_what_the_route_does() {
        let chosen = Chosen::new(
            "notes".parse().unwrap(),
            "about".to_owned(),
            vec![b"note/".to_vec()],
            vec![b"tea".to_vec()],
        );
        let call = chosen.call();
        assert_eq!(call.access(), Access::Read);
        assert_eq!(call.procedure_name(), Some(&b"about"[..]));
        assert_eq!(chosen.prefixes(), [b"note/".to_vec()]);
        assert_eq!(chosen.args(), [b"tea".to_vec()]);
    }

    #[test]
    fn what_no_route_writes_does_not_read() {
        // An unknown tag.
        assert!(Routed::decode(&mut Reader::new(&[9])).is_err());
        // An app name that is no app name.
        let mut bad = vec![1, 2, 0, 0, 0];
        bad.extend_from_slice(b"Up");
        bad.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert!(Routed::decode(&mut Reader::new(&bad)).is_err());
        // More arguments than a route carries.
        let mut over = vec![1, 1, 0, 0, 0, b'a', 1, 0, 0, 0, b'p'];
        over.extend_from_slice(&(MOST_PARTS + 1).to_le_bytes());
        assert!(Routed::decode(&mut Reader::new(&over)).is_err());
        // A missing name that is not UTF-8.
        let mut wrong = vec![
            2, 1, 0, 0, 0, b'a', 1, 0, 0, 0, b'p', 1, 0, 0, 0, 1, 0, 0, 0,
        ];
        wrong.push(0xff);
        assert!(Routed::decode(&mut Reader::new(&wrong)).is_err());
    }
}
