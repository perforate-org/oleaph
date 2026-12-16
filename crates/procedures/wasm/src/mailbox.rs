//! How a procedure's host calls reach the call's session.
//!
//! The session borrows the shard's keys for the length of the call, and a
//! store holds only what lives on its own, so the host cannot hold the
//! session. Instead the procedure runs as a future on a fiber: a host call
//! leaves an errand, a closure over what it was asked, in the mailbox and
//! waits; the caller, which holds the session, runs the errand, which
//! leaves its answer, and polls the procedure again to resume it.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};

use oleaph_storage::{Call, Calling, Unread};

/// What a host call asks of the session: it answers through what it
/// captured.
pub(crate) type Errand = Box<dyn FnOnce(&mut Calling<'_, '_>, &Call) -> Result<(), Unread> + Send>;

/// Where the errand a procedure waits on lies.
#[derive(Clone, Default)]
pub(crate) struct Mailbox {
    errand: Arc<Mutex<Option<Errand>>>,
}

impl Mailbox {
    /// The errand the procedure waits on, if it left one.
    pub(crate) fn asked(&self) -> Option<Errand> {
        self.errand
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    /// Waits until the caller runs `serve` on the session: what it
    /// answers.
    pub(crate) fn ask<T, F>(&self, serve: F) -> Asking<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut Calling<'_, '_>, &Call) -> Result<T, Unread> + Send + 'static,
    {
        let answer = Answer::default();
        let given = answer.clone();
        let errand: Errand = Box::new(move |session, call| {
            let answered = serve(session, call)?;
            given.give(answered);
            Ok(())
        });
        Asking {
            mailbox: self.clone(),
            answer,
            errand: Some(errand),
        }
    }

    /// Leaves `errand` for the caller.
    fn leave(&self, errand: Errand) {
        *self.errand.lock().unwrap_or_else(PoisonError::into_inner) = Some(errand);
    }
}

/// Where an errand leaves its answer.
struct Answer<T> {
    given: Arc<Mutex<Option<T>>>,
}

impl<T> Default for Answer<T> {
    fn default() -> Self {
        Self {
            given: Arc::new(Mutex::new(None)),
        }
    }
}

impl<T> Clone for Answer<T> {
    fn clone(&self) -> Self {
        Self {
            given: Arc::clone(&self.given),
        }
    }
}

impl<T> Answer<T> {
    fn give(&self, answer: T) {
        *self.given.lock().unwrap_or_else(PoisonError::into_inner) = Some(answer);
    }

    fn taken(&self) -> Option<T> {
        self.given
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }
}

/// A host call waiting on its errand.
pub(crate) struct Asking<T> {
    mailbox: Mailbox,
    answer: Answer<T>,
    /// The errand, until it is left in the mailbox.
    errand: Option<Errand>,
}

impl<T> Future for Asking<T> {
    type Output = T;

    fn poll(mut self: Pin<&mut Self>, _context: &mut Context<'_>) -> Poll<T> {
        if let Some(answer) = self.answer.taken() {
            return Poll::Ready(answer);
        }
        if let Some(errand) = self.errand.take() {
            self.mailbox.leave(errand);
        }
        Poll::Pending
    }
}
