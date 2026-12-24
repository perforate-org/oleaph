//! The text forms S3 speaks: percent encoding, base64 tokens, XML and
//! dates.

use std::fmt::Write as _;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

use crate::entry::Moment;

/// Milliseconds in a day.
const DAY: u64 = 86_400_000;

/// `text` percent-decoded into bytes (`+` stays `+`), or `None` when an
/// escape is cut short or not hex.
pub(crate) fn percent_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len());
    let mut bytes = text.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let high = hex_value(bytes.next()?)?;
            let low = hex_value(bytes.next()?)?;
            out.push(high << 4 | low);
        } else {
            out.push(byte);
        }
    }
    Some(out)
}

/// The value of the hex digit `digit`.
const fn hex_value(digit: u8) -> Option<u8> {
    match digit {
        b'0'..=b'9' => Some(digit.wrapping_sub(b'0')),
        b'a'..=b'f' => Some(digit.wrapping_sub(b'a').wrapping_add(10)),
        b'A'..=b'F' => Some(digit.wrapping_sub(b'A').wrapping_add(10)),
        _ => None,
    }
}

/// The name and value of each field of `query`, percent-decoded, in
/// order; a field with no `=` has an empty value.
pub(crate) fn query_pairs(query: &str) -> Option<Vec<(String, String)>> {
    query
        .split('&')
        .filter(|field| !field.is_empty())
        .map(|field| {
            let (name, value) = field.split_once('=').unwrap_or((field, ""));
            let name = String::from_utf8(percent_decode(name)?).ok()?;
            Some((name, String::from_utf8(percent_decode(value)?).ok()?))
        })
        .collect()
}

/// `bytes` percent-encoded as AWS signs them: every byte but the
/// unreserved ones (letters, digits, `-`, `.`, `_`, `~`) escaped in
/// uppercase hex, as in a query.
pub(crate) fn aws_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for &byte in bytes {
        let kept = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~');
        if kept {
            out.push(char::from(byte));
        } else {
            let _written = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// `bytes` as a token in a URL: unpadded base64url.
pub(crate) fn base64_encode(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// The bytes [`base64_encode`] wrote as `token`.
pub(crate) fn base64_decode(token: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(token).ok()
}

/// `text` escaped to stand in XML.
pub(crate) fn xml(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

/// What [`xml`] escaped as `text`, as other servers escape it too.
pub(crate) fn unxml(text: &str) -> String {
    [
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&quot;", "\""),
        ("&#34;", "\""),
        ("&apos;", "'"),
        ("&#39;", "'"),
        ("&amp;", "&"),
    ]
    .iter()
    .fold(text.to_owned(), |text, (escaped, sign)| {
        text.replace(escaped, sign)
    })
}

/// The civil date and time of `moment`: year, month, day, hours,
/// minutes, seconds, milliseconds, and the day of the week (0 for
/// Sunday).
struct Civil {
    year: u64,
    month: u64,
    day: u64,
    hours: u64,
    minutes: u64,
    seconds: u64,
    millis: u64,
    weekday: u64,
}

impl Civil {
    /// The date and time `moment` is, by Howard Hinnant's
    /// days-to-civil, for days since 1970.
    fn of(moment: Moment) -> Self {
        let millis = moment.millis();
        let days = millis.checked_div(DAY).unwrap_or_default();
        let of_day = millis.checked_rem(DAY).unwrap_or_default();
        let shifted = days.saturating_add(719_468);
        let era = shifted.checked_div(146_097).unwrap_or_default();
        let of_era = shifted.saturating_sub(era.saturating_mul(146_097));
        let year_of_era = of_era
            .saturating_sub(of_era.checked_div(1460).unwrap_or_default())
            .saturating_add(of_era.checked_div(36_524).unwrap_or_default())
            .saturating_sub(of_era.checked_div(146_096).unwrap_or_default())
            .checked_div(365)
            .unwrap_or_default();
        let of_year = of_era.saturating_sub(
            year_of_era
                .saturating_mul(365)
                .saturating_add(year_of_era.checked_div(4).unwrap_or_default())
                .saturating_sub(year_of_era.checked_div(100).unwrap_or_default()),
        );
        let shifted_month = of_year
            .saturating_mul(5)
            .saturating_add(2)
            .checked_div(153)
            .unwrap_or_default();
        let day = of_year
            .saturating_sub(
                shifted_month
                    .saturating_mul(153)
                    .saturating_add(2)
                    .checked_div(5)
                    .unwrap_or_default(),
            )
            .saturating_add(1);
        let month = if shifted_month < 10 {
            shifted_month.saturating_add(3)
        } else {
            shifted_month.saturating_sub(9)
        };
        let year = year_of_era
            .saturating_add(era.saturating_mul(400))
            .saturating_add(u64::from(month <= 2));
        let seconds_of_day = of_day.checked_div(1000).unwrap_or_default();
        Self {
            year,
            month,
            day,
            hours: seconds_of_day.checked_div(3600).unwrap_or_default(),
            minutes: seconds_of_day
                .checked_rem(3600)
                .and_then(|left| left.checked_div(60))
                .unwrap_or_default(),
            seconds: seconds_of_day.checked_rem(60).unwrap_or_default(),
            millis: of_day.checked_rem(1000).unwrap_or_default(),
            // 1970-01-01 was a Thursday.
            weekday: days.saturating_add(4).checked_rem(7).unwrap_or_default(),
        }
    }
}

/// `moment` as ISO 8601 in UTC with milliseconds, as S3 lists
/// `LastModified`: `2026-12-20T10:00:00.000Z`.
pub(crate) fn iso8601(moment: Moment) -> String {
    let civil = Civil::of(moment);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        civil.year, civil.month, civil.day, civil.hours, civil.minutes, civil.seconds, civil.millis
    )
}

/// `moment` as an HTTP date, as `Last-Modified` says it:
/// `Sun, 20 Dec 2026 10:00:00 GMT`.
pub(crate) fn http_date(moment: Moment) -> String {
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let civil = Civil::of(moment);
    let weekday = usize::try_from(civil.weekday)
        .ok()
        .and_then(|day| DAYS.get(day))
        .unwrap_or(&"Thu");
    let month = usize::try_from(civil.month.saturating_sub(1))
        .ok()
        .and_then(|month| MONTHS.get(month))
        .unwrap_or(&"Jan");
    format!(
        "{weekday}, {:02} {month} {:04} {:02}:{:02}:{:02} GMT",
        civil.day, civil.year, civil.hours, civil.minutes, civil.seconds
    )
}
