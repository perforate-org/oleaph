//! Writing the records of a page in another format, where they lie.
//!
//! A record keeps its number, and begins in the page that it did. What it holds
//! of the pages after goes on to lie there, each with as large a part of it as
//! before, so no page grows by more than what the change adds to its records.

use std::iter;

use oleaph_data::{Format, Malformed, Map, Value, marked, unmarked};

use super::page::{Page, Record};
use crate::area::pages::{Held, Pages, Slot};
use crate::error::Error;

/// Pages, and where they lie.
type Placed = Vec<(u32, Page)>;

/// Has what `slot` of `pages` holds be in `format`, where records are kept as
/// `values` are.
pub(super) fn slot<V: Value>(
    (pages, values): (&Pages, &Map<u32, V>),
    slot: Slot,
    format: Format,
) -> Result<(), Error> {
    let held = pages.get(slot)?;
    let format = values.at(format);
    if held.format() == format {
        return Ok(());
    }
    let written = match (slot, Page::decode(&held)) {
        (Slot::Page(at), Some(was)) => {
            let (now, after) = page((pages, values), (at, &was), format)?;
            let all = iter::once((at, now)).chain(after);
            let written = all.map(|(place, page)| (Slot::Page(place), page.encode()));
            written.collect()
        }
        _ => vec![(slot, Held::new(format, held.into_bytes()))],
    };
    pages.put(written, None)
}

/// `page`, which lies at `at`, with its records in `format`, and the pages after
/// it that hold the rest of its last one.
pub(super) fn page<V: Value>(
    (pages, values): (&Pages, &Map<u32, V>),
    (at, page): (u32, &Page),
    format: Format,
) -> Result<(Page, Placed), Error> {
    let mut now = page.anew(format);
    let (mut place, mut after) = (page.start(), Vec::new());
    while place.number() < page.next() {
        let (mut record, next) = page.read(place)?;
        let mut lies = vec![record.len()];
        for beyond in at.saturating_add(1).. {
            if record.is_whole() {
                break;
            }
            let more = Page::at(pages, beyond)?.ok_or(Malformed::Truncated)?;
            let before = record.len();
            record.read_on(&more);
            lies.push(record.len().saturating_sub(before));
            after.push((beyond, more));
        }
        let came = record.came();
        let bytes = anew(values, record, format)?;
        let mut parts = divided(&bytes, &lies).into_iter();
        let first = parts.next().unwrap_or_default();
        let added = now.add_part((first, bytes.len()), came);
        added.ok_or(Malformed::Truncated)?;
        for ((_, more), part) in after.iter_mut().zip(parts) {
            *more = more.after_part(part);
        }
        place = next;
    }
    Ok((now, after))
}

/// The bytes of `record` in `format`.
fn anew<V: Value>(values: &Map<u32, V>, record: Record, format: Format) -> Result<Vec<u8>, Error> {
    let (was, bytes) = record.into_bytes();
    laid(values, &values.read(&marked(was, bytes))?, format)
}

/// The bytes of `value` in `format`, kept as `values` are.
pub(super) fn laid<V: Value>(
    values: &Map<u32, V>,
    value: &V,
    format: Format,
) -> Result<Vec<u8>, Error> {
    if !values.is_changed() {
        return Ok(value.to_bytes());
    }
    let marked = values.write(value, format)?;
    let (_, bytes) = unmarked(&marked)?;
    Ok(bytes.to_vec())
}

/// `bytes` in as many parts as `lies` has, each as large a part of it as that
/// says.
fn divided<'bytes>(bytes: &'bytes [u8], lies: &[usize]) -> Vec<&'bytes [u8]> {
    let wide = |count: usize| u128::try_from(count).unwrap_or(u128::MAX);
    let all = lies.iter().copied().map(wide).sum::<u128>().max(1);
    let (mut before, mut from) = (0_u128, 0);
    let parts = lies.iter().enumerate().map(|(place, len)| {
        before = before.saturating_add(wide(*len));
        let end = wide(bytes.len()).saturating_mul(before).div_euclid(all);
        let is_last = place.saturating_add(1) == lies.len();
        let end = if is_last {
            bytes.len()
        } else {
            usize::try_from(end).unwrap_or(usize::MAX)
        };
        let part = bytes.get(from..end).unwrap_or_default();
        from = end;
        part
    });
    parts.collect()
}
