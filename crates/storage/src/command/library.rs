//! What a body says of itself: the functions it registers, and its
//! procedures.
//!
//! A [`Library`], as `FUNCTION LOAD` reads one, names itself and registers
//! functions, which [`Call::function`] then runs one of. A [`Card`] says of
//! a procedure what it does, so that a question asked in words can be
//! answered by calling one: a reader picks a procedure by its card and fills
//! its arguments from the question.
//!
//! [`Call::function`]: super::call::Call::function

use oleaph_codec::{DecodeError, Reader, put_bytes};

use crate::error::{Error, Result};

/// A library: its name, its code, and the functions its code registers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Library {
    name: Vec<u8>,
    code: Vec<u8>,
    functions: Vec<Registered>,
}

/// A function a library registers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Registered {
    name: Vec<u8>,
    writes: Writes,
}

/// Whether a function may write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Writes {
    /// It may: `FCALL_RO` refuses it.
    May,
    /// It says it never does, with the flag `no-writes`.
    Never,
}

impl Registered {
    /// The function `name`, which `writes` or not.
    #[must_use]
    pub const fn new(name: Vec<u8>, writes: Writes) -> Self {
        Self { name, writes }
    }

    /// Its name.
    #[must_use]
    pub fn name(&self) -> &[u8] {
        &self.name
    }

    /// Whether it may write.
    #[must_use]
    pub const fn writes(&self) -> Writes {
        self.writes
    }
}

impl Library {
    /// The library `name` of `code`, which registers `functions`.
    #[must_use]
    pub const fn new(name: Vec<u8>, code: Vec<u8>, functions: Vec<Registered>) -> Self {
        Self {
            name,
            code,
            functions,
        }
    }

    /// Its name.
    #[must_use]
    pub fn name(&self) -> &[u8] {
        &self.name
    }

    /// Its code.
    #[must_use]
    pub fn code(&self) -> &[u8] {
        &self.code
    }

    /// The functions it registers, in the order it registers them.
    #[must_use]
    pub fn functions(&self) -> &[Registered] {
        &self.functions
    }

    /// The function of `name` it registers, if it does.
    #[must_use]
    pub fn function(&self, name: &[u8]) -> Option<&Registered> {
        self.functions.iter().find(|function| function.name == name)
    }

    /// `libraries` laid out as `count u32 | library*`, each library as
    /// `name | code | count u32 | (name | writes u8)*`, each name and the
    /// code length prefixed; `writes` is 0 for [`Writes::May`] and 1 for
    /// [`Writes::Never`].
    ///
    /// # Errors
    ///
    /// When there are too many, or a part is too long to prefix.
    pub fn encode_all(libraries: &[Self]) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        let count = u32::try_from(libraries.len()).map_err(|_| Error::BatchTooLarge)?;
        out.extend_from_slice(&count.to_le_bytes());
        for library in libraries {
            library.encode(&mut out)?;
        }
        Ok(out)
    }

    /// The libraries [`Library::encode_all`] laid out in `bytes`.
    ///
    /// # Errors
    ///
    /// When `bytes` holds no such libraries.
    pub fn decode_all(bytes: &[u8]) -> Result<Vec<Self>, DecodeError> {
        let mut reader = Reader::new(bytes);
        let mut libraries = Vec::new();
        for _ in 0..reader.read::<u32>()? {
            libraries.push(Self::decode(&mut reader)?);
        }
        reader.finish()?;
        Ok(libraries)
    }

    /// Appends itself as [`Library::encode_all`] lays each library out.
    fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        put_bytes(out, &self.name).map_err(Error::too_large)?;
        put_bytes(out, &self.code).map_err(Error::too_large)?;
        let count = u32::try_from(self.functions.len()).map_err(|_| Error::BatchTooLarge)?;
        out.extend_from_slice(&count.to_le_bytes());
        for function in &self.functions {
            put_bytes(out, &function.name).map_err(Error::too_large)?;
            out.push(match function.writes {
                Writes::May => MAY,
                Writes::Never => NEVER,
            });
        }
        Ok(())
    }

    /// Reads what [`Library::encode`] wrote.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let name = reader.bytes()?.to_vec();
        let code = reader.bytes()?.to_vec();
        let count = reader.read::<u32>()?;
        let mut functions = Vec::new();
        for _ in 0..count {
            let function = reader.bytes()?.to_vec();
            let writes = match reader.read::<u8>()? {
                MAY => Writes::May,
                NEVER => Writes::Never,
                other => return Err(DecodeError::Tag(other)),
            };
            functions.push(Registered {
                name: function,
                writes,
            });
        }
        Ok(Self {
            name,
            code,
            functions,
        })
    }
}

const MAY: u8 = 0;
const NEVER: u8 = 1;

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
    use super::Kind;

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
}
