//! What a handler prints on its standard error, kept for whoever looks after
//! the app.
//!
//! A program that fails says why last, so the end is kept of one that
//! prints more than there is room for.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};

use hyper::body::Bytes;
use tokio::io::AsyncWrite;
use wasmtime_wasi::async_trait;
use wasmtime_wasi::cli::{IsTerminal, StdoutStream};
use wasmtime_wasi::p2::{OutputStream, Pollable, StreamResult};

/// How much of what a handler prints is kept, in bytes.
const MOST: usize = 4 << 10;
/// How much a handler may write at once, in bytes.
const MOST_AT_ONCE: usize = 64 << 10;

/// The end of what a handler printed. Its copies share it.
#[derive(Debug, Clone, Default)]
pub(crate) struct Printed(Arc<Mutex<VecDeque<u8>>>);

impl Printed {
    /// Takes in `bytes`, and lets go of what they leave no room for.
    fn take(&self, bytes: &[u8]) {
        let last = bytes.get(bytes.len().saturating_sub(MOST)..);
        let last = last.unwrap_or(bytes);
        let mut kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let over = kept.len().saturating_add(last.len()).saturating_sub(MOST);
        drop(kept.drain(..over));
        kept.extend(last);
    }

    /// What is kept, with what is not UTF-8 replaced.
    pub(crate) fn text(&self) -> String {
        String::from_utf8_lossy(
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .make_contiguous(),
        )
        .into_owned()
    }
}

impl IsTerminal for Printed {
    fn is_terminal(&self) -> bool {
        false
    }
}

impl StdoutStream for Printed {
    fn async_stream(&self) -> Box<dyn AsyncWrite + Send + Sync> {
        // The streams of a later WASI than a handler is given.
        Box::new(tokio::io::sink())
    }

    fn p2_stream(&self) -> Box<dyn OutputStream> {
        Box::new(self.clone())
    }
}

/// Every write is taken at once, so whether and when a handler prints
/// changes nothing of how it runs.
#[async_trait]
impl OutputStream for Printed {
    fn write(&mut self, bytes: Bytes) -> StreamResult<()> {
        self.take(&bytes);
        Ok(())
    }

    fn flush(&mut self) -> StreamResult<()> {
        Ok(())
    }

    fn check_write(&mut self) -> StreamResult<usize> {
        Ok(MOST_AT_ONCE)
    }
}

#[async_trait]
impl Pollable for Printed {
    async fn ready(&mut self) {}
}

#[cfg(test)]
mod tests {
    use wasmtime_wasi::cli::IsTerminal as _;

    use super::{MOST, Printed};

    #[test]
    fn nobody_types_where_a_handler_prints() {
        assert!(!Printed::default().is_terminal());
    }

    #[test]
    fn the_end_is_kept_of_what_does_not_fit() {
        let printed = Printed::default();
        assert_eq!(printed.text(), "");
        printed.take(b"one ");
        let copy = printed.clone();
        copy.take(b"two");
        assert_eq!(printed.text(), "one two");
        printed.take(&[b'x'; MOST - 3]);
        assert_eq!(printed.text(), format!("two{}", "x".repeat(MOST - 3)));
        printed.take(&[[b'y'; 8].as_slice(), &[b'z'; MOST]].concat());
        assert_eq!(printed.text(), "z".repeat(MOST));
    }
}
