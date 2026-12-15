//! What can go wrong between typed data and the bytes it is kept as.

use oleaph_shard::NamespaceId;

/// Why bytes are not the key or value a map's types say they are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Malformed {
    /// They end before the part they encode does.
    #[error("they end too soon")]
    Truncated,
    /// Bytes are left after the key's last part.
    #[error("bytes are left after the last part")]
    Trailing,
    /// A zero byte in an escaped part is followed by neither the end of
    /// the part nor an escaped zero.
    #[error("a zero byte is escaped wrongly")]
    Escape,
    /// The key does not start with its map's prefix.
    #[error("the key lies outside its map")]
    Outside,
    /// Text that is not UTF-8.
    #[error("text that is not UTF-8")]
    Utf8,
    /// A number that is not one in decimal, or does not fit its type.
    #[error("not an integer in decimal that fits")]
    Integer,
    /// A truth value that is neither 0 nor 1.
    #[error("not a truth value")]
    Truth,
}

/// Why a typed operation did not happen, or may not have.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// What the client said: no leader answered, the write may or may
    /// not have applied, a condition of a guarded batch did not hold
    /// ([`oleaph_storage::Abort::Failed`]), and the rest.
    #[error(transparent)]
    Client(#[from] oleaph_client::Error),
    /// What a key or value held is not what its map's types say.
    #[error("malformed: {0}")]
    Malformed(#[from] Malformed),
    /// A batch acts on maps of two namespaces, and a batch applies to
    /// one.
    #[error("a batch acts on {0} and {1}, and applies to one namespace")]
    TwoNamespaces(NamespaceId, NamespaceId),
}
