//! The key of a passage in a part: its document's key, then its number
//! big-endian, so that a document's passages follow one another in order.

/// The key of passage `number` of the document at `key`.
pub(super) fn passage(key: &[u8], number: u16) -> Vec<u8> {
    let mut passage = Vec::with_capacity(key.len().saturating_add(2));
    passage.extend_from_slice(key);
    passage.extend_from_slice(&number.to_be_bytes());
    passage
}

/// The document's key and the passage's number in the key of a
/// [`passage`].
pub(super) fn split(passage: &[u8]) -> Option<(&[u8], u16)> {
    let (document, number) = passage.split_last_chunk::<2>()?;
    Some((document, u16::from_be_bytes(*number)))
}
