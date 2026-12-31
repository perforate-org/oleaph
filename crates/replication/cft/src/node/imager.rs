//! The way from the core to its machine's images: a thread of its own
//! that takes each one outside the replica's lock, or, for a replica that
//! something else paces, the replica itself, at once.

use std::io;
use std::sync::mpsc::{Receiver, Sender};

use crate::image::{Image, Imaged, Imaging, Named};

use super::Stopped;

/// Who takes a replica's images.
pub(super) enum Imager<T> {
    /// The replica, at once, under its lock.
    AtOnce,
    /// The imager's thread, until the replica closes the way to it. Only
    /// one image is being taken at a time.
    Thread(Option<Sender<T>>, Busy),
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
    Taken(Imaged<Named<I>>),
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
            Self::AtOnce => Ok(Handed::Taken(
                named(imaging.take()).map_err(Stopped::Machine)?,
            )),
            Self::Thread(None, _) => Ok(Handed::Later),
            Self::Thread(Some(images), busy) => {
                images.send(imaging).map_err(|_| Stopped::Panicked)?;
                *busy = Busy::Taking;
                Ok(Handed::Later)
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

/// The imager's thread: takes each image it is handed, and has
/// `imaged` tell the replica, until the replica closes the way to it.
pub(super) fn serve<T: Imaging>(
    handed: &Receiver<T>,
    mut imaged: impl FnMut(io::Result<Imaged<Named<T::Image>>>),
) {
    while let Ok(imaging) = oleaph_idle::next(handed) {
        imaged(named(imaging.take()));
    }
}

/// `imaged`, named chunk by chunk.
fn named<I: Image>(imaged: io::Result<Imaged<I>>) -> io::Result<Imaged<Named<I>>> {
    Ok(match imaged? {
        Imaged::At(at, image) => Imaged::At(at, Named::of(image)?),
        Imaged::Overtaken => Imaged::Overtaken,
    })
}
