//! Which leaves of a field have a date.
//!
//! ```text
//! "OLFT" framed: leaves u32, then for each: key bytes | date u64
//! ```

use std::io;

use oleaph_codec::{DecodeError, Format, put_bytes};

use crate::naming::Naming;
use crate::page::Leaf;

const DATES: Format = Format::new(*b"OLFT", 1);

/// The key of a leaf with its [date](Naming::dated).
pub type Dated = (Vec<u8>, u64);

/// Those of `leaves` that have a date by `naming`, in their order.
pub(crate) fn encode(leaves: &[Leaf<'_>], naming: Naming) -> io::Result<Vec<u8>> {
    let dated = leaves
        .iter()
        .filter_map(|(key, held)| Some((*key, held.date(naming)?)));
    let mut body = Vec::new();
    let mut count = 0_u32;
    for (key, date) in dated {
        count = count.saturating_add(1);
        put_bytes(&mut body, key)?;
        body.extend_from_slice(&date.to_le_bytes());
    }
    DATES.write(Vec::new(), |out| {
        out.write_all(&count.to_le_bytes())?;
        out.write_all(&body)
    })
}

/// Reads what [`encode`] wrote.
pub(crate) fn decode(framed: &[u8]) -> Result<Vec<Dated>, DecodeError> {
    let mut reader = DATES.read(framed)?;
    let mut dated = Vec::new();
    for _ in 0..reader.read::<u32>()? {
        dated.push((reader.bytes()?.to_vec(), reader.read()?));
    }
    reader.finish()?;
    Ok(dated)
}
