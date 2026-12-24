//! Messages one after another on a stream of their own: each is its
//! length, four bytes little-endian, then its bytes. A stream like this
//! keeps their order and costs no stream, task or answer per message.

use std::io;

use oleaph_codec::put_sized;

/// The largest message either side reads. Snapshots go in chunks far
/// smaller than this, so it bounds a batch of log entries.
pub(crate) const MAX_MESSAGE: usize = 1 << 30;

/// `bytes` with its length in front.
///
/// # Errors
///
/// When it is longer than any reader takes.
pub(crate) fn framed(bytes: &[u8]) -> io::Result<Vec<u8>> {
    framing(|out| {
        out.reserve_exact(bytes.len());
        out.extend_from_slice(bytes);
        Ok(())
    })
}

/// The message `write` appends, with its length in front.
///
/// # Errors
///
/// When `write` fails, or the message is longer than any reader takes.
pub(crate) fn framing(write: impl FnOnce(&mut Vec<u8>) -> io::Result<()>) -> io::Result<Vec<u8>> {
    framing_within(MAX_MESSAGE, write)
}

/// The message `write` appends, `most` bytes at most, with its length in
/// front.
fn framing_within(
    most: usize,
    write: impl FnOnce(&mut Vec<u8>) -> io::Result<()>,
) -> io::Result<Vec<u8>> {
    let mut frame = Vec::new();
    put_sized(&mut frame, write)?;
    if frame.len() > most.saturating_add(size_of::<u32>()) {
        return Err(io::Error::other("a message too long to frame"));
    }
    Ok(frame)
}

/// The next message on `recv`, or `None` once the stream ended.
///
/// # Errors
///
/// When the stream breaks off, mid-message too, or a message is longer
/// than any writer sends.
pub(crate) async fn next(recv: &mut quinn::RecvStream) -> io::Result<Option<Vec<u8>>> {
    match coming(recv, MAX_MESSAGE).await? {
        Some(length) => bytes(recv, length).await.map(Some),
        None => Ok(None),
    }
}

/// How long the next message on `recv` is, `most` bytes at most, or
/// `None` once the stream ended: [`bytes`] reads it.
///
/// # Errors
///
/// When the stream breaks off, or the message is longer than `most`.
pub(crate) async fn coming(recv: &mut quinn::RecvStream, most: usize) -> io::Result<Option<usize>> {
    let mut length = [0; 4];
    match recv.read_exact(&mut length).await {
        Ok(()) => {}
        Err(quinn::ReadExactError::FinishedEarly(0)) => return Ok(None),
        Err(error) => return Err(io::Error::other(error)),
    }
    usize::try_from(u32::from_le_bytes(length))
        .ok()
        .filter(|length| *length <= most)
        .map(Some)
        .ok_or_else(|| io::Error::other("a message too long to read"))
}

/// The message on `recv` that [`coming`] said is `length` bytes long.
///
/// # Errors
///
/// When the stream breaks off before its end.
pub(crate) async fn bytes(recv: &mut quinn::RecvStream, length: usize) -> io::Result<Vec<u8>> {
    let mut bytes = vec![0; length];
    recv.read_exact(&mut bytes)
        .await
        .map_err(io::Error::other)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::{framed, framing_within};

    #[test]
    fn a_message_goes_behind_its_length() {
        assert_eq!(framed(b"abc").unwrap(), b"\x03\0\0\0abc");
        assert_eq!(framed(b"").unwrap(), [0; 4]);
    }

    #[test]
    fn a_message_no_reader_takes_is_not_framed() {
        let framing = |message: &[u8]| {
            framing_within(3, |out| {
                out.extend_from_slice(message);
                Ok(())
            })
        };
        assert_eq!(framing(b"abc").unwrap(), framed(b"abc").unwrap());
        assert!(framing(b"abcd").is_err(), "longer than readers take");
        assert!(framing(b"ab").is_ok(), "shorter");
    }
}
