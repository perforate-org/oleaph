//! Where what a node is told comes from.

use std::io;
use std::pin::pin;

use tokio::io::{AsyncBufRead, AsyncBufReadExt as _, BufReader, Lines, Stdin};
#[cfg(unix)]
use tokio::signal::unix::{Signal, SignalKind, signal};

use crate::console::Command;

/// Where what a node is told comes from.
#[derive(Debug)]
pub(crate) enum Commands {
    /// Its console, a command a line: it ends as the console closes.
    Console(Typed<BufReader<Stdin>>),
    /// The system, which only tells it to end.
    #[cfg(unix)]
    System { ended: Signal, broken_off: Signal },
    /// As above.
    #[cfg(not(unix))]
    System,
}

impl Commands {
    /// Those typed at the node's standard input.
    #[must_use]
    pub(crate) fn console() -> Self {
        Self::Console(Typed::on(BufReader::new(tokio::io::stdin())))
    }

    /// None but to end.
    ///
    /// # Errors
    ///
    /// When the system cannot tell the node so.
    #[cfg_attr(
        not(unix),
        expect(clippy::unnecessary_wraps, reason = "other systems may refuse")
    )]
    pub(crate) fn none() -> io::Result<Self> {
        #[cfg(unix)]
        let system = Self::System {
            ended: signal(SignalKind::terminate())?,
            broken_off: signal(SignalKind::interrupt())?,
        };
        #[cfg(not(unix))]
        let system = Self::System;
        Ok(system)
    }

    /// The next command, or `None` once the node is to end. A call dropped
    /// before it answers takes nothing.
    ///
    /// # Errors
    ///
    /// When the console cannot be read.
    pub(crate) async fn next(&mut self) -> io::Result<Option<String>> {
        match self {
            Self::Console(typed) => typed.next().await,
            #[cfg(unix)]
            Self::System { ended, broken_off } => {
                let _told = tokio::select! {
                    told = ended.recv() => told,
                    told = broken_off.recv() => told,
                };
                Ok(None)
            }
            #[cfg(not(unix))]
            Self::System => tokio::signal::ctrl_c().await.map(|()| None),
        }
    }

    /// What `waited` comes to, or `None` once the node is told to end: what it
    /// waits for may never come.
    ///
    /// # Errors
    ///
    /// As [`Commands::next`].
    pub(crate) async fn unless_quit<T>(
        &mut self,
        waited: impl Future<Output = T>,
    ) -> io::Result<Option<T>> {
        match self {
            Self::Console(typed) => typed.unless_quit(waited).await,
            #[cfg(unix)]
            Self::System { .. } => Ok(Some(waited.await)),
            #[cfg(not(unix))]
            Self::System => Ok(Some(waited.await)),
        }
    }
}

/// What is typed, a command a line.
#[derive(Debug)]
pub(crate) struct Typed<R> {
    lines: Lines<R>,
    /// What came while the command before it was waited for.
    ahead: Option<String>,
}

impl<R: AsyncBufRead + Unpin> Typed<R> {
    /// What `read` gives.
    fn on(read: R) -> Self {
        let lines = read.lines();
        Self { lines, ahead: None }
    }

    async fn next(&mut self) -> io::Result<Option<String>> {
        match self.ahead.take() {
            Some(line) => Ok(Some(line)),
            None => self.lines.next_line().await,
        }
    }

    async fn unless_quit<T>(&mut self, waited: impl Future<Output = T>) -> io::Result<Option<T>> {
        let mut waited = pin!(waited);
        let line = tokio::select! {
            biased;
            came = &mut waited => return Ok(Some(came)),
            line = self.next() => line?,
        };
        if line.as_deref().and_then(Command::parse) == Some(Command::Quit) {
            return Ok(None);
        }
        // The one after it is not looked at before this one had its answer.
        self.ahead = line;
        Ok(Some(waited.await))
    }
}

#[cfg(test)]
mod tests {
    use std::future::{pending, ready};

    use super::Typed;

    #[tokio::test]
    async fn a_node_quits_though_what_it_waits_for_never_comes() {
        let mut typed = Typed::on(&b"quit\n"[..]);
        assert_eq!(typed.unless_quit(pending::<()>()).await.unwrap(), None);
    }

    #[tokio::test]
    async fn what_is_typed_while_a_node_waits_comes_next() {
        let mut typed = Typed::on(&b"shards\nquit\n"[..]);
        let slow = async {
            tokio::task::yield_now().await;
            "came"
        };
        assert_eq!(typed.unless_quit(slow).await.unwrap(), Some("came"));
        assert_eq!(typed.next().await.unwrap().as_deref(), Some("shards"));
        assert_eq!(typed.unless_quit(ready(1)).await.unwrap(), Some(1));
        assert_eq!(typed.next().await.unwrap().as_deref(), Some("quit"));
        assert_eq!(typed.next().await.unwrap(), None);
    }

    /// A script may close the console behind its last command, which the node
    /// still does.
    #[tokio::test]
    async fn a_console_that_closes_leaves_what_is_waited_for() {
        let mut typed = Typed::on(&b""[..]);
        let slow = async {
            tokio::task::yield_now().await;
            "came"
        };
        assert_eq!(typed.unless_quit(slow).await.unwrap(), Some("came"));
    }
}
