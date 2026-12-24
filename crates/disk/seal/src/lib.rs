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

mod keyring;

pub use keyring::{Hidden, Keyring, Malformed, Unopened, Unsealable, new_key};
