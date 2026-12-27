//! Files sealed so that whoever keeps them, such as the owner of a bucket,
//! can neither read them nor change them unseen.
//!
//! A [`Keyring`] holds secrets of 32 bytes. Each file gets a key of its own,
//! that HKDF-SHA512 derives from a secret, 32 random bytes and the place the
//! file is put at, and is encrypted under it with AES-256-GCM. The same
//! derivation gives 32 bytes that commit to the key, so that no file opens
//! as two things under two keys. That is the committing suite of the AWS
//! Encryption SDK, with the place added: a file moved to another place does
//! not open there (Backendal et al., CCS 2024, on what cloud storage gets
//! wrong without it).
//!
//! ```text
//! magic [u8; 4] | version u16 | salt [u8; 32] | commitment [u8; 32]
//!     | ciphertext | tag [u8; 16]
//! ```
//!
//! A name that is the hash of what it names tells that to whoever can guess
//! the contents. [`Keyring::hide`] seals such a hash too, with AES Key Wrap
//! (RFC 3394), which gives the same bytes for the same hash: what is kept
//! once stays so.
//!
//! What stays seen: how long a file is, when it was put, and all of its
//! place but the hash. Whoever keeps the files can also put back an older
//! one at the same place, or remove them.
//!
//! Secrets that are lost leave every file closed for good. A
//! [`RecoveryKey`], kept offline whole or in shares, guards against that:
//! the ring holds the half of it that only closes, and with that seals
//! [copies](Keyring::copies) of its secrets, which can lie beside the files.

mod hex;
mod keyring;
mod recovery;
mod split;

pub use keyring::{Hidden, Keyring, Malformed, new_key};
pub use recovery::{Copy, RecoveryKey, Unrecovered};
pub use split::{Split, Unsplit};

/// The folder of a [`Vault`](oleaph_vault::Vault) that the sealed copies of
/// secrets lie in: see [`Keyring::leave_copies`].
pub const COPIES: &str = "recovery";

/// How many bytes longer than its contents a sealed file is.
pub const OVERHEAD: usize = keyring::HEAD.len() + keyring::SALT + keyring::COMMITMENT + 16;

/// How long every secret is.
const SECRET: usize = 32;

/// What the line of a recovery key's closing half starts with.
const RECOVERY: &str = "recovery";

/// The system gave no randomness, or the contents are too long.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("could not be sealed")]
#[non_exhaustive]
pub struct Unsealable;

/// Why a file does not open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unopened {
    /// It does not start as a sealed file does.
    #[error("not a sealed file")]
    Unsealed,
    /// No secret of the ring sealed it at this place.
    #[error("sealed with another key, or for another place")]
    Foreign,
    /// It is not as it was sealed.
    #[error("changed since it was sealed")]
    Changed,
}
