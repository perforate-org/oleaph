//! Keys whose bytes sort as their values do.
//!
//! A map's key is kept as bytes after its map's prefix, and the shard
//! orders keys by those bytes. So every [`KeyPart`] is encoded to keep
//! order: `a < b` exactly when `a`'s bytes sort before `b`'s, and a range
//! of typed keys is a range of bytes. The parts are also self-delimiting,
//! no part's bytes being a prefix of another's, so a tuple of parts
//! encodes as its parts one after another and sorts as tuples do:
//!
//! - unsigned integers, big-endian at their full width;
//! - signed integers, big-endian with the sign bit flipped, so negative
//!   ones come first;
//! - `bool`, one byte, 0 or 1;
//! - `String` and `Vec<u8>`, their bytes with each zero byte escaped as
//!   `00 FF`, then `00 01` to end them, so that a string sorts before
//!   every longer one it begins.
//!
//! [`Raw`] is the exception: its bytes are the key, unescaped, as a
//! Redis key is. It is a [`Key`] but no [`KeyPart`], so it stands alone
//! and never inside a tuple, where it could not tell where it ends.

use crate::error::Malformed;

/// The zero byte escapes are made of.
const ZERO: u8 = 0x00;
/// After [`ZERO`] in an escaped part: the zero byte itself.
const ESCAPED_ZERO: u8 = 0xFF;
/// After [`ZERO`] in an escaped part: the end of the part.
const END: u8 = 0x01;

/// Reads the parts of a key, one after another.
#[derive(Debug, Clone)]
pub struct KeyReader<'bytes> {
    rest: &'bytes [u8],
}

impl<'bytes> KeyReader<'bytes> {
    /// Reads `bytes` from their start.
    #[must_use]
    pub const fn new(bytes: &'bytes [u8]) -> Self {
        Self { rest: bytes }
    }

    /// The next `N` bytes.
    ///
    /// # Errors
    ///
    /// [`Malformed::Truncated`] when fewer are left.
    pub fn take<const N: usize>(&mut self) -> Result<[u8; N], Malformed> {
        let (head, rest) = self
            .rest
            .split_first_chunk::<N>()
            .ok_or(Malformed::Truncated)?;
        self.rest = rest;
        Ok(*head)
    }

    /// The bytes that are left.
    #[must_use]
    pub const fn rest(&self) -> &'bytes [u8] {
        self.rest
    }

    /// Whether every byte was read.
    #[must_use]
    pub const fn is_done(&self) -> bool {
        self.rest.is_empty()
    }
}

/// A part of a key: encoded so that its bytes sort as it does, and so
/// that a reader can tell where it ends. See the module docs.
pub trait KeyPart: Sized + Send + Sync {
    /// Appends its bytes to `out`.
    fn put(&self, out: &mut Vec<u8>);

    /// Reads one from `reader`, which is left after it.
    ///
    /// # Errors
    ///
    /// When the bytes are not one.
    fn read(reader: &mut KeyReader<'_>) -> Result<Self, Malformed>;
}

/// A whole key of a map: every [`KeyPart`], and [`Raw`] bytes.
pub trait Key: Sized + Send + Sync {
    /// Appends its bytes to `out`.
    fn encode(&self, out: &mut Vec<u8>);

    /// The key `bytes` encode, all of them.
    ///
    /// # Errors
    ///
    /// When the bytes are not one key, or bytes are left after it.
    fn decode(bytes: &[u8]) -> Result<Self, Malformed>;
}

impl<T: KeyPart> Key for T {
    fn encode(&self, out: &mut Vec<u8>) {
        self.put(out);
    }

    fn decode(bytes: &[u8]) -> Result<Self, Malformed> {
        let mut reader = KeyReader::new(bytes);
        let key = Self::read(&mut reader)?;
        if reader.is_done() {
            Ok(key)
        } else {
            Err(Malformed::Trailing)
        }
    }
}

/// Bytes that are a whole key as they are, unescaped: what a Redis client
/// names a key with. See the module docs.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Raw(Vec<u8>);

impl Raw {
    /// The key `bytes`.
    #[must_use]
    pub fn new(bytes: impl Into<Vec<u8>>) -> Self {
        Self(bytes.into())
    }

