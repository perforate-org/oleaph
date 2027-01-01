//! Why a word that an app gave someone who signed in counts no more.

use oleaph_crypto::Signature;

/// Who says that a word counts no more.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Ending {
    /// The key that it lets speak, by this signature of its
    /// [farewell](oleaph_crypto::Word::farewell).
    Key(Box<Signature>),
    /// The app that gave it, among its keys.
    App,
}
