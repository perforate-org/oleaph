//! What the console keeps in a node's directory: who operates the node, whom
//! it invited, and where it listens.
//!
//! ```text
//! <dir>/console/operators/<principal>    since when, in milliseconds since the Unix epoch
//! <dir>/console/invitations/<hash>       until when it is good, the same way
//! <dir>/console/address                  where the console listens
//! <dir>/console/history/                 what the node measured over the last day
//! ```
//!
//! Each fact is a file, so that a node that runs and a command beside it
//! agree on them: to end an operator's access, remove the operator's file.

use std::fs;
use std::io::{self, Write as _};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use oleaph_crypto::Principal;
use oleaph_storage::Deadline;
use oleaph_wal::disk;

use crate::history::History;
use crate::invitation::{Invitation, LASTS};

/// The folder of a node's own where its console keeps what it knows.
const CONSOLE: &str = "console";
/// The folder in it with a file for each operator.
const OPERATORS: &str = "operators";
/// The folder in it with a file for each invitation not used yet.
const INVITATIONS: &str = "invitations";
/// The folder in it with what the node measured.
const HISTORY: &str = "history";
/// The file in it that says where the console listens.
const ADDRESS: &str = "address";

/// What the console of one node keeps.
#[derive(Debug, Clone)]
pub struct Folder {
    dir: PathBuf,
}

/// Why an invitation made nobody an operator.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Unenrolled {
    /// It was used or it expired, or there never was one.
    #[error("this link was used or has expired: make a new one with `oleaph console`")]
    Spent,
    /// The node's directory could not be read or written.
    #[error(transparent)]
    Io(#[from] io::Error),
}

impl Folder {
    /// That of the node whose directory is `node`.
    #[must_use]
    pub fn of(node: &Path) -> Self {
        Self {
            dir: node.join(CONSOLE),
        }
    }

    /// A new invitation, good for [`LASTS`] from `now`. Those that are good
    /// no more are forgotten.
    ///
    /// # Errors
    ///
    /// When the folder cannot be read or written, or the system has no
    /// randomness.
    pub fn invite(&self, now: Deadline) -> io::Result<Invitation> {
        let dir = self.dir.join(INVITATIONS);
        disk::create_dir_all(&dir)?;
        for kept in fs::read_dir(&dir)? {
            let path = kept?.path();
            if read_moment(&path).is_ok_and(|until| until.has_passed(now)) {
                // Another command may have forgotten it just now.
                drop(disk::remove_file(&path));
            }
        }
        let invitation = Invitation::draw()?;
        write_moment(&dir, &invitation.hashed(), now.after(LASTS))?;
        Ok(invitation)
    }

    /// Makes `principal` an operator from `now` on, for `invitation`, which
    /// is good for nobody else after. An operator already is one, and uses
    /// no invitation up: a browser that heard no answer asks again.
    ///
    /// # Errors
    ///
    /// [`Unenrolled`].
    pub fn enrol(
        &self,
        principal: &Principal,
        invitation: &Invitation,
        now: Deadline,
    ) -> Result<(), Unenrolled> {
        if self.includes(principal)? {
            return Ok(());
        }
        let invitations = self.dir.join(INVITATIONS);
        let path = invitations.join(invitation.hashed());
        let until = read_moment(&path).map_err(spent)?;
        // Whoever removes it is the one it was good for.
        disk::remove_file(&path).map_err(spent)?;
        disk::sync_dir(&invitations)?;
        if until.has_passed(now) {
            return Err(Unenrolled::Spent);
        }
        let operators = self.dir.join(OPERATORS);
        disk::create_dir_all(&operators)?;
        write_moment(&operators, &principal.to_string(), now)?;
        Ok(())
    }

    /// Whether `principal` is an operator.
    ///
    /// # Errors
    ///
    /// When the folder cannot be read.
    pub fn includes(&self, principal: &Principal) -> io::Result<bool> {
        let path = self.dir.join(OPERATORS).join(principal.to_string());
        path.try_exists()
    }

    /// What the node measured over the last day.
    pub(crate) fn history(&self) -> History {
        History::at(self.dir.join(HISTORY))
    }

    /// Keeps that the console listens at `addr`.
    ///
    /// # Errors
    ///
    /// When the folder cannot be written.
    pub fn listens_at(&self, addr: SocketAddr) -> io::Result<()> {
        disk::create_dir_all(&self.dir)?;
        let path = self.dir.join(ADDRESS);
        disk::replace(&self.dir, &path, ADDRESS, |file| write!(file, "{addr}"))
    }

    /// Where the console listened as it last ran: nowhere, if it never did.
    ///
    /// # Errors
    ///
    /// When the folder cannot be read, or says no address.
    pub fn address(&self) -> io::Result<Option<SocketAddr>> {
        match fs::read_to_string(self.dir.join(ADDRESS)) {
            Ok(addr) => addr.trim().parse().map(Some).map_err(io::Error::other),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }
}

/// Why an invitation whose file met `error` makes nobody an operator.
fn spent(error: io::Error) -> Unenrolled {
    if error.kind() == io::ErrorKind::NotFound {
        Unenrolled::Spent
    } else {
        Unenrolled::Io(error)
    }
}

/// Writes `moment` to a file of `dir` called `name`, durably.
fn write_moment(dir: &Path, name: &str, moment: Deadline) -> io::Result<()> {
    let write = |file: &mut fs::File| write!(file, "{}", moment.millis());
    disk::replace(dir, &dir.join(name), ".new-", write)
}

/// The moment in the file `path`.
fn read_moment(path: &Path) -> io::Result<Deadline> {
    let millis = fs::read_to_string(path)?.trim().parse();
    millis.map(Deadline::from_millis).map_err(io::Error::other)
}
