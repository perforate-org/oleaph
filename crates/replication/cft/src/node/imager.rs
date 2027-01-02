//! The way from the core to its machine's images: a thread of its own
//! that takes each one outside the replica's lock, or, for a replica that
//! something else paces, the replica itself, at once.

use std::io;
use std::panic::{self, AssertUnwindSafe};
use std::sync::mpsc::{Receiver, Sender};
use std::thread;

use crate::image::{Imaged, Imaging};

use super::Stopped;
use super::machine::{Kept, Upkeep};

/// Who takes a replica's images, and does its machine's upkeep.
pub(super) enum Imager<T> {
    /// The replica, at once, under its lock.
    AtOnce,
    /// The imager's thread, until the replica closes the way to it. Only
    /// one image is being taken at a time.
    Thread(Option<Sender<Job<T>>>, Busy),
}

/// What the imager's thread is handed.
pub(super) enum Job<T> {
    /// An image to take.
    Image(T),
    /// Upkeep, which goes on beside.
    Upkeep(Box<dyn Upkeep>),
}

/// Whether the imager's thread is taking an image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Busy {
    Idle,
    Taking,
}

/// What became of handing the imager an image to take.
pub(super) enum Handed<I> {
    /// It took it: here it is.
    Taken(Imaged<I>),
    /// Its thread takes it, or one before it, or it closed: the replica
    /// hears of it when it is taken.
    Later,
}

impl<T: Imaging> Imager<T> {
    /// Whether it may be handed an image now: not while its thread takes
    /// one.
    pub(super) const fn idle(&self) -> bool {
        matches!(self, Self::AtOnce | Self::Thread(_, Busy::Idle))
    }

    /// Hands it `imaging`.
    pub(super) fn hand(&mut self, imaging: T) -> Result<Handed<T::Image>, Stopped> {
        match self {
            Self::AtOnce => Ok(Handed::Taken(imaging.take().map_err(Stopped::Machine)?)),
            Self::Thread(None, _) => Ok(Handed::Later),
            Self::Thread(Some(images), busy) => {
                images
                    .send(Job::Image(imaging))
                    .map_err(|_| Stopped::Panicked)?;
                *busy = Busy::Taking;
                Ok(Handed::Later)
            }
        }
    }

    /// Hands it `upkeep`: what came of it, if it did it at once.
    pub(super) fn keep(&self, upkeep: Box<dyn Upkeep>) -> Result<Option<Kept>, Stopped> {
        match self {
            Self::AtOnce => {
                let kept = upkeep.run(&|| Ok(())).map_err(Stopped::Machine)?;
                Ok(Some(kept))
            }
            Self::Thread(None, _) => Ok(None),
            Self::Thread(Some(jobs), _) => {
                let handed = jobs.send(Job::Upkeep(upkeep));
                handed.map_err(|_| Stopped::Panicked).map(|()| None)
            }
        }
    }

    /// Its thread took the image it was handed.
    pub(super) const fn done(&mut self) {
        if let Self::Thread(_, busy) = self {
            *busy = Busy::Idle;
        }
    }

    /// Lets its thread end once it took the image it has.
    pub(super) fn close(&mut self) {
        if let Self::Thread(images, _) = self {
            drop(images.take());
        }
    }
}

/// Whom the imager's thread works for.
pub(super) trait Served<I>: Sync {
    /// An image was taken.
    fn imaged(&self, imaged: io::Result<Imaged<I>>);

    /// Upkeep was done.
    fn kept(&self, kept: io::Result<Kept>);

    /// Whether the replica goes on: an error once it stopped.
    fn goes_on(&self) -> io::Result<()>;
}

/// Does `upkeep` for `replica`, and tells it.
fn keep<I>(upkeep: Box<dyn Upkeep>, replica: &impl Served<I>) {
    let run = || upkeep.run(&|| replica.goes_on());
    let kept = panic::catch_unwind(AssertUnwindSafe(run));
    let panicked = || io::Error::other("the machine's upkeep panicked");
    replica.kept(kept.unwrap_or_else(|_| Err(panicked())));
}

/// The imager's thread: takes each image it is handed, has upkeep done on
/// threads beside it, and tells `replica`, until the replica closes the way to
/// it. It waits for the upkeep, which ends early once the replica stopped.
pub(super) fn serve<T: Imaging>(handed: &Receiver<Job<T>>, replica: &impl Served<T::Image>) {
    thread::scope(|scope| {
        while let Ok(job) = oleaph_idle::next(handed) {
            match job {
                Job::Image(imaging) => replica.imaged(imaging.take()),
                Job::Upkeep(upkeep) => {
                    let _keeper = scope.spawn(move || keep(upkeep, replica));
                }
            }
        }
    });
}
