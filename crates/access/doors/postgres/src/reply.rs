//! What the server sends, as version 3 of the protocol lays it out.

use std::io;

use tokio::io::{AsyncWrite, AsyncWriteExt as _};

use crate::connection::Gathered;
use crate::frame::{Format, Key};
use crate::kind::Kind;
use crate::refusal::Refusal;
use crate::value::Filled;

/// How many bytes of replies wait at most to be sent, beside those of one.
const ENOUGH: usize = 65_536;

/// Messages to a client, one after another, as their bytes.
#[derive(Default)]
pub(crate) struct Replies {
    /// Those that were not sent yet.
    bytes: Vec<u8>,
    out: Out,
}

/// Where replies go.
#[derive(Default)]
enum Out {
    /// To whoever takes them.
    #[default]
    Kept,
    /// To the client.
    Sent(Box<dyn AsyncWrite + Unpin + Send>),
    /// Nowhere: the client is gone, for this reason.
    Lost(io::ErrorKind),
}

/// What a connection is in the middle of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Standing {
    /// Nothing.
    Idle,
    /// A transaction.
    Within,
    /// A transaction that is only to be rolled back.
    Failed,
}

/// A column of an answer, as a client is told of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Column {
    pub name: String,
    pub kind: Kind,
    /// How long or precise its values are, or -1.
    pub precision: i32,
}

impl Replies {
    /// None yet, which go to the client by `out`.
    pub(crate) fn to(out: impl AsyncWrite + Unpin + Send + 'static) -> Self {
        Self {
            bytes: Vec::new(),
            out: Out::Sent(Box::new(out)),
        }
    }

