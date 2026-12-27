//! The claims of a token, once its key is known to have signed them.

use serde::de::DeserializeOwned;

/// Reads what is wanted out of the claims. Whatever is read must be there
/// once: serde refuses a field it reads twice.
pub(crate) fn told<T: DeserializeOwned>(claims: &[u8]) -> Option<T> {
    serde_json::from_slice(claims).ok()
}
