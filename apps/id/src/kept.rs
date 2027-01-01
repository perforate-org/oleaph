//! What the app keeps, as the values of its maps.

use oleaph_procedure::{Malformed, Value};
use serde::Serialize;
use serde::de::DeserializeOwned;

/// A value of a type of the app's own, kept as JSON.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Kept<T>(T);

impl<T> Kept<T> {
    /// `value`, to be kept.
    pub(crate) const fn new(value: T) -> Self {
        Self(value)
    }

    /// What was kept.
    pub(crate) fn into_inner(self) -> T {
        self.0
    }
}

impl<T: Serialize + DeserializeOwned + Send + Sync> Value for Kept<T> {
    fn to_bytes(&self) -> Vec<u8> {
        // Nothing kept here has a part that JSON has not.
        serde_json::to_vec(&self.0).unwrap_or_default()
    }

    fn from_bytes(bytes: Vec<u8>) -> Result<Self, Malformed> {
        serde_json::from_slice(&bytes)
            .map(Self)
            .map_err(|_| Malformed::Record)
    }
}
