//! The bodies of requests, as they arrive.

use std::fmt;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use http_body_util::BodyExt as _;
use hyper::StatusCode;
use hyper::body::{Body, Bytes, Frame, Incoming, SizeHint};
use oleaph_doors::{Load, Patience};

use tokio::time::{Instant, Sleep, sleep};

/// The body of a request that is arriving. One that stops coming, or comes
/// more slowly than [`Patience`] lasts, ends with an error.
pub struct Arriving<B = Incoming> {
    body: B,
    load: Load,
    patience: Patience,
    /// Since when nothing came, and until when that may go on.
    waiting: Option<(Instant, Pin<Box<Sleep>>)>,
}

/// Why the body of a request was not read to its end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Unread {
    /// It is longer than the bytes that it may have.
    TooLong(usize),
    /// It stopped coming.
    Stopped,
    /// The connection or the request broke off.
    Broken,
    /// The server holds too much of what is sent to it, or too much from
    /// where this comes from.
    Crowded,
}

impl fmt::Display for Unread {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLong(most) => write!(f, "a body holds at most {most} bytes"),
            Self::Stopped => f.write_str("the body stopped coming"),
            Self::Broken => f.write_str("the body broke off"),
            Self::Crowded => f.write_str("too much is being sent to the server: try again soon"),
        }
    }
}

impl std::error::Error for Unread {}

impl Unread {
    /// What a request is answered with whose body this came of.
    #[must_use]
    pub const fn status(self) -> StatusCode {
        match self {
            Self::TooLong(_) => StatusCode::PAYLOAD_TOO_LARGE,
            Self::Stopped => StatusCode::REQUEST_TIMEOUT,
            Self::Broken => StatusCode::BAD_REQUEST,
            Self::Crowded => StatusCode::SERVICE_UNAVAILABLE,
        }
    }
}

impl<B> fmt::Debug for Arriving<B> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Arriving")
            .field("load", &self.load)
            .field("patience", &self.patience)
            .finish_non_exhaustive()
    }
}

impl<B> Arriving<B> {
    /// `body`, whose bytes `load` counts once they are to be held.
    #[must_use]
    pub fn new(body: B, load: Load) -> Self {
        Self {
            body,
            load,
            patience: Patience::default(),
            waiting: None,
        }
    }
}

impl<B: Body<Data = Bytes> + Unpin> Arriving<B> {
    /// All its bytes, `most` at most, and what counts them: to be kept for as
    /// long as they are.
    ///
    /// # Errors
    ///
    /// As [`Unread`] says. One that says itself that it is too long is not
    /// read at all.
    pub async fn whole(mut self, most: usize) -> Result<(Vec<u8>, Load), Unread> {
        let says = self.body.size_hint().lower();
        if usize::try_from(says).map_or(true, |says| says > most) {
            return Err(Unread::TooLong(most));
        }
        let mut whole = Vec::new();
        while let Some(frame) = self.frame().await {
            // Trailers say nothing here.
            let Ok(bytes) = frame?.into_data() else {
                continue;
            };
            let length = whole.len().saturating_add(bytes.len());
            if length > most {
                return Err(Unread::TooLong(most));
            }
            self.load.hold(length).map_err(|_| Unread::Crowded)?;
            whole.extend_from_slice(&bytes);
        }
        Ok((whole, self.load))
    }
}

