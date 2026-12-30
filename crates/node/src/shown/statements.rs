//! How often each statement was asked of the node, kept on its disk.

use std::io;
use std::path::Path;
use std::sync::{Arc, Weak};
use std::time::Duration;

use oleaph_logs::Logs;
use oleaph_statements::Statements;
use tokio::io::AsyncWriteExt as _;
use tokio::task::JoinSet;

/// Where they lie, within the directory of a node.
const STATEMENTS: [&str; 2] = ["logs", "statements"];
/// How often what was counted is written down.
const EVERY: Duration = Duration::from_secs(60);

/// The statements in `dir`, the directory of a node, of which those that are
/// slow or fail are written to `logs` too.
///
/// # Errors
///
/// When they cannot be opened.
pub(super) fn open(dir: &Path, logs: &Arc<Logs>) -> io::Result<Arc<Statements>> {
    let dir = dir.join(STATEMENTS.join("/"));
    Ok(Arc::new(Statements::open(&dir, logs)?))
}

/// Has what `statements` counted written down every minute, until they or what
/// this gives are dropped.
#[must_use]
pub(super) fn settle(statements: &Arc<Statements>) -> JoinSet<()> {
    let (statements, mut task) = (Arc::downgrade(statements), JoinSet::new());
    let _started = task.spawn(settling(statements));
    task
}

async fn settling(statements: Weak<Statements>) {
    let mut minutes = tokio::time::interval(EVERY);
    // The first is over at once, and there is nothing to write down yet.
    let _now = minutes.tick().await;
    loop {
        let _minute = minutes.tick().await;
        let Some(statements) = statements.upgrade() else {
            return;
        };
        let settled = tokio::task::spawn_blocking(move || statements.settle()).await;
        if let Ok(Err(error)) = settled {
            let told = format!("oleaph: the statements that were counted: {error}\n");
            drop(tokio::io::stderr().write_all(told.as_bytes()).await);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use oleaph_logs::{Limits, Logs};

    use super::{EVERY, STATEMENTS, open, settle};

    #[tokio::test(start_paused = true)]
    async fn what_was_counted_is_written_down_each_minute_until_it_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let logs = Arc::new(Logs::open(dir.path(), Limits::default()).unwrap());
        let statements = open(dir.path(), &logs).unwrap();
        let mut task = settle(&statements);
        let written = || {
            let files = std::fs::read_dir(dir.path().join(STATEMENTS.join("/")));
            files.unwrap().count()
        };
        tokio::time::sleep(EVERY / 2).await;
        assert_eq!(written(), 0);
        tokio::time::sleep(EVERY).await;
        assert!(written() > 0);
        drop(statements);
        task.join_next().await.unwrap().unwrap();
    }
}
