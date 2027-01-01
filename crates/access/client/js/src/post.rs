//! Requests that JavaScript sends.

use std::fmt;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use futures_util::Stream;
use js_sys::{AsyncIterator, Error, Function, Reflect, Uint8Array};
use oleaph_client::Mismatch;
use oleaph_letters::{Carrier, Coming};
use send_wrapper::SendWrapper;
use wasm_bindgen::{JsCast as _, JsValue};
use wasm_bindgen_futures::stream::JsStream;

/// The codes of errors that say that the node and the client cannot talk.
const RELEASE: &str = "release";
const STRANGER: &str = "stranger";

/// Takes letters to a node by a function of JavaScript.
///
/// It posts the bytes it is called with and returns an async iterator of the
/// frames that come back. To give them up, the `return` of that is called.
pub struct Post {
    post: SendWrapper<Function>,
}

impl Post {
    /// By `post`.
    #[must_use]
    pub fn new(post: Function) -> Self {
        let post = SendWrapper::new(post);
        Self { post }
    }

    fn begin(&self, bag: &[u8]) -> Result<Frames, JsValue> {
        let frames = self.post.call1(&JsValue::NULL, &Uint8Array::from(bag))?;
        let frames: AsyncIterator = frames.dyn_into()?;
        Ok(Frames {
            iterator: SendWrapper::new(frames.clone()),
            coming: SendWrapper::new(JsStream::from(frames)),
        })
    }
}

impl fmt::Debug for Post {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Post").finish_non_exhaustive()
    }
}

impl Carrier for Post {
    fn carry(&self, bag: Vec<u8>) -> Coming {
        match self.begin(&bag) {
            Ok(frames) => Box::pin(frames),
            Err(error) => {
                let error = Err(failed(&error));
                Box::pin(futures_util::stream::iter([error]))
            }
        }
    }
}

/// What comes back, until it is dropped.
struct Frames {
    iterator: SendWrapper<AsyncIterator>,
    coming: SendWrapper<JsStream>,
}

impl Stream for Frames {
    type Item = io::Result<Vec<u8>>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Pin::new(&mut *self.coming).poll_next(cx).map(|next| {
            next.map(|frame| match frame {
                Ok(frame) => Ok(Uint8Array::new(&frame).to_vec()),
                Err(error) => Err(failed(&error)),
            })
        })
    }
}

impl Drop for Frames {
    fn drop(&mut self) {
        // One without it has nothing to give up.
        let stop = Reflect::get(&self.iterator, &"return".into());
        if let Ok(stop) = stop.and_then(JsValue::dyn_into::<Function>) {
            let _stopped = stop.call0(&self.iterator);
        }
    }
}

/// What JavaScript threw, as it says by its `code` and its message.
fn failed(thrown: &JsValue) -> io::Error {
    let code = Reflect::get(thrown, &"code".into()).ok();
    match code.and_then(|code| code.as_string()).as_deref() {
        Some(RELEASE) => io::Error::new(io::ErrorKind::ConnectionRefused, Mismatch::Release),
        Some(STRANGER) => io::Error::new(io::ErrorKind::ConnectionRefused, Mismatch::Stranger),
        _ => {
            let why = thrown
                .dyn_ref::<Error>()
                .map(|error| error.message().into());
            let why: String = why.unwrap_or_else(|| "nothing said why".to_owned());
            io::Error::other(why)
        }
    }
}
