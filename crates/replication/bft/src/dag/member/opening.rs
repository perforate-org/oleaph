//! What a member finds on its disk as it starts, and what it makes of a disk
//! that lost some of it.
//!
//! A member that lost its journal does not know what it signed. It may have
//! sent others a block in the place of which it would make another, and two
//! of one round break the shard's safety once more than `f` members do so. So
//! it lets go of the key it signed them with before anything else
//! ([`Keyring::forfeit`]), and starts as one that comes anew: it takes the
//! blocks and the state from the others, and votes again once the committee
//! knows it by its next key.
//!
//! What is left of the damaged files stays in a directory beside them, until
//! the member votes again.
//!
//! [`Keyring::forfeit`]: super::Keyring::forfeit

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::thread;

use oleaph_wal::{Error, Options, disk, loss};

use super::consents::Consents;
use super::keyring::Voter;
use super::{BLOCKS, STATES, begins};
use crate::dag::{Config, Journal, Kept, Message};
use crate::replica::{Depot, Ledger, is_loss};
use crate::view::Epoch;

/// Where the files that lost something are kept, in the member's directory.
const DAMAGED: &str = "damaged";

/// What of a member's files lost something.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Spoilt {
    /// The journal.
    Blocks,
    /// The states: the journal goes on from one of them.
    States,
}

impl Spoilt {
    const ALL: [Self; 2] = [Self::Blocks, Self::States];

    /// The directories that are of no use then.
    const fn dirs(self) -> &'static [&'static str] {
        match self {
            Self::Blocks => &[BLOCKS],
            Self::States => &[BLOCKS, STATES],
        }
    }
}

/// Why a member does not start.
enum Failed {
    /// Its disk lost something.
    Lost(Spoilt, Error),
    /// Another reason, which may pass.
    Other(Error),
}

impl Failed {
    /// `error`, of opening the journal.
    fn blocks(error: Error) -> Self {
        let lost = match &error {
            Error::Corrupt { reason, .. } => reason.is_loss(),
            Error::Io(error) => loss::unread(error),
            _ => false,
        };
        if lost {
            Self::Lost(Spoilt::Blocks, error)
        } else {
            Self::Other(error)
        }
    }

    /// `error`, of reading the states.
    fn states(error: io::Error) -> Self {
        if is_loss(&error) {
            Self::Lost(Spoilt::States, error.into())
        } else {
            Self::Other(error.into())
        }
    }

    /// Only why.
    fn into_error(self) -> Error {
        match self {
            Self::Lost(_, error) | Self::Other(error) => error,
        }
    }
}

impl From<io::Error> for Failed {
    fn from(error: io::Error) -> Self {
        Self::Other(error.into())
    }
}

/// What a member starts with.
pub(super) struct Opening {
    pub(super) config: Config,
    pub(super) journal: Journal,
    pub(super) kept: Kept,
    pub(super) depot: Depot,
    pub(super) ledger: Ledger,
    pub(super) consents: Consents,
    /// What shows others the state its shard settled on.
    pub(super) shown: Option<Message>,
    /// What its disk lost, if it did.
    pub(super) lost: Option<String>,
}

impl Opening {
    /// What `voter`, which keeps its files in `dir`, starts with: `ledger`,
    /// or the state it kept last, and the blocks since. If the files lost
    /// something, it goes on without them, and does not vote for now.
    ///
    /// # Errors
    ///
    /// When a file cannot be read or written, but not because the disk lost
    /// what it held; or the keys cannot be written.
    pub(super) fn new(
        dir: &Path,
        options: &Options,
        voter: &mut Voter,
        ledger: &Ledger,
    ) -> oleaph_wal::Result<Self> {
        let mut lost = None;
        // One loss may hide another. What it set aside is not there to be
        // lost once more.
        for _ in Spoilt::ALL {
            match Self::whole(dir, options, voter, ledger) {
                Ok(opening) => {
                    if lost.is_none() && opening.config.key().is_some() {
                        discard(dir);
                    }
                    return Ok(Self { lost, ..opening });
                }
                Err(Failed::Lost(spoilt, error)) => {
                    voter.forfeit()?;
                    set_aside(dir, spoilt)?;
                    lost = lost.or_else(|| Some(error.to_string()));
                }
                Err(Failed::Other(error)) => return Err(error),
            }
        }
        let opening = Self::whole(dir, options, voter, ledger).map_err(Failed::into_error)?;
        Ok(Self { lost, ..opening })
    }

