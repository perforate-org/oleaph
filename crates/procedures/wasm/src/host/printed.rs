//! What an app prints while a call runs, kept in lines for whoever looks
//! after the app.

use std::sync::{Arc, Mutex, PoisonError};

use hyper::body::Bytes;
use oleaph_storage::{Level, Lines};
use tokio::io::AsyncWrite;
use wasmtime_wasi::async_trait;
use wasmtime_wasi::cli::{IsTerminal, StdoutStream};
use wasmtime_wasi::p2::{OutputStream, Pollable, StreamResult};

/// The most bytes of a line that are held until it ends: more than are kept
/// of one.
const MOST_HELD: usize = 32 << 10;
/// How much a call may write at once, in bytes, until it wrote
/// [`FREELY`] in all.
const AT_ONCE: usize = 64 << 10;
/// How much a call writes in large pieces, in bytes.
const FREELY: usize = 1 << 20;
/// How much a call may write at once after that, in bytes: what it prints
/// costs it fuel by the piece, and costs its node by the byte.
const AT_ONCE_THEN: usize = 1 << 10;

/// What a call printed on both its streams. Its copies share it.
#[derive(Debug, Clone, Default)]
pub(crate) struct Printed(Arc<Mutex<Pages>>);

#[derive(Debug, Default)]
struct Pages {
    lines: Lines,
    /// The line that has not ended of the standard output.
    out: Vec<u8>,
    /// And of the standard error.
    err: Vec<u8>,
    /// How many bytes were written.
    written: usize,
}

impl Pages {
    /// Takes in `bytes`, written on `stream`.
    fn take(&mut self, stream: Stream, bytes: &[u8]) {
        self.written = self.written.saturating_add(bytes.len());
        let held = match stream {
            Stream::Out => &mut self.out,
            Stream::Err => &mut self.err,
        };
        for piece in bytes.split_inclusive(|byte| *byte == b'\n') {
            let (text, ends) = piece
                .strip_suffix(b"\n")
                .map_or((piece, None), |text| (text, Some(())));
            let room = MOST_HELD.saturating_sub(held.len());
            held.extend(text.iter().take(room));
            if ends.is_some() {
                self.lines
                    .push(stream.level(), &String::from_utf8_lossy(held));
                held.clear();
            }
        }
    }

    /// Takes in the lines of `text`, which matter as much as `level`.
    fn say(&mut self, level: Level, text: &str) {
        for line in text.split('\n') {
            self.lines.push(level, line);
        }
    }

    /// Takes out the lines, the last of each stream even if it did not end.
    fn close(&mut self) -> Lines {
        for (stream, held) in [(Stream::Out, self.out.len()), (Stream::Err, self.err.len())] {
            if held > 0 {
                self.take(stream, b"\n");
            }
        }
        std::mem::take(&mut self.lines)
    }

    /// How much may be written at once now, in bytes.
    const fn permits(&self) -> usize {
        if self.written < FREELY {
            AT_ONCE
        } else {
            AT_ONCE_THEN
        }
    }
}

impl Printed {
    /// The stream `stream` of what it keeps.
    pub(crate) fn on(&self, stream: Stream) -> Printer {
        Printer {
            printed: self.clone(),
            stream,
        }
    }

    /// Takes in the lines of `text`, said at `level`.
    pub(crate) fn say(&self, level: Level, text: &str) {
        let mut pages = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        pages.say(level, text);
    }

    /// Takes out the lines that were printed, the last even if it did not
    /// end.
    pub(crate) fn take(&self) -> Lines {
        let mut pages = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        pages.close()
    }
}

/// Which of its streams a call prints on.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Stream {
    /// The standard output.
    Out,
    /// The standard error.
    Err,
}

impl Stream {
    /// How much what is printed there matters.
    const fn level(self) -> Level {
        match self {
            Self::Out => Level::Info,
            Self::Err => Level::Error,
        }
    }
}

