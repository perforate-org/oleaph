//! Libraries of functions, as `FUNCTION LOAD` reads them: a body that
//! names itself and registers functions, which [`Call::function`] then
//! runs one of.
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
