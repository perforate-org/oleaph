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

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use oleaph_beacon::{Dealer, HANDS};
use oleaph_codec::DecodeError;
use oleaph_consensus::NodeId;
use oleaph_feed::Recorder;
use oleaph_wal::{Error, Options, disk, loss};

use super::apart::{Applier, Nobody, pouring};
use super::archive::{Archive, Lending};
use super::consents::{Consents, Posts};
use super::eras::{Ahead, Eras, Tracks};
use super::keyring::{Keyring, Voter};
use super::runner::{Due, Reached, Runner};
use super::{Applying, BLOCKS, CHANGES, ERAS, Holding, Member, STATES, begins};
use crate::checkpoint::Height;
use crate::committee::Domain;
use crate::dag::sync::{Asked, Overdue, Stash, Staying, Transfer};
use crate::dag::{Applied, Attested, Event, Handover, Reach, Waits};
use crate::dag::{Config, Journal, Kept, Message};
use crate::order::Drawing;
use crate::replica::{Depot, Ledger, is_loss};
use crate::view::{Epoch, Time};

/// Where the files that lost something are kept, in the member's directory.
const DAMAGED: &str = "damaged";

/// What of a member's files lost something.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Spoilt {
    /// The journal.
    Blocks,
    /// The states: the journal goes on from one of them.
    States,
    /// Its shares of the random values to come.
    Shares,
}

impl Spoilt {
    const ALL: [Self; 3] = [Self::Blocks, Self::States, Self::Shares];

