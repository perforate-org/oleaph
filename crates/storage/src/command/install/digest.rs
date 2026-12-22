//! The digest that names a script, or the body of a version of an app.

/// A script's digest, or that of an app's body: SHA-1 of it, as Redis
/// names scripts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Digest([u8; 20]);

impl Digest {
    /// The digest of these bytes.
    #[must_use]
    pub const fn new(bytes: [u8; 20]) -> Self {
        Self(bytes)
    }

    /// The digest of `body`.
    #[must_use]
    pub fn of(body: &[u8]) -> Self {
        Self(sha1_smol::Sha1::from(body).digest().bytes())
    }

    /// Its bytes.
    #[must_use]
    pub const fn bytes(&self) -> &[u8; 20] {
        &self.0
    }

    /// Its bytes in lower case hexadecimal, as Redis writes it.
    #[must_use]
    pub fn hex(&self) -> String {
        self.0
            .iter()
            .fold(String::with_capacity(40), |mut out, byte| {
                for nibble in [byte >> 4, byte & 0x0F] {
                    out.push(char::from_digit(u32::from(nibble), 16).unwrap_or('0'));
                }
                out
            })
    }
}