    /// Its bytes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// Its bytes, owned.
    #[must_use]
    pub fn into_bytes(self) -> Vec<u8> {
        self.0
    }
}

impl Key for Raw {
    fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.0);
    }

    fn decode(bytes: &[u8]) -> Result<Self, Malformed> {
        Ok(Self(bytes.to_vec()))
    }
}

/// Appends `bytes` escaped, then the end of the part.
pub(crate) fn put_escaped(bytes: &[u8], out: &mut Vec<u8>) {
    for &byte in bytes {
        if byte == ZERO {
            out.extend_from_slice(&[ZERO, ESCAPED_ZERO]);
        } else {
            out.push(byte);
        }
    }
    out.extend_from_slice(&[ZERO, END]);
}

/// Reads an escaped part up to its end.
fn read_escaped(reader: &mut KeyReader<'_>) -> Result<Vec<u8>, Malformed> {
    let mut bytes = Vec::new();
    loop {
        let [byte] = reader.take::<1>()?;
        if byte != ZERO {
            bytes.push(byte);
            continue;
        }
        match reader.take::<1>()? {
            [ESCAPED_ZERO] => bytes.push(ZERO),
            [END] => return Ok(bytes),
            [_] => return Err(Malformed::Escape),
        }
    }
}

impl KeyPart for Vec<u8> {
    fn put(&self, out: &mut Vec<u8>) {
        put_escaped(self, out);
    }

    fn read(reader: &mut KeyReader<'_>) -> Result<Self, Malformed> {
        read_escaped(reader)
    }
}

impl KeyPart for String {
    fn put(&self, out: &mut Vec<u8>) {
        put_escaped(self.as_bytes(), out);
    }

    fn read(reader: &mut KeyReader<'_>) -> Result<Self, Malformed> {
        Self::from_utf8(read_escaped(reader)?).map_err(|_| Malformed::Utf8)
    }
}

impl KeyPart for bool {
    fn put(&self, out: &mut Vec<u8>) {
        out.push(u8::from(*self));
    }

    fn read(reader: &mut KeyReader<'_>) -> Result<Self, Malformed> {
        match reader.take::<1>()? {
            [0] => Ok(false),
            [1] => Ok(true),
            [_] => Err(Malformed::Truth),
        }
    }
}

/// Nothing: the key of a map that holds one entry. It is no bytes.
impl KeyPart for () {
    fn put(&self, _out: &mut Vec<u8>) {}

    fn read(_reader: &mut KeyReader<'_>) -> Result<Self, Malformed> {
        Ok(())
    }
}

/// Unsigned integers: big-endian at full width.
macro_rules! unsigned {
    ($($ty:ty),*) => {$(
        impl KeyPart for $ty {
            fn put(&self, out: &mut Vec<u8>) {
                out.extend_from_slice(&self.to_be_bytes());
            }

            fn read(reader: &mut KeyReader<'_>) -> Result<Self, Malformed> {
                Ok(Self::from_be_bytes(reader.take()?))
            }
        }
    )*};
}

unsigned!(u8, u16, u32, u64, u128);

/// Signed integers: big-endian with the sign bit flipped.
macro_rules! signed {
    ($($ty:ty),*) => {$(
        impl KeyPart for $ty {
            fn put(&self, out: &mut Vec<u8>) {
                let flipped = self.cast_unsigned() ^ Self::MIN.cast_unsigned();
                out.extend_from_slice(&flipped.to_be_bytes());
            }

            fn read(reader: &mut KeyReader<'_>) -> Result<Self, Malformed> {
                let flipped = <$ty>::from_be_bytes(reader.take()?).cast_unsigned();
                Ok((flipped ^ Self::MIN.cast_unsigned()).cast_signed())
            }
        }
    )*};
}

signed!(i8, i16, i32, i64, i128);

/// Tuples of parts: their parts in order.
macro_rules! tuple {
    ($($name:ident),+) => {
        impl<$($name: KeyPart),+> KeyPart for ($($name,)+) {
            fn put(&self, out: &mut Vec<u8>) {
                #[expect(non_snake_case, reason = "the names are the tuple's type parameters")]
                let ($($name,)+) = self;
                $($name.put(out);)+
            }

            fn read(reader: &mut KeyReader<'_>) -> Result<Self, Malformed> {
                Ok(($($name::read(reader)?,)+))
            }
        }
    };
}

tuple!(A, B);
tuple!(A, B, C);
tuple!(A, B, C, D);

#[cfg(test)]
mod tests;
