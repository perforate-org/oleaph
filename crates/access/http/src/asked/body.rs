//! What a request brings.

use std::error::Error;
use std::time::Duration;

use http_body_util::{BodyExt as _, Limited};
use hyper::StatusCode;
use hyper::body::{Body, Bytes};
use oleaph_storage::Bodies;

use crate::answer::Answer;

/// How long a server waits for more of a body.
const PATIENCE: Duration = Duration::from_secs(60);

/// The bytes of a request's `body`, or the answer to one that is longer than
/// `bodies` lets it be, or stops coming for [`PATIENCE`].
pub(crate) async fn whole<B>(body: B, bodies: Bodies) -> Result<Vec<u8>, Answer>
where
    B: Body<Data = Bytes, Error: Into<Box<dyn Error + Send + Sync>>> + Unpin,
{
    let mut body = Limited::new(body, bodies.request());
    let mut whole = Vec::new();
    loop {
        let Ok(more) = tokio::time::timeout(PATIENCE, body.frame()).await else {
            let why = "the body stopped coming".to_owned();
            return Err(Answer::why(StatusCode::REQUEST_TIMEOUT, why));
        };
        match more {
            None => return Ok(whole),
            Some(Ok(frame)) => {
                // Trailers say nothing here.
                if let Ok(bytes) = frame.into_data() {
                    whole.extend_from_slice(&bytes);
                }
            }
            Some(Err(_)) => return Err(Answer::too_long(bodies)),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::pin::Pin;
    use std::task::{Context, Poll};

    use hyper::body::{Body, Bytes, Frame};
    use oleaph_storage::Bodies;

    use super::whole;

    /// A body of which `begun` came, and nothing after.
    struct Stalled(Option<Bytes>);

    impl Body for Stalled {
        type Data = Bytes;
        type Error = std::convert::Infallible;

        fn poll_frame(
            mut self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
        ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
            let begun = self.0.take().map(|begun| Some(Ok(Frame::data(begun))));
            begun.map_or(Poll::Pending, Poll::Ready)
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_body_that_stops_coming_is_waited_for_no_more() {
        let stalled = Stalled(Some(Bytes::from_static(b"e4")));
        let unread = whole(stalled, Bodies::DEFAULT).await.unwrap_err();
        assert_eq!(unread.into_response().status(), 408);
    }
}
