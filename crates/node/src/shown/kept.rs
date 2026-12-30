//! What a node keeps on its disk of what it ran and was asked.

use std::io;
use std::path::Path;
use std::sync::Arc;

use oleaph_logs::Logs;
use oleaph_net::{Inbox, Quic, Replicas};
use oleaph_statements::Statements;
use tokio::task::JoinSet;

use super::logs::Answering;
use super::{logs, statements};

/// The logs of the apps that ran on a node and the statements it was asked,
/// whose last are written as this drops.
#[derive(Debug)]
pub struct Kept {
    /// What tends them: it stops before they are closed.
    tending: [JoinSet<()>; 2],
    /// They write to the logs as they close.
    statements: Arc<Statements>,
    logs: Arc<Logs>,
}

impl Kept {
    /// Those in `dir`, the directory of the node of this process, and what
    /// counts the statements.
    ///
    /// # Errors
    ///
    /// When they cannot be opened.
    pub fn open(dir: &Path) -> io::Result<(Self, Arc<Statements>)> {
        let logs = logs::open(dir)?;
        let kept = Self {
            tending: Default::default(),
            statements: statements::open(dir, &logs)?,
            logs,
        };
        let counting = Arc::clone(&kept.statements);
        Ok((kept, counting))
    }

    /// Writes down now and then what was counted, and removes the logs of what
    /// is gone, as the replicas that `inbox` reaches and `committees` tell:
    /// what answers those who ask for them, as `Answering::new` says.
    #[must_use]
    pub fn tend(&mut self, (inbox, quic): (Inbox, Quic), committees: &Replicas) -> Answering {
        self.tending = [
            logs::tidy(&self.logs, inbox.clone(), committees.clone()),
            statements::settle(&self.statements),
        ];
        let kept = (&self.logs, &self.statements);
        Answering::new(kept, (inbox, quic), committees.clone())
    }
}
