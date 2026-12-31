//! A page as bytes, for it to be kept on disk.
//!
//! ```text
//! drawn u64 | lasts | status u16 | tag | by | headers | while | body
//! lasts   = 0 | 1 fresh u64 stale u64
//! headers = count u32, then name and value of each
//! while   = count u32, then key of each, and 0 | 1 value
//! body    = 0 bytes | 1 whole u64 bytes
//! ```
//!
//! in a [`Format`], every time in milliseconds, `drawn` since 1970.

use std::io::{self, Write};
use std::time::{Duration, SystemTime};

use hyper::StatusCode;
use hyper::body::Bytes;
use oleaph_codec::{DecodeError, Format, Reader, put_bytes, put_count};
use oleaph_coding::Packed;
use oleaph_storage::Header;
use tokio::time::Instant;

use super::{Body, Held, Lasts, Page, While};

/// The format of the file of a page.
const FORMAT: Format = Format::new(*b"OLPG", 1);

/// `page`, which is not of this run alone, as bytes, `now` by the clock on the
/// wall.
///
/// # Errors
///
/// When a part of it is too long to be written.
pub(crate) fn encode(page: &Page, now: SystemTime) -> io::Result<Vec<u8>> {
    let drawn = now.checked_sub(page.age());
    let drawn = drawn.and_then(|drawn| drawn.duration_since(SystemTime::UNIX_EPOCH).ok());
    FORMAT.write(Vec::new(), |out| {
        put_millis(out, drawn.unwrap_or_default())?;
        put_lasts(out, page.lasts)?;
        out.write_all(&page.status.as_u16().to_le_bytes())?;
        put_bytes(out, page.tag.as_bytes())?;
        put_bytes(out, &page.by)?;
        put_count(out, page.headers.len())?;
        for (name, value) in &page.headers {
            put_bytes(out, name.as_bytes())?;
            put_bytes(out, value)?;
        }
        put_count(out, page.while_.keys().len())?;
        for held in page.while_.keys() {
            put_held(out, held)?;
        }
        put_body(out, &page.body)
    })
}

/// The page that `bytes` are ([`encode`]), `now` by the clock on the wall.
///
/// # Errors
///
/// When they are no page, are damaged, or say that it was drawn later than
/// now: the clock was set back, and nobody can tell how old it is.
pub(crate) fn decode(bytes: &[u8], now: SystemTime) -> Result<Page, DecodeError> {
    let mut reader = FORMAT.read(bytes)?;
    let drawn = SystemTime::UNIX_EPOCH.checked_add(millis(&mut reader)?);
    let before = drawn.and_then(|drawn| now.duration_since(drawn).ok());
    let page = Page {
        before: before.ok_or(DecodeError::Invalid)?,
        drawn: Instant::now(),
        lasts: lasts(&mut reader)?,
        status: StatusCode::from_u16(reader.read()?).map_err(|_| DecodeError::Invalid)?,
        tag: text(&mut reader)?,
        by: reader.bytes()?.to_vec(),
        headers: listed(&mut reader, header)?,
        while_: While::Keys(listed(&mut reader, held)?),
        body: body(&mut reader)?,
    };
    reader.finish()?;
    Ok(page)
}

fn put_lasts(out: &mut dyn Write, lasts: Lasts) -> io::Result<()> {
    match lasts {
        Lasts::Holding => out.write_all(&[0]),
        Lasts::For { fresh, stale } => {
            out.write_all(&[1])?;
            put_millis(out, fresh)?;
            put_millis(out, stale)
        }
    }
}

fn lasts(reader: &mut Reader<'_>) -> Result<Lasts, DecodeError> {
    match reader.read::<u8>()? {
        0 => Ok(Lasts::Holding),
        1 => Ok(Lasts::For {
            fresh: millis(reader)?,
            stale: millis(reader)?,
        }),
        tag => Err(DecodeError::Tag(tag)),
    }
}

fn put_body(out: &mut dyn Write, body: &Body) -> io::Result<()> {
    match body {
        Body::Plain(body) => {
            out.write_all(&[0])?;
            put_bytes(out, body)
        }
        Body::Packed(packed) => {
            out.write_all(&[1])?;
            let whole = u64::try_from(packed.whole_len()).map_err(io::Error::other)?;
            out.write_all(&whole.to_le_bytes())?;
            put_bytes(out, &packed.coded())
        }
    }
}

fn body(reader: &mut Reader<'_>) -> Result<Body, DecodeError> {
    match reader.read::<u8>()? {
        0 => Ok(Body::Plain(Bytes::copy_from_slice(reader.bytes()?))),
        1 => {
            let whole = usize::try_from(reader.read::<u64>()?);
            let whole = whole.map_err(|_| DecodeError::Invalid)?;
            let coded = Bytes::copy_from_slice(reader.bytes()?);
            Ok(Body::Packed(Packed::again(coded, whole)))
        }
        tag => Err(DecodeError::Tag(tag)),
    }
}

/// What `item` reads, as many times as is counted.
fn listed<'bytes, T>(
    reader: &mut Reader<'bytes>,
    item: impl Fn(&mut Reader<'bytes>) -> Result<T, DecodeError>,
) -> Result<Vec<T>, DecodeError> {
    let count: u32 = reader.read()?;
    (0..count).map(|_| item(reader)).collect()
}

fn header(reader: &mut Reader<'_>) -> Result<Header, DecodeError> {
    Ok((text(reader)?.into(), reader.bytes()?.to_vec()))
}

fn put_held(out: &mut dyn Write, (key, value): &Held) -> io::Result<()> {
    put_bytes(out, key)?;
    let Some(value) = value else {
        return out.write_all(&[0]);
    };
    out.write_all(&[1])?;
    put_bytes(out, value)
}

fn held(reader: &mut Reader<'_>) -> Result<Held, DecodeError> {
    let key = reader.bytes()?.to_vec();
    match reader.read::<u8>()? {
        0 => Ok((key, None)),
        1 => Ok((key, Some(reader.bytes()?.to_vec()))),
        tag => Err(DecodeError::Tag(tag)),
    }
}

fn text(reader: &mut Reader<'_>) -> Result<String, DecodeError> {
    String::from_utf8(reader.bytes()?.to_vec()).map_err(|_| DecodeError::Invalid)
}

fn put_millis(out: &mut dyn Write, time: Duration) -> io::Result<()> {
    let millis = u64::try_from(time.as_millis()).unwrap_or(u64::MAX);
    out.write_all(&millis.to_le_bytes())
}

fn millis(reader: &mut Reader<'_>) -> Result<Duration, DecodeError> {
    Ok(Duration::from_millis(reader.read()?))
}
