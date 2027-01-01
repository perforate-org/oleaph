//! The call that asks for proofs of a registry's keys, past its tag.
//!
//! ```text
//! listed = u64(since) | count u32 | window*
//! ```

use std::io;

use oleaph_codec::{DecodeError, Reader};
use oleaph_storage::{Deadline, Window};

use crate::remote::{LIST, put_count};

/// The most windows one [`Call::Listed`](crate::remote::Call::Listed) names: as many proofs as a
/// listing holds.
pub(in crate::remote) const MAX_WINDOWS: usize = 16;

/// Appends [`Call::Listed`](crate::remote::Call::Listed) of `windows`, as of `since` or later.
pub(in crate::remote) fn put_listed(
    out: &mut Vec<u8>,
    windows: &[Window],
    since: Deadline,
) -> io::Result<()> {
    out.push(LIST);
    out.extend_from_slice(&since.nanos().to_le_bytes());
    put_count(out, windows.len())?;
    windows.iter().try_for_each(|window| window.encode(out))
}

/// A [`Call::Listed`](crate::remote::Call::Listed), after its tag.
pub(in crate::remote) fn read_listed(
    reader: &mut Reader<'_>,
) -> Result<(Vec<Window>, Deadline), DecodeError> {
    let since = Deadline::from_nanos(reader.read()?);
    let count = reader.read::<u32>()?;
    if usize::try_from(count).map_or(true, |count| count > MAX_WINDOWS) {
        return Err(DecodeError::Invalid);
    }
    let mut windows = Vec::new();
    for _ in 0..count {
        windows.push(Window::decode(reader)?);
    }
    Ok((windows, since))
}
