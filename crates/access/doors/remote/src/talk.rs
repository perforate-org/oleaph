//! A transaction, over a connection of its own.
//!
//! What a transaction read lies in the node that reads for it. Its connection
//! leads there whatever is between the two, and what is unfinished goes with
//! it.

use std::time::Duration;

use futures_util::stream::FuturesUnordered;
use futures_util::{SinkExt as _, Stream, StreamExt as _};
use hyper::upgrade::Upgraded;
use oleaph_codec::{DecodeError, Reader};
use oleaph_driver::{Answer, Failure, Transaction, put_answer};
use oleaph_edge::socket;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;

use crate::MOST;
use crate::act::Coming;
use crate::pass::Shown;

/// How long a client has to say who it is, and to go on: as long as its
/// function may do something else between two reads.
const IDLE: Duration = Duration::from_secs(60);

/// The tags of what is asked of a transaction.
const VALUES: u8 = 0;
const RANGE: u8 = 1;
const QUERY: u8 = 2;
const COMMIT: u8 = 3;
const VERIFY: u8 = 4;

/// Who opens the connection, by its first message: the token, length prefixed,
/// then the grant.
pub(crate) fn opening(message: &[u8]) -> Result<Shown, DecodeError> {
    let mut reader = Reader::new(message);
    let token = reader.bytes()?;
    let grant = reader.take(reader.remaining())?;
    Ok(Shown::new(token, Some(grant.to_vec())))
}

/// What `message` asks of `begun`: the call's number, what it does, the writes
/// before it, length prefixed, and what it asks for.
fn asked(begun: &Transaction, message: &[u8]) -> Result<(u32, Coming), DecodeError> {
    let mut reader = Reader::new(message);
    let (id, act) = (reader.read()?, reader.read::<u8>()?);
    let writes = reader.bytes()?;
    let rest = reader.take(reader.remaining())?;
    let coming: Coming = match act {
        VALUES => Box::pin(begun.get_many(writes, rest)),
        RANGE => Box::pin(begun.range(writes, rest)),
        QUERY => Box::pin(begun.query(writes, rest)),
        COMMIT => Box::pin(begun.commit(writes)),
        VERIFY => Box::pin(begun.verify()),
        other => return Err(DecodeError::Tag(other)),
    };
    Ok((id, coming))
}

/// The next message that says something, if one comes.
async fn heard<S>(messages: &mut S) -> Option<Vec<u8>>
where
    S: Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    while let Some(Ok(message)) = messages.next().await {
        match message {
            Message::Binary(bytes) => return Some(bytes.into()),
            Message::Text(_) | Message::Close(_) => return None,
            // The socket answers these itself.
            Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => {}
        }
    }
    None
}

/// `answer` to the call `id`.
fn framed(id: u32, answer: Answer) -> Message {
    let mut frame = Vec::new();
    put_answer(&mut frame, id, answer);
    Message::Binary(frame.into())
}

/// Runs the transaction that `open` begins for whoever the first message over
/// `upgraded` shows, until the connection ends.
pub(crate) async fn talk<F>(upgraded: Upgraded, open: impl FnOnce(Shown) -> F)
where
    F: Future<Output = Result<Transaction, Failure>>,
{
    let mut socket = socket(upgraded, MOST).await;
    let first = timeout(IDLE, heard(&mut socket)).await;
    let Some(shown) = first.ok().flatten().map(|first| opening(&first)) else {
        return;
    };
    let begun = match shown {
        Ok(shown) => open(shown).await,
        Err(error) => Err(error.into()),
    };
    // Whether the client was let in, or why not. It does not wait for this.
    let (told, begun) = match begun {
        Ok(begun) => (Ok(None), Some(begun)),
        Err(failure) => (Err(failure), None),
    };
    let sent = socket.send(framed(0, told)).await;
    let (Some(begun), Ok(())) = (begun, sent) else {
        let _closed = socket.close(None).await;
        return;
    };
    let mut under_way = FuturesUnordered::new();
    loop {
        tokio::select! {
            message = timeout(IDLE, heard(&mut socket)) => {
                let asked = match message {
                    Ok(Some(message)) => asked(&begun, &message),
                    Err(_) if !under_way.is_empty() => continue,
                    Ok(None) | Err(_) => break,
                };
                let Ok((id, coming)) = asked else { break };
                // Apart, so that a commit goes on when the client is gone.
                let task = tokio::spawn(coming);
                under_way.push(async move { (id, task.await) });
            }
            Some((id, ended)) = under_way.next() => {
                let answer: Answer = ended
                    .unwrap_or_else(|error| Err(Failure::internal(&error)));
                if socket.send(framed(id, answer)).await.is_err() {
                    break;
                }
            }
        }
    }
    let _closed = socket.close(None).await;
}
