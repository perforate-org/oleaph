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

#[cfg(test)]
mod tests {
    use oleaph_logs::{Journal, Limits, Logs, Owner, Query};

    use super::complain;

    #[tokio::test]
    async fn what_went_wrong_is_noted_of_the_node_too() {
        let dir = tempfile::tempdir().unwrap();
        let logs = Logs::open(dir.path(), Limits::default()).unwrap();
        let _noting = Journal::open(&logs);
        complain("the bread is burnt").await.unwrap();
        let found = logs.find(&Owner::node(), &Query::last(1)).unwrap();
        let noted = found.entries().iter().map(|entry| entry.work().asked());
        assert_eq!(noted.collect::<Vec<_>>(), ["the bread is burnt"]);
    }
}
