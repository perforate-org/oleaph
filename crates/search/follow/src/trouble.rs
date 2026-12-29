//! What keeps a table from being followed.

use std::io;

/// The kind of refusal that says that somebody uses it (`object_in_use`).
pub(crate) const IN_USE: &str = "55006";

/// Why a table is not followed now. It is tried again after a while, as most
/// of these end, by themselves or by somebody's hand.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Trouble {
    /// The database is not reached, or the connection ended.
    #[error("the database is not reached: {0}")]
    Io(#[from] io::Error),
    /// The database asks for a password that the address has none of, or
    /// for a proof that is not known here.
    #[error("the database asks for {0}")]
    Entry(&'static str),
    /// TLS cannot be set up.
    #[error("TLS: {0}")]
    Tls(#[from] rustls::Error),
    /// The database refuses.
    #[error("the database answers: {message} ({code})")]
    Refused {
        /// The kind of refusal, five characters (`SQLSTATE`).
        code: String,
        /// What it says.
        message: String,
    },
    /// The database refuses as somebody uses what is asked for, such as the
    /// slot.
    #[error("the database answers: {0} ({code})", code = IN_USE)]
    Held(String),
    /// It sent what is not known here.
    #[error("the database sent {0}, which was not expected")]
    Unexpected(&'static str),
    /// A row cannot be written as JSON.
    #[error("a row as JSON: {0}")]
    Json(#[from] serde_json::Error),
    /// It cannot be followed as it is, which only its owner can change.
    #[error("{0}")]
    Unfit(String),
    /// What keeps the documents failed.
    #[error("the index: {0}")]
    Shelf(String),
}