/// One stream of what a call prints.
#[derive(Debug, Clone)]
pub(crate) struct Printer {
    printed: Printed,
    stream: Stream,
}

impl IsTerminal for Printer {
    fn is_terminal(&self) -> bool {
        false
    }
}

impl StdoutStream for Printer {
    fn async_stream(&self) -> Box<dyn AsyncWrite + Send + Sync> {
        // The streams of a later WASI than a handler is given.
        Box::new(tokio::io::sink())
    }

    fn p2_stream(&self) -> Box<dyn OutputStream> {
        Box::new(self.clone())
    }
}

/// Every write is taken at once, so when a call prints changes nothing of
/// how it runs; and how much it may write next is told by what it wrote
/// before alone, so every replica runs it alike.
#[async_trait]
impl OutputStream for Printer {
    fn write(&mut self, bytes: Bytes) -> StreamResult<()> {
        let pages = &self.printed.0;
        let mut pages = pages.lock().unwrap_or_else(PoisonError::into_inner);
        pages.take(self.stream, &bytes);
        drop(pages);
        Ok(())
    }

    fn flush(&mut self) -> StreamResult<()> {
        Ok(())
    }

    fn check_write(&mut self) -> StreamResult<usize> {
        let pages = &self.printed.0;
        let pages = pages.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(pages.permits())
    }
}

#[async_trait]
impl Pollable for Printer {
    async fn ready(&mut self) {}
}

#[cfg(test)]
mod tests {
    use hyper::body::Bytes;
    use oleaph_storage::{Level, Lines};
    use wasmtime_wasi::cli::IsTerminal as _;
    use wasmtime_wasi::p2::OutputStream as _;

    use super::{MOST_HELD, Printed, Printer, Stream};

    fn said(lines: &Lines) -> Vec<(Level, String)> {
        let lines = lines.iter();
        lines
            .map(|line| (line.level(), line.text().to_owned()))
            .collect()
    }

    fn write(printer: &mut Printer, text: &str) {
        printer
            .write(Bytes::copy_from_slice(text.as_bytes()))
            .unwrap();
    }

    #[test]
    fn nobody_types_where_an_app_prints() {
        assert!(!Printed::default().on(Stream::Out).is_terminal());
    }

    #[test]
    fn a_line_is_kept_when_it_ends_and_the_last_even_if_it_does_not() {
        let printed = Printed::default();
        let (mut out, mut err) = (printed.on(Stream::Out), printed.on(Stream::Err));
        write(&mut out, "one ");
        write(&mut err, "oh\n\nno");
        write(&mut out, "two\nthree");
        let told = [
            (Level::Error, "oh"),
            (Level::Error, ""),
            (Level::Info, "one two"),
            (Level::Info, "three"),
            (Level::Error, "no"),
        ];
        let told = told.map(|(level, text)| (level, text.to_owned()));
        assert_eq!(said(&printed.take()), told);
        assert_eq!(said(&printed.take()), []);
    }

    #[test]
    fn a_line_that_does_not_end_holds_no_more_than_its_room() {
        let printed = Printed::default();
        let mut out = printed.on(Stream::Out);
        write(&mut out, &"x".repeat(MOST_HELD - 1));
        write(&mut out, "yz");
        write(&mut out, "z");
        let held = printed.0.lock().unwrap().out.clone();
        assert_eq!(held.len(), MOST_HELD);
        assert_eq!(held.last(), Some(&b'y'));
    }

    /// In numbers, since every replica must permit the same.
    #[test]
    fn a_call_that_prints_much_prints_in_small_pieces_from_then_on() {
        let printed = Printed::default();
        let (mut out, mut err) = (printed.on(Stream::Out), printed.on(Stream::Err));
        write(&mut out, &"x".repeat((1 << 20) - 1));
        assert_eq!(err.check_write().unwrap(), 65_536);
        write(&mut err, "y");
        assert_eq!(out.check_write().unwrap(), 1_024);
    }
}
