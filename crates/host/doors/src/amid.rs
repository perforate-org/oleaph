//! Clients that stop in the middle of something.

use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};

use tokio::time::{Instant, Sleep, sleep};

use crate::load::Patience;

/// What says that a client is in the middle of something that it sends.
///
/// That may be a message of which a part came. A [`Guest`](crate::Guest) that
/// stops there is let go once the server's [`Patience`] with it is over.
/// Whoever reads what the client sends holds it, since only it knows where
/// something ends. Between the two the client may be silent for as long as it
/// likes.
#[derive(Debug, Clone, Default)]
pub struct Amid(Arc<AtomicU64>);

impl Amid {
    /// The client is in the middle of the one numbered `which`, from one on.
    /// For each the server is as patient as for the first.
    pub fn begin(&self, which: u64) {
        self.0.store(which, Ordering::Relaxed);
    }

    /// The client is between two.
    pub fn end(&self) {
        self.0.store(0, Ordering::Relaxed);
    }
}

/// How long a server waits for the rest of what a client is amid.
#[derive(Debug, Default)]
pub(crate) struct Hearing {
    amid: Amid,
    /// Which one that was as it last waited.
    which: u64,
    patience: Patience,
    /// Since when it waits, and until when.
    waits: Option<(Instant, Pin<Box<Sleep>>)>,
}

impl Hearing {
    /// What tells it where the client is.
    pub(crate) fn amid(&self) -> Amid {
        self.amid.clone()
    }

    /// What came of reading, `came`, by which there were so many bytes,
    /// unless it has waited too long.
    pub(crate) fn over(
        &mut self,
        cx: &mut Context<'_>,
        came: Poll<io::Result<()>>,
        bytes: usize,
    ) -> Poll<io::Result<()>> {
        let which = self.amid.0.load(Ordering::Relaxed);
        if which != self.which {
            self.which = which;
            self.patience = Patience::default();
            self.waits = None;
        }
        if which == 0 {
            return came;
        }
        if came.is_ready() {
            let waited = self.waits.take().map(|(since, _)| since.elapsed());
            self.patience = self.patience.after(waited.unwrap_or_default(), bytes);
            return came;
        }
        let left = self.patience.left();
        let waits = || (Instant::now(), Box::pin(sleep(left)));
        let (_, until) = self.waits.get_or_insert_with(waits);
        until
            .as_mut()
            .poll(cx)
            .map(|()| Err(io::ErrorKind::TimedOut.into()))
    }
}
