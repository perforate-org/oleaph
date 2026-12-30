//! What a node keeps on its disk of what it ran and was asked.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use oleaph_logs::{Journal, Logs};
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
    tending: [JoinSet<()>; 3],
    /// They write to the logs as they close.
    statements: Arc<Statements>,
    logs: Arc<Logs>,
    /// The directory of the node.
    dir: PathBuf,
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
            dir: dir.to_owned(),
        };
        let counting = Arc::clone(&kept.statements);
        Ok((kept, counting))
    }

    /// Where what happens to the node is noted, and what goes wrong in this
    /// process from now on.
    #[must_use]
    pub fn journal(&self) -> Journal {
        Journal::open(&self.logs)
    }

    /// Writes down now and then what was counted, and removes the logs of what
    /// is gone, or the oldest when the disk is about to be full, as the
    /// replicas that `inbox` reaches and `committees` tell:
    /// what answers those who ask for them, as `Answering::new` says.
    #[must_use]
    pub fn tend(&mut self, (inbox, quic): (Inbox, Quic), committees: &Replicas) -> Answering {
        self.tending = [
            logs::tidy(&self.logs, inbox.clone(), committees.clone()),
            logs::make_room(&self.logs, self.dir.clone()),
            statements::settle(&self.statements),
        ];
        let kept = (&self.logs, &self.statements);
        Answering::new(kept, (inbox, quic), committees.clone())
    }
}