    /// The directories that are of no use then.
    const fn dirs(self) -> &'static [&'static str] {
        match self {
            Self::Blocks => &[BLOCKS],
            Self::States => &[BLOCKS, STATES],
            Self::Shares => &[HANDS],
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
    /// `error`, of restart the journal.
    fn blocks(error: Error) -> Self {
        let is_part = matches!(&error, Error::Corrupt { reason, .. } if reason.is_loss());
        let is_unread = matches!(&error, Error::Io(error) if loss::unread(error));
        if is_part || is_unread {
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

    /// `error`, of reading its shares of the random values to come.
    fn shares(error: io::Error) -> Self {
        let inner = error.get_ref().and_then(|inner| inner.downcast_ref());
        let is_part = inner.is_some_and(|inner: &DecodeError| loss::misread(*inner));
        if is_part || loss::unread(&error) {
            Self::Lost(Spoilt::Shares, error.into())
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

/// What a member finds on its disk, and starts with.
pub struct Restart {
    dir: PathBuf,
    /// The committee the shard started with, as far as the member knew.
    founded: Domain,
    keyring: Keyring,
    files: Files,
    /// Its part in the random values of heights.
    dealer: Dealer<Due>,
    /// What its disk lost, if it did.
    lost: Option<String>,
}

/// What a member's files hold.
struct Files {
    config: Config,
    journal: Journal,
    kept: Kept,
    depot: Depot,
    ledger: Ledger,
    consents: Consents,
    /// What shows others the state its shard settled on.
    shown: Option<Message>,
}

impl fmt::Debug for Restart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Restart")
            .field("dir", &self.dir)
            .field("lost", &self.lost)
            .finish_non_exhaustive()
    }
}

impl Restart {
    /// What the member `voter` starts with, which keeps what it writes down in
    /// `dir`, which it creates when there is none: `ledger`, the state before
    /// the first height or one the member's node kept, or else the state it
    /// kept at its last checkpoint, and the blocks it wrote down since. If its
    /// disk lost some of that, it goes on without them, and does not vote for
    /// now ([`Member::lost`]).
    ///
    /// # Errors
    ///
    /// When a file cannot be read or written, but not because the disk lost
    /// what it held; or the keys cannot be written.
    pub fn new(
        dir: impl Into<PathBuf>,
        options: &Options,
        mut voter: Voter,
        ledger: &Ledger,
    ) -> oleaph_wal::Result<Self> {
        let dir = dir.into();
        let mut lost = None;
        // One loss may hide another. What it set aside is not there to be
        // lost once more, so there are no more turns than files to lose.
        for _ in Spoilt::ALL {
            match found(&dir, options, &mut voter, ledger) {
                Ok(found) => return Ok(Self::of(dir, voter, found, lost)),
                Err(Failed::Lost(spoilt, error)) => {
                    voter.forfeit()?;
                    set_aside(&dir, spoilt)?;
                    lost = lost.or_else(|| Some(error.to_string()));
                }
                Err(Failed::Other(error)) => return Err(error),
            }
        }
        let found = found(&dir, options, &mut voter, ledger).map_err(Failed::into_error)?;
        Ok(Self::of(dir, voter, found, lost))
    }

    /// What `voter` starts with, whose files in `dir` hold `found` since they
    /// lost what `lost` tells, if something.
    fn of(dir: PathBuf, voter: Voter, found: Found, lost: Option<String>) -> Self {
        let (files, dealer) = found;
        if lost.is_none() && files.config.key().is_some() {
            discard(&dir);
        }
        Self {
            dir,
            founded: voter.domain(),
            keyring: voter.into_keyring(),
            files,
            dealer,
            lost,
        }
    }

    /// The member that starts with it, and asks again for what does not come
    /// within `beat`.
    ///
    /// # Errors
    ///
    /// When it cannot read or write how its epochs began.
    pub fn member(self, beat: Duration) -> oleaph_wal::Result<Member> {
        let Self {
            dir,
            founded,
            keyring,
            files,
            dealer,
            lost,
        } = self;
        let Files {
            config,
            journal,
            kept,
            depot,
            ledger,
            consents,
            shown,
        } = files;
        let eras = Eras::open(dir.join(ERAS))?;
        // The consensus learns of the ledger it starts again with: it
        // may commit no height again that would tell it.
        let said = Applied::new(ledger.height(), ledger.attested());
        let due = (ledger.height() > Height::ZERO)
            .then(|| Event::Applied(Attested::new(said, Applied::NONE)));
        let vouchers = config.vouchers().clone();
        let left = |handover: &Handover| !handover.seats(config.node());
        let handover = kept.handover().cloned();
        let retired = handover.as_ref().filter(|handover| left(handover));
        let retired = retired.map(Handover::epoch);
        let closing = kept.closing().cloned();
        let core = kept.recover(config.clone());
        let node = core.node();
        let others = vouchers.committee().members();
        let others: Vec<NodeId> = others.filter(|other| other.ne(&node)).collect();
        // A member holds its own blocks and all they reach: what this
        // one kept of each of the others, it need not show that one.
        let mut reach = Reach::default();
        let held = core.holds().into_iter();
        let last = held.filter_map(|(author, round)| core.made(author, round).next());
        for (_, block) in last.filter(|(_, block)| others.contains(&block.header().author())) {
            reach.heard(&core, block.header().author(), block);
        }
        let (course, reached) = (ledger.course(), Reached::by(&ledger));
        let (_, running) = ledger.bearing();
        let (trust, keeping) = (ledger.trusted().clone(), ledger.keeping());
        let archive = Archive::new(depot, shown);
        let lending = Lending::new(archive.offered().cloned());
        let runner = Runner::new(ledger, archive, consents, config.clone());
        let holding = Holding::new(runner, Recorder::at(dir.join(CHANGES)));
        let at_once = (Applying::AtOnce, config.node());
        let applier = Applier::new(at_once, holding.clone(), Arc::new(Nobody));
        let mut member = Member {
            founded,
            others,
            core,
            journal,
            course,
            handed: (reached.applied().height(), reached.time()),
            reached,
            unshown: None,
            lending,
            trust,
            applier,
            dealer,
            drawing: Drawing::default(),
            holding,
            vouchers,
            reach,
            stash: Stash::default(),
            waits: Waits::default(),
            pinned: Applied::NONE,
            beat,
            beaten: None,
            turn: 0,
            asked: Asked::default(),
            overdue: Overdue::default(),
            due: due.into_iter().collect(),
            transfer: Transfer::new(&dir.join(STATES)),
            now: Time::ZERO,
            retired,
            handover,
            ahead: Ahead::default(),
            closing,
            said: None,
            staying: Staying::default(),
            posts: Posts::default(),
            keyring,
            running,
            dir,
            lost,
            eras,
            tracks: Tracks::default(),
            trail: None,
            config,
        };
        // It may have stopped once it went on to the epoch, before it
        // settled on the state that starts from.
        let began = member.handover.as_ref().map(Handover::succession);
        let began = began.filter(|began| keeping == Some(began.state()));
        if let Some(began) = began {
            member.settle(Message::Succeeded(Box::new(began)))?;
        }
        Ok(member)
    }
}

/// What a member's files hold, and its part in the random values of the heights
/// after them.
type Found = (Files, Dealer<Due>);

/// What the files of `voter` in `dir` hold, or else `ledger`, the state before
/// the first height.
fn found(
    dir: &Path,
    options: &Options,
    voter: &mut Voter,
    ledger: &Ledger,
) -> Result<Found, Failed> {
    let files = Files::read(dir, options, voter, ledger)?;
    let dealer = pouring::dealer(dir, &files.config, &files.ledger).map_err(Failed::shares)?;
    Ok((files, dealer))
}

impl Files {
    /// What the files of `voter` in `dir` hold, or else `ledger`, the state
    /// before the first height.
    fn read(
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
        let restart = Self {
            config,
            journal,
            kept,
            depot,
            ledger: ledger.clone(),
            consents: Consents::default(),
            shown: None,
        };
        restart.resumed().map_err(Failed::states)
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