impl<B: Body<Data = Bytes> + Unpin> Body for Arriving<B> {
    type Data = Bytes;
    type Error = Unread;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Unread>>> {
        let Poll::Ready(frame) = Pin::new(&mut self.body).poll_frame(cx) else {
            let left = self.patience.left();
            let begin = || (Instant::now(), Box::pin(sleep(left)));
            let (_, over) = self.waiting.get_or_insert_with(begin);
            return over.as_mut().poll(cx).map(|()| Some(Err(Unread::Stopped)));
        };
        let waited = self.waiting.take();
        let waited = waited.map_or(Duration::ZERO, |(since, _)| since.elapsed());
        Poll::Ready(frame.map(|frame| {
            let frame = frame.map_err(|_| Unread::Broken)?;
            let length = frame.data_ref().map_or(0, Bytes::len);
            self.patience = self.patience.after(waited, length);
            Ok(frame)
        }))
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;
    use std::pin::Pin;
    use std::task::{Context, Poll};
    use std::time::Duration;

    use futures_util::{FutureExt as _, StreamExt as _, stream};
    use http_body_util::{Full, StreamBody};
    use hyper::body::{Body, Bytes, Frame, SizeHint};
    use oleaph_doors::{Load, Store};
    use tokio::time::{Instant, sleep};

    use super::{Arriving, Unread};

    /// A piece of a body, of so many bytes.
    fn piece(length: usize) -> Frame<Bytes> {
        Frame::data(vec![7; length].into())
    }

    /// A body that says how long it is, and does not come.
    struct Said(u64);

    impl Body for Said {
        type Data = Bytes;
        type Error = Infallible;

        fn poll_frame(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
        ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
            Poll::Pending
        }

        fn size_hint(&self) -> SizeHint {
            SizeHint::with_exact(self.0)
        }
    }

    /// `body`, of anyone, within `store`.
    fn arriving<B>(body: B, store: &Store) -> Arriving<B> {
        Arriving::new(body, Load::within(store, None))
    }

    fn full(length: usize) -> Full<Bytes> {
        Full::new(vec![7; length].into())
    }

    //= docs/protection.md#memory-for-requests
    //# **A request that finds no room is refused**, with `503` over HTTP
    //# and `OOM` over Redis
    #[tokio::test]
    async fn a_body_is_held_until_its_load_is_dropped() {
        let store = Store::of(20);
        let (bytes, load) = arriving(full(8), &store).whole(8).await.unwrap();
        assert_eq!(bytes, [7; 8]);
        let crowded = arriving(full(8), &store).whole(8).await.unwrap_err();
        assert_eq!(crowded, Unread::Crowded, "it would leave less than it took");
        assert_eq!(crowded.status().as_u16(), 503);
        drop(load);
        assert!(arriving(full(8), &store).whole(8).await.is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn a_body_that_says_it_is_too_long_is_not_waited_for() {
        let store = Store::of(1000);
        let began = Instant::now();
        let unread = arriving(Said(9), &store).whole(8).await.unwrap_err();
        assert_eq!(
            (unread, unread.status().as_u16()),
            (Unread::TooLong(8), 413)
        );
        assert_eq!(began.elapsed(), Duration::ZERO);
        assert_eq!(arriving(Said(9), &store).size_hint().exact(), Some(9));

        let slow = StreamBody::new(stream::iter(
            [4, 4, 1].map(|length| Ok::<_, Infallible>(piece(length))),
        ));
        let longer = arriving(slow, &store).whole(8).await.unwrap_err();
        assert_eq!(longer, Unread::TooLong(8), "though it did not say so");
    }

    #[test]
    fn a_body_says_whether_more_of_it_comes() {
        let store = Store::of(1000);
        assert!(arriving(full(0), &store).is_end_stream(), "it is empty");
        let body = arriving(full(8), &store);
        assert!(!body.is_end_stream(), "all of it");
        assert!(format!("{body:?}").contains("patience"), "{body:?}");
    }

    #[test]
    fn why_a_body_was_not_read_is_said() {
        let unread = Unread::TooLong(8).to_string();
        assert_eq!(unread, "a body holds at most 8 bytes");
    }

    #[tokio::test(start_paused = true)]
    async fn a_body_that_stops_or_drips_is_given_up() {
        let store = Store::of(4 << 20);
        for (pieces, every, lasts) in [
            // It stops at once, or after a piece.
            (&[][..], 1, 60),
            (&[9], 30, 30 + 30),
            // It drips.
            (&[1; 100], 7, 60),
            // As much came as buys two more seconds.
            (&[8 << 10], 10, 10 + 52),
            // It is steady for as long as it comes.
            (&[64 << 10; 15], 15, 15 * 15 + 60),
        ] {
            let every = Duration::from_secs(every);
            let pieces = pieces
                .iter()
                .map(|length| Ok::<_, Infallible>(piece(*length)));
            let slow = stream::iter(pieces).then(|piece| sleep(every).map(|()| piece));
            let slow = StreamBody::new(Box::pin(slow.chain(stream::pending())));
            let began = Instant::now();
            let unread = arriving(slow, &store).whole(1 << 20).await.unwrap_err();
            assert_eq!((unread, unread.status().as_u16()), (Unread::Stopped, 408));
            assert_eq!(began.elapsed().as_secs(), lasts);
        }
    }
}