    /// The bytes so far, which are the client's now.
    pub(crate) fn take(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.bytes)
    }

    /// Sends the client those there are if they are enough, so that however
    /// many there are to come, few wait in memory. That it is gone is told as
    /// all of them are [sent](Self::send).
    pub(crate) async fn flow(&mut self) {
        if self.bytes.len() >= ENOUGH {
            self.pass().await;
        }
    }

    /// Sends the client all there are.
    ///
    /// # Errors
    ///
    /// When it is gone.
    pub(crate) async fn send(&mut self) -> io::Result<()> {
        self.pass().await;
        match &mut self.out {
            Out::Kept => Ok(()),
            Out::Sent(out) => out.flush().await,
            Out::Lost(why) => Err((*why).into()),
        }
    }

    /// The same, and that there are no more: whatever the client may still be
    /// sending, it gets to read them.
    ///
    /// # Errors
    ///
    /// When it is gone.
    pub(crate) async fn finish(mut self) -> io::Result<()> {
        self.send().await?;
        match &mut self.out {
            Out::Sent(out) => out.shutdown().await,
            Out::Kept | Out::Lost(_) => Ok(()),
        }
    }

    async fn pass(&mut self) {
        let sent = match &mut self.out {
            Out::Kept => return,
            Out::Sent(out) => out.write_all(&self.bytes).await,
            Out::Lost(_) => Ok(()),
        };
        if let Err(gone) = sent {
            self.out = Out::Lost(gone.kind());
        }
        self.bytes.clear();
        // One long value may have made it large.
        self.bytes.shrink_to(ENOUGH);
    }

    /// The client is to give its password, as it is.
    pub(crate) fn ask_password(&mut self) {
        self.message(b'R', |body| body.extend_from_slice(&3_u32.to_be_bytes()));
    }

    /// The client is who it says it is.
    pub(crate) fn welcome(&mut self) {
        self.message(b'R', |body| body.extend_from_slice(&[0; 4]));
    }

    /// The newest minor version of the protocol is `minor`, and what the
    /// client asked for by the names in `unknown` there is not.
    pub(crate) fn negotiate(&mut self, minor: u16, unknown: &[String]) {
        self.message(b'v', |body| {
            body.extend_from_slice(&u32::from(minor).to_be_bytes());
            body.extend_from_slice(&length(unknown.len()));
            for name in unknown {
                text(body, name);
            }
        });
    }

    /// A setting of the connection is this.
    pub(crate) fn setting(&mut self, name: &str, value: &str) {
        self.message(b'S', |body| {
            text(body, name);
            text(body, value);
        });
    }

    /// How another connection cancels what this one runs.
    pub(crate) fn key(&mut self, key: Key) {
        self.message(b'K', |body| {
            body.extend_from_slice(&key.process.to_be_bytes());
            body.extend_from_slice(&key.secret.to_be_bytes());
        });
    }

    /// The server waits for what is next.
    pub(crate) fn ready(&mut self, standing: Standing) {
        self.message(b'Z', |body| {
            body.push(match standing {
                Standing::Idle => b'I',
                Standing::Within => b'T',
                Standing::Failed => b'E',
            });
        });
    }

    /// A statement is kept.
    pub(crate) fn parsed(&mut self) {
        self.message(b'1', |_| {});
    }

    /// Parameters are kept with one.
    pub(crate) fn bound(&mut self) {
        self.message(b'2', |_| {});
    }

    /// Something is kept no longer.
    pub(crate) fn closed(&mut self) {
        self.message(b'3', |_| {});
    }

    /// A statement takes parameters of these types.
    pub(crate) fn parameters(&mut self, kinds: &[Kind]) {
        self.message(b't', |body| {
            body.extend_from_slice(&short(kinds.len()));
            for kind in kinds {
                body.extend_from_slice(&kind.oid().to_be_bytes());
            }
        });
    }

    /// There are to be rows of these columns, each written in its `format`.
    pub(crate) fn columns(&mut self, columns: &[Column], format: impl Fn(usize) -> Format) {
        self.message(b'T', |body| {
            body.extend_from_slice(&short(columns.len()));
            for (place, column) in columns.iter().enumerate() {
                text(body, &column.name);
                // Of no table, and so no column of one.
                body.extend_from_slice(&[0; 6]);
                body.extend_from_slice(&column.kind.oid().to_be_bytes());
                body.extend_from_slice(&column.kind.size().to_be_bytes());
                body.extend_from_slice(&column.precision.to_be_bytes());
                body.extend_from_slice(&u16::from(format(place) == Format::Binary).to_be_bytes());
            }
        });
    }

    /// There are to be no rows.
    pub(crate) fn no_columns(&mut self) {
        self.message(b'n', |_| {});
    }

    /// A row of `width` values, each of which `write` appends, or says that
    /// it is NULL.
    ///
    /// # Errors
    ///
    /// The first of `write`, and there is no row then.
    pub(crate) fn row<E>(
        &mut self,
        width: usize,
        write: impl Fn(usize, &mut Vec<u8>) -> Result<Filled, E>,
    ) -> Result<(), E> {
        let start = self.bytes.len();
        let mut failed = Ok(());
        self.message(b'D', |body| {
            body.extend_from_slice(&short(width));
            failed = (0..width).try_for_each(|place| {
                let at = body.len();
                body.extend_from_slice(&NULL);
                let from = body.len();
                let filled = match write(place, body)? {
                    Filled::Value => length(body.len().saturating_sub(from)),
                    Filled::Null => NULL,
                };
                fill(body, at, filled);
                Ok(())
            });
        });
        if failed.is_err() {
            self.bytes.truncate(start);
        }
        failed
    }

    /// The client is to send rows of `width` values, each in `format`.
    pub(crate) fn copies_in(&mut self, format: Format, width: usize) {
        self.copies(b'G', format, width);
    }

    /// Rows of `width` values are to be sent, each in `format`.
    pub(crate) fn copies_out(&mut self, format: Format, width: usize) {
        self.copies(b'H', format, width);
    }

    fn copies(&mut self, tag: u8, format: Format, width: usize) {
        self.message(tag, |body| {
            let is_binary = format == Format::Binary;
            body.push(u8::from(is_binary));
            body.extend_from_slice(&short(width));
            for _ in 0..width {
                body.extend_from_slice(&u16::from(is_binary).to_be_bytes());
            }
        });
    }

    /// A part of such rows, which `write` appends.
    pub(crate) fn copied(&mut self, write: impl FnOnce(&mut Vec<u8>)) {
        self.message(b'd', write);
    }

    /// Those were all.
    pub(crate) fn copied_all(&mut self) {
        self.message(b'c', |_| {});
    }

    /// A statement is done: `tag` says which, and of how many rows.
    pub(crate) fn done(&mut self, tag: &str) {
        self.message(b'C', |body| text(body, tag));
    }

    /// There was no statement in the text.
    pub(crate) fn empty(&mut self) {
        self.message(b'I', |_| {});
    }

    /// There are more rows than were asked for.
    pub(crate) fn suspended(&mut self) {
        self.message(b's', |_| {});
    }

    /// Something was not done.
    pub(crate) fn refused(&mut self, refusal: &Refusal) {
        self.report(b'E', refusal);
    }

    /// Something was done, and there is this to say of it.
    pub(crate) fn noted(&mut self, note: &Refusal) {
        self.report(b'N', note);
    }

    /// Other connections, or this one, said what it `heard` where it listens.
    pub(crate) fn told(&mut self, heard: &Gathered) {
        for said in heard.each() {
            self.message(b'A', |body| {
                body.extend_from_slice(&said.process.to_be_bytes());
                text(body, said.notice.channel());
                text(body, said.notice.payload());
            });
        }
    }

    fn report(&mut self, tag: u8, refusal: &Refusal) {
        self.message(tag, |body| {
            for (field, value) in refusal.fields() {
                body.push(field);
                text(body, &value);
            }
            body.push(0);
        });
    }

    /// Appends the message `tag`, whose body `write` appends.
    fn message(&mut self, tag: u8, write: impl FnOnce(&mut Vec<u8>)) {
        self.bytes.push(tag);
        let at = self.bytes.len();
        self.bytes.extend_from_slice(&[0; 4]);
        write(&mut self.bytes);
        let length = length(self.bytes.len().saturating_sub(at));
        fill(&mut self.bytes, at, length);
    }
}

