//! Who a client is.

use std::io;
use std::path::PathBuf;

use oleaph_crypto::{KeyPurpose, NodeSecret, VerifyingKey};

use crate::secret::{SecretFile, SecretText};

/// Who a client is: where its secret is kept.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum Identity {
    /// In a directory of its own, made when there is none. It also keeps there
    /// how far it followed the committees of its charters.
    Dir(PathBuf),
    /// Nowhere here: whoever runs the client gives it.
    Text(SecretText),
}

impl Identity {
    /// The public key a node lets it in by.
    ///
    /// # Errors
    ///
    /// When the secret can be neither read nor made.
    pub fn key(&self) -> io::Result<VerifyingKey> {
        Ok(self.secret()?.public_key(KeyPurpose::Transport))
    }

    pub(crate) fn secret(&self) -> io::Result<NodeSecret> {
        match self {
            Self::Dir(dir) => Ok(SecretFile::of_node(dir).load_or_create()?.0),
            Self::Text(text) => Ok(text.secret()),
        }
    }
}
