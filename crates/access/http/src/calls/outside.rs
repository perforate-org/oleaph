//! The HTTP requests that an app sends as it is called, and awaits.
//!
//! A call that sent one is seen through, even when whoever made it goes away
//! meanwhile: another server may have taken a payment that the app is yet to
//! write down.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use oleaph_client::{Fetches, Later};
use oleaph_storage::{Destinations, Fetched, Request};
use tokio::runtime::Handle;

use super::outcall::{Allowed, Sender};

/// What sends the requests of the calls of apps that a process makes.
#[derive(Debug)]
pub struct Outside {
    sender: Sender,
}

impl Outside {
    /// Requests are sent with `sender`.
    #[must_use]
    pub const fn new(sender: Sender) -> Self {
        Self { sender }
    }

    /// What `call`, given what sends its requests, comes to. Once that sent one
    /// that does more than read, the call goes on even if this is dropped.
    pub fn calling<F>(&self, call: impl FnOnce(Sending) -> F) -> Calling<F>
    where
        F: Future<Output: Send> + Send + 'static,
    {
        let sent = Arc::<AtomicBool>::default();
        let sending = Sending {
            sender: self.sender.clone(),
            sent: Arc::clone(&sent),
        };
        let run = Some(Box::pin(call(sending)));
        Calling { run, sent }
    }
}

/// What sends the requests of one call.
#[derive(Debug)]
pub struct Sending {
    sender: Sender,
    /// Whether one was sent that does more than read.
    sent: Arc<AtomicBool>,
}

impl Fetches for Sending {
    fn fetch<'of>(
        &'of self,
        places: &'of Destinations,
        (name, request): (String, &'of Request),
        patience: Duration,
    ) -> Later<'of, Fetched> {
        if !request.only_reads() {
            self.sent.store(true, Ordering::Relaxed);
        }
        Box::pin(async move {
            // Only a space with shards of its own gets this far, which those who
            // run the node made.
            let allowed = Allowed::by_host(places.clone());
            let sender = self.sender.within(patience);
            sender.send(&name, request, &allowed).await
        })
    }
}

impl<F> fmt::Debug for Calling<F>
where
    F: Future<Output: Send> + Send + 'static,
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Calling")
            .field("sent", &self.sent)
            .finish_non_exhaustive()
    }
}

/// A call that is being made.
pub struct Calling<F>
where
    F: Future<Output: Send> + Send + 'static,
{
    /// What is left of it: nothing once it came to something.
    run: Option<Pin<Box<F>>>,
    sent: Arc<AtomicBool>,
}

impl<F> Future for Calling<F>
where
    F: Future<Output: Send> + Send + 'static,
{
    type Output = F::Output;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<F::Output> {
        let Some(run) = &mut self.run else {
            return Poll::Pending;
        };
        let polled = run.as_mut().poll(cx);
        if polled.is_ready() {
            self.run = None;
        }
        polled
    }
}

impl<F> Drop for Calling<F>
where
    F: Future<Output: Send> + Send + 'static,
{
    fn drop(&mut self) {
        let left = self
            .run
            .take()
            .filter(|_| self.sent.load(Ordering::Relaxed));
        if let (Some(run), Ok(runtime)) = (left, Handle::try_current()) {
            drop(runtime.spawn(run));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use oleaph_client::Fetches as _;
    use oleaph_storage::{Destinations, Method, Request};
    use tokio::sync::mpsc;
    use tokio::time::timeout;

    use super::{Outside, Sender};
    use crate::calls::Models;

    /// Whether a call that sent a request by `method` is seen through when it is
    /// dropped as it goes on.
    async fn is_seen_through(method: Method) -> bool {
        let outside = Outside::new(Sender::new(Models::default()).unwrap());
        let (finish, mut finished) = mpsc::channel(1);
        let (start, mut started) = mpsc::channel(1);
        let call = outside.calling(|sending| async move {
            let request = Request::new(method, "http://127.0.0.1:1/", 1);
            let sent = ("a name".to_owned(), &request);
            let places = Destinations::default();
            let answer = sending.fetch(&places, sent, Duration::from_secs(1)).await;
            assert!(answer.is_err(), "the space names no place");
            start.send(()).await.unwrap();
            tokio::task::yield_now().await;
            finish.send(()).await.unwrap();
        });
        assert_eq!(format!("{call:?}"), "Calling { sent: false, .. }");
        let mut call = Box::pin(call);
        tokio::select! {
            biased;
            () = &mut call => panic!("it waits after it starts"),
            _ = started.recv() => {}
        }
        drop(call);
        timeout(Duration::from_secs(10), finished.recv())
            .await
            .unwrap()
            .is_some()
    }

    #[tokio::test]
    async fn a_call_that_paid_goes_on_when_whoever_made_it_leaves() {
        assert!(is_seen_through(Method::Post).await);
        assert!(!is_seen_through(Method::Get).await);
    }
}
