//! What changed since an older file, for a client that has it: Zstandard
//! with that file for its dictionary (RFC 9842, section 5).

use std::io;

use sha2::{Digest as _, Sha256};
use zstd::zstd_safe::{CCtx, CParameter, DCtx, DParameter, get_error_name};

/// What the coding starts with: a frame that Zstandard skips, of the 32 bytes
/// of the dictionary's hash, which follow.
const MAGIC: [u8; 8] = [0x5e, 0x2a, 0x4d, 0x18, 0x20, 0, 0, 0];

/// How many bytes of the dictionary's hash follow [`MAGIC`].
const HASH: usize = 32;

/// How hard to try: the most that takes no more memory of the client.
const LEVEL: i32 = 19;

/// The widest window, as the power of two that it is, that every client reads
/// whatever the length of its dictionary.
const MOST_WINDOW: u32 = 23;

/// What changed in a file since an older one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Since(Vec<u8>);

impl Since {
    /// What makes `body` of `older`; `None` for files too long for a client
    /// to do it.
    #[must_use]
    pub fn of(older: &[u8], body: &[u8]) -> Option<Self> {
        let reach = older.len().checked_add(body.len())?;
        let window = reach.checked_next_power_of_two()?.trailing_zeros().max(10);
        if window > MOST_WINDOW {
            return None;
        }
        let mut context = CCtx::create();
        for parameter in [
            CParameter::CompressionLevel(LEVEL),
            CParameter::WindowLog(window),
        ] {
            let _set = context.set_parameter(parameter).ok()?;
        }
        let _referred = context.ref_prefix(older).ok()?;
        let mut changed = Vec::with_capacity(zstd::zstd_safe::compress_bound(body.len()));
        let _length = context.compress2(&mut changed, body).ok()?;
        Some(Self(
            [&MAGIC, Sha256::digest(older).as_slice(), &changed].concat(),
        ))
    }

    /// As it is sent.
    #[must_use]
    pub fn coded(&self) -> &[u8] {
        &self.0
    }

    /// The same, to be sent.
    #[must_use]
    pub fn into_coded(self) -> Vec<u8> {
        self.0
    }

    /// The file that `coded` makes of `older`, unless it is longer than
    /// `most`.
    ///
    /// # Errors
    ///
    /// When `coded` is not what changed since `older`, or it makes more.
    pub fn whole(coded: &[u8], older: &[u8], most: usize) -> io::Result<Vec<u8>> {
        let other = || io::Error::other("not what changed since that file");
        let rest = coded.strip_prefix(&MAGIC).ok_or_else(other)?;
        let (hash, changed) = rest.split_at_checked(HASH).ok_or_else(other)?;
        if hash != Sha256::digest(older).as_slice() {
            return Err(other());
        }
        let told = |code| io::Error::other(get_error_name(code));
        let mut context = DCtx::create();
        let _set = context
            .set_parameter(DParameter::WindowLogMax(MOST_WINDOW))
            .map_err(told)?;
        let _referred = context.ref_prefix(older).map_err(told)?;
        let mut whole = Vec::with_capacity(most);
        let _length = context.decompress(&mut whole, changed).map_err(told)?;
        Ok(whole)
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::{MAGIC, Since};

    /// Some text that does not repeat itself, `length` lines of it.
    fn text(length: u32) -> String {
        let line = |at: u32| format!("line {}\n", at.wrapping_mul(2_654_435_761));
        (0..length).map(line).collect()
    }

    #[test]
    fn a_small_change_is_told_in_little() {
        let older = text(4000);
        let body = older.replace("line 0\n", "another\n");
        let since = Since::of(older.as_bytes(), body.as_bytes()).unwrap();
        assert!(since.coded().len() < 100, "{}", since.coded().len());
        assert_eq!(since.clone().into_coded(), since.coded());
        let made = |most| Since::whole(since.coded(), older.as_bytes(), most);
        assert_eq!(made(body.len()).unwrap(), body.as_bytes());
        assert!(made(body.len() - 1).is_err());
    }

    #[test]
    fn it_is_of_one_file_alone() {
        let since = Since::of(b"older", b"newer").unwrap();
        assert!(since.coded().starts_with(&MAGIC));
        assert!(Since::whole(since.coded(), b"other", 100).is_err());
        assert!(Since::whole(b"no such thing", b"older", 100).is_err());
        assert!(Since::whole(&since.coded()[..20], b"older", 100).is_err());
        let cut = &since.coded()[..since.coded().len() - 1];
        assert!(Since::whole(cut, b"older", 100).is_err());
    }

    #[test]
    fn files_too_long_for_a_client_are_not_told_so() {
        let half = vec![0; 1 << 22];
        let since = Since::of(&half, &half).unwrap();
        let made = Since::whole(since.coded(), &half, half.len()).unwrap();
        assert_eq!(made.len(), half.len());
        assert_eq!(Since::of(&half, &vec![0; (1 << 22) + 1]), None);
    }

    proptest! {
        #[test]
        fn a_file_comes_back(older in "[a-d ]{0,300}", body in "[a-d ]{0,300}") {
            let since = Since::of(older.as_bytes(), body.as_bytes()).unwrap();
            let made = Since::whole(since.coded(), older.as_bytes(), body.len()).unwrap();
            prop_assert_eq!(made, body.into_bytes());
        }
    }
}