    /// The same, of files that lost nothing.
    fn whole(
        dir: &Path,
        options: &Options,
        voter: &mut Voter,
        ledger: &Ledger,
    ) -> Result<Self, Failed> {
        let (blocks, states) = (dir.join(BLOCKS), dir.join(STATES));
        // It makes its journal before it takes a key.
        if voter.is_seated() && !is_there(&blocks)? {
            let gone = io::Error::new(
                io::ErrorKind::NotFound,
                format!("{} is gone", blocks.display()),
            );
            return Err(Failed::Lost(Spoilt::Blocks, gone.into()));
        }
        if loss::is_spoilt(&states)? {
            let spoilt = format!("a file in {} lost a part", states.display());
            return Err(Failed::Lost(
                Spoilt::States,
                io::Error::other(spoilt).into(),
            ));
        }
        let (journal, kept) = Journal::open(blocks, options.clone()).map_err(Failed::blocks)?;
        // The epoch it sat in when it stopped is the one it sits in.
        let config = voter.enter(kept.handover())?;
        let depot = Depot::open(states).map_err(Failed::states)?;
        let opening = Self {
            config,
            journal,
            kept,
            depot,
            ledger: ledger.clone(),
            consents: Consents::default(),
            shown: None,
            lost: None,
        };
        opening.resumed().map_err(Failed::states)
    }

    /// The same, at the state it kept last, if it kept one.
    fn resumed(mut self) -> io::Result<Self> {
        let epoch = self.config.epoch();
        let fits = |framed: &[u8], shown: Option<&[u8]>| reached(epoch, framed, shown);
        let Some(found) = self.depot.find(fits)? else {
            let ledger = self.ledger.housed(&self.depot.keys())?;
            return Ok(Self { ledger, ..self });
        };
        if let Some((framed, shows)) = found.settled() {
            if let Some(base) = begins(framed).filter(|base| base.epoch() == epoch) {
                self.kept = self.kept.reaching(base);
            }
            self.shown = Some(Message::decode(shows).map_err(io::Error::other)?);
        }
        let newest = found.newest();
        let consents = Consents::kept(newest.framed());
        Ok(Self {
            consents,
            ledger: self.ledger.resume(newest)?,
            ..self
        })
    }
}

/// Whether a member that starts again in `epoch` had gone on to the state
/// `framed` holds, which `shown` shows to others: not if that is of a later
/// epoch, or the one that `epoch` ended with, which others handed it.
fn reached(epoch: Epoch, framed: &[u8], shown: Option<&[u8]>) -> bool {
    let is_later = begins(framed).is_some_and(|base| base.epoch() > epoch);
    let shown = shown.and_then(|shown| Message::decode(shown).ok());
    let is_next = matches!(shown, Some(Message::Succeeded(next)) if next.epoch() > epoch);
    !is_later && !is_next
}

/// Whether anything is in `dir`.
fn is_there(dir: &Path) -> io::Result<bool> {
    match fs::read_dir(dir) {
        Ok(mut entries) => Ok(entries.next().is_some()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// Moves what is of no use since `spoilt` into the directory of what lost
/// something, in `dir`, in the place of what is there.
fn set_aside(dir: &Path, spoilt: Spoilt) -> io::Result<()> {
    let damaged = dir.join(DAMAGED);
    disk::create_dir_all(&damaged)?;
    for name in spoilt.dirs() {
        let (from, to) = (dir.join(name), damaged.join(name));
        if !from.exists() {
            continue;
        }
        if to.exists() {
            disk::remove_dir_all(&to)?;
        }
        disk::rename(&from, &to)?;
    }
    disk::sync_dir(&damaged)?;
    disk::sync_dir(dir)
}

/// Removes what [`set_aside`] kept in `dir`, on a thread of its own: it may
/// be large, and nothing waits for it.
pub(super) fn discard(dir: &Path) {
    let damaged: PathBuf = dir.join(DAMAGED);
    if damaged.exists() {
        // Kept until the next time if that fails.
        let remove = move || disk::remove_dir_all(&damaged);
        let _removing = thread::Builder::new()
            .name("oleaph-bft-damaged".to_owned())
            .spawn(remove);
    }
}
