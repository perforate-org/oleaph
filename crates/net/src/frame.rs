//! Messages one after another on a stream of their own: each is its
//! length, four bytes little-endian, then its bytes. A stream like this
//! keeps their order and costs no stream, task or answer per message.

use std::io;

/// The largest message either side reads. Snapshots go in chunks far
/// smaller than this, so it bounds a batch of log entries.
pub(crate) const MAX_MESSAGE: usize = 1 << 30;

/// `bytes` with its length in front.
///
/// # Errors
///
/// When it is longer than any reader takes.
pub(crate) fn framed(bytes: &[u8]) -> io::Result<Vec<u8>> {
    let length = u32::try_from(bytes.len())
        .ok()
        .filter(|_| bytes.len() <= MAX_MESSAGE)
        .ok_or_else(|| io::Error::other("a message too long to frame"))?;
    let mut frame = Vec::with_capacity(bytes.len().saturating_add(4));
    frame.extend_from_slice(&length.to_le_bytes());
    frame.extend_from_slice(bytes);
    Ok(frame)
}

/// The next message on `recv`, or `None` once the stream ended.
///
/// # Errors
///
/// When the stream breaks off, mid-message too, or a message is longer
/// than any writer sends.
pub(crate) async fn next(recv: &mut quinn::RecvStream) -> io::Result<Option<Vec<u8>>> {
    let mut length = [0; 4];
    match recv.read_exact(&mut length).await {
        Ok(()) => {}
        Err(quinn::ReadExactError::FinishedEarly(0)) => return Ok(None),
        Err(error) => return Err(io::Error::other(error)),
    }
    let length = usize::try_from(u32::from_le_bytes(length))
        .ok()
        .filter(|length| *length <= MAX_MESSAGE)
        .ok_or_else(|| io::Error::other("a message too long to read"))?;
    let mut bytes = vec![0; length];
    recv.read_exact(&mut bytes)
        .await
        .map_err(io::Error::other)?;
    Ok(Some(bytes))
}
