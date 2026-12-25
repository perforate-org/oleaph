//! Files as others can name them: a content addressable archive, CAR version
//! 1, of raw blocks named by their SHA-256.
//!
//! That is what is put on Filecoin and pinned on IPFS, so a file goes there
//! as it is. The one root is the last block, which is where reading a file
//! starts.

use sha2::{Digest as _, Sha256};

/// What names a block: a CID of version 1, of raw bytes, by their SHA-256.
pub(crate) type Cid = [u8; 36];

/// What each such CID starts with: version 1, `raw`, `sha2-256`, 32 bytes.
const RAW: [u8; 4] = [0x01, 0x55, 0x12, 0x20];

/// What stands before the root in the header, the header's length first:
/// `{"roots": [` and what tags a CID, in CBOR.
const BEFORE: [u8; 14] = *b"\x3a\xa2\x65roots\x81\xd8\x2a\x58\x25\x00";

/// What stands after the root: `], "version": 1}`.
const AFTER: [u8; 9] = *b"\x67version\x01";

/// How long the header is.
pub(crate) const HEADER: usize = 59;

/// The header of an archive whose root is `root`.
pub(crate) fn header(root: &Cid) -> Vec<u8> {
    [&BEFORE[..], root, &AFTER].concat()
}

/// Writes `block` to the end of `out`: its name.
pub(crate) fn put_block(out: &mut Vec<u8>, block: &[u8]) -> Cid {
    let mut cid = [0; 36];
    let digest = Sha256::digest(block);
    for (byte, named) in cid.iter_mut().zip(RAW.iter().chain(&digest)) {
        *byte = *named;
    }
    let mut left = cid.len().saturating_add(block.len());
    while left > 0x7f {
        let seven = u8::try_from(left & 0x7f).unwrap_or_default();
        // More follow.
        out.push(seven.saturating_add(0x80));
        left >>= 7;
    }
    out.push(u8::try_from(left).unwrap_or_default());
    out.extend_from_slice(&cid);
    out.extend_from_slice(block);
    cid
}

/// The block that `bytes` are, all of them, as [`put_block`] wrote it.
pub(crate) fn block(bytes: &[u8]) -> Option<&[u8]> {
    let mut len = 0_usize;
    let mut rest = bytes;
    let mut shift = 0_u32;
    loop {
        let (byte, after) = rest.split_first()?;
        let seven = usize::from(byte & 0x7f).checked_shl(shift)?;
        len = len.checked_add(seven)?;
        rest = after;
        shift = shift.checked_add(7)?;
        if byte & 0x80 == 0 {
            break;
        }
    }
    let (_, block) = rest.split_at_checked(36)?;
    (rest.len() == len).then_some(block)
}

#[cfg(test)]
mod tests {
    use super::{HEADER, block, header, put_block};

    #[test]
    fn an_archive_is_as_the_format_says() {
        let mut out = Vec::new();
        let root = put_block(&mut out, b"hello");
        // `ipfs block put --cid-codec raw` names it so.
        let named = "0155122\
            02cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
        assert_eq!(crate::format::name::hex(&root), named);
        assert_eq!(out[0], 41, "what follows is a CID and five bytes");
        let header = header(&root);
        assert_eq!(header.len(), HEADER);
        assert_eq!(usize::from(header[0]), HEADER - 1);
        assert_eq!(header[14..50], root);
        assert_eq!(block(&out), Some(&b"hello"[..]));
    }

    #[test]
    fn a_block_is_read_whole_or_not() {
        for len in [0, 91, 92, 1000, 20_000, 3_000_000] {
            let bytes = vec![7; len];
            let mut out = Vec::new();
            let _name = put_block(&mut out, &bytes);
            assert_eq!(block(&out), Some(&bytes[..]), "{len}");
            assert_eq!(block(&out[..out.len() - 1]), None, "{len}");
            out.push(0);
            assert_eq!(block(&out), None, "{len}");
        }
        let mut longest = Vec::new();
        let _name = put_block(&mut longest, &[7; 91]);
        assert_eq!(longest.len(), 1 + 127, "its length takes one byte");
        assert_eq!(block(&[]), None);
        assert_eq!(block(&[0x80; 20]), None);
        assert_eq!(block(&[1, 1]), None, "shorter than a CID");
    }
}
