//! What a node that runs tells its operator went wrong.

use std::io;

use oleaph_logs::wrong;
use tokio::io::AsyncWriteExt as _;

/// Tells on stderr that `what` went wrong, and notes it among what happened to
/// the node.
///
/// # Errors
///
/// When stderr takes nothing.
pub async fn complain(what: &str) -> io::Result<()> {
    wrong(what);
    let told = format!("oleaph: {what}\n");
    tokio::io::stderr().write_all(told.as_bytes()).await
}