/// The length of a value that is NULL.
const NULL: [u8; 4] = u32::MAX.to_be_bytes();

/// Puts `length` into `bytes` at `at`.
fn fill(bytes: &mut [u8], at: usize, length: [u8; 4]) {
    if let Some(place) = bytes.get_mut(at..).and_then(<[u8]>::first_chunk_mut) {
        *place = length;
    }
}

/// `text` and the zero that ends it. One inside would end it early.
fn text(body: &mut Vec<u8>, text: &str) {
    body.extend(text.bytes().filter(|byte| *byte != 0));
    body.push(0);
}

fn length(length: usize) -> [u8; 4] {
    u32::try_from(length).unwrap_or(u32::MAX).to_be_bytes()
}

fn short(count: usize) -> [u8; 2] {
    u16::try_from(count).unwrap_or(u16::MAX).to_be_bytes()
}

#[cfg(test)]
mod tests {
    use super::{Column, ENOUGH, Replies};
    use crate::frame::Format;
    use crate::kind::{Kind, Scalar};

    /// As the protocol lays out a `RowDescription`.
    #[test]
    fn a_column_is_told_with_its_type_and_format() {
        let mut replies = Replies::default();
        let columns = ["a", "b"].map(|name| Column {
            name: name.to_owned(),
            kind: Kind::One(Scalar::Int4),
            precision: -1,
        });
        replies.columns(&columns, |place| match place {
            0 => Format::Text,
            _ => Format::Binary,
        });
        let int4 = [0, 0, 0, 23, 0, 4, 255, 255, 255, 255];
        let column =
            |name, format| [&[name, 0, 0, 0, 0, 0, 0, 0], &int4[..], &[0, format]].concat();
        let body = [vec![0, 2], column(b'a', 0), column(b'b', 1)].concat();
        let told = [&[b'T', 0, 0, 0, 46][..], &body].concat();
        assert_eq!(replies.take(), told);
    }

    #[tokio::test]
    async fn replies_are_sent_once_they_are_enough() {
        let (near, _far) = tokio::io::duplex(2 * ENOUGH);
        let mut replies = Replies::to(near);
        replies.bytes = vec![0; ENOUGH - 1];
        replies.flow().await;
        assert_eq!(replies.bytes.len(), ENOUGH - 1, "too few");
        replies.bytes.push(0);
        replies.flow().await;
        assert!(replies.bytes.is_empty(), "sent");
    }
}
