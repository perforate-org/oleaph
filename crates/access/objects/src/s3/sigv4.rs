//! AWS Signature Version 4, as S3 clients sign a request in its
//! `Authorization` header.

use std::fmt::Write as _;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hmac::{Hmac, KeyInit as _, Mac as _};
use hyper::header::{AUTHORIZATION, HeaderMap};
use hyper::{Method, Uri};
use sha2::{Digest as _, Sha256};

use crate::s3::fault::Fault;
use crate::s3::text::{Slash, aws_encode, percent_decode};

/// The algorithm a signature names.
const ALGORITHM: &str = "AWS4-HMAC-SHA256";

/// The header that dates a request: `20261220T100000Z`.
const DATE: &str = "x-amz-date";

/// The header that names the hash of a request's body.
const CONTENT: &str = "x-amz-content-sha256";

/// How far a request's date may be from now.
const SKEW: Duration = Duration::from_secs(15 * 60);

/// What `x-amz-content-sha256` says of the body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Payload {
    /// Its SHA-256, which the body must match.
    Hashed(Vec<u8>),
    /// Nothing: the body is not signed.
    Unsigned,
    /// The body comes in `aws-chunked` chunks, unsigned, with trailing
    /// headers.
    UnsignedChunks,
}

impl Payload {
    /// The body a request of this payload carries in `sent`: its chunks
    /// put together, checked against the hash it was signed with.
    pub(crate) fn body(&self, sent: Vec<u8>) -> Result<Vec<u8>, Fault> {
        match self {
            Self::Hashed(hash) => {
                if Sha256::digest(&sent).as_slice() == hash.as_slice() {
                    Ok(sent)
                } else {
                    Err(Fault::ContentMismatch)
                }
            }
            Self::Unsigned => Ok(sent),
            Self::UnsignedChunks => unchunk(&sent),
        }
    }
}

/// A request's signature, as its headers give it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Signed {
    key: String,
    scope: String,
    day: String,
    stamp: String,
    headers: Vec<String>,
    signature: String,
    payload: Payload,
    named: String,
}

impl Signed {
    /// The signature `headers` carry.
    pub(crate) fn of(headers: &HeaderMap) -> Result<Self, Fault> {
        let authorization = headers.get(AUTHORIZATION).ok_or(Fault::AccessDenied)?;
        let authorization = authorization.to_str().map_err(|_| Fault::AccessDenied)?;
        let fields = authorization
            .strip_prefix(ALGORITHM)
            .ok_or(Fault::AccessDenied)?;
        let mut credential = None;
        let mut signed = None;
        let mut signature = None;
        for field in fields.split(',') {
            let (name, value) = field.trim().split_once('=').ok_or(Fault::AccessDenied)?;
            match name {
                "Credential" => credential = Some(value),
                "SignedHeaders" => signed = Some(value),
                "Signature" => signature = Some(value),
                _ => return Err(Fault::AccessDenied),
            }
        }
        let credential = credential.ok_or(Fault::AccessDenied)?;
        let (key, scope) = credential.split_once('/').ok_or(Fault::AccessDenied)?;
        let day = scope.split('/').next().unwrap_or_default().to_owned();
        let stamp = text(headers, DATE)?.to_owned();
        if !stamp.starts_with(&day) {
            return Err(Fault::SignatureDoesNotMatch);
        }
        let content = text(headers, CONTENT)?.to_owned();
        let payload = match content.as_str() {
            "UNSIGNED-PAYLOAD" => Payload::Unsigned,
            "STREAMING-UNSIGNED-PAYLOAD-TRAILER" => Payload::UnsignedChunks,
            hex => Payload::Hashed(hex_bytes(hex).ok_or(Fault::NotImplemented)?),
        };
        let names: Vec<String> = signed
            .ok_or(Fault::AccessDenied)?
            .split(';')
            .map(str::to_owned)
            .collect();
        Ok(Self {
            key: key.to_owned(),
            scope: scope.to_owned(),
            day,
            stamp,
            headers: names,
            signature: signature.ok_or(Fault::AccessDenied)?.to_owned(),
            payload,
            named: content,
        })
    }

    /// The access key that signed it.
    pub(crate) fn key(&self) -> &str {
        &self.key
    }

    /// Checks that the secret `secret` of the key signed `request`
    /// (`method`, `uri`, `headers`), dated within [`SKEW`] of `now`,
    /// and if so what the signature says of the body.
    pub(crate) fn check(
        &self,
        secret: &str,
        (method, uri, headers): (&Method, &Uri, &HeaderMap),
        now: SystemTime,
    ) -> Result<&Payload, Fault> {
        let dated = moment(&self.stamp).ok_or(Fault::AccessDenied)?;
        let apart = now
            .duration_since(dated)
            .or_else(|_| dated.duration_since(now))
            .unwrap_or(Duration::MAX);
        if apart > SKEW {
            return Err(Fault::RequestTimeTooSkewed);
        }
        let expected = self.signature(secret, (method, uri, headers))?;
        let same = expected.len() == self.signature.len()
            && expected
                .bytes()
                .zip(self.signature.bytes())
                .fold(0_u8, |differ, (one, other)| differ | (one ^ other))
                == 0;
        if same {
            Ok(&self.payload)
        } else {
            Err(Fault::SignatureDoesNotMatch)
        }
    }

    /// The signature the secret `secret` of the key gives `request`
    /// (`method`, `uri`, `headers`), in hex.
    pub(crate) fn signature(
        &self,
        secret: &str,
        (method, uri, headers): (&Method, &Uri, &HeaderMap),
    ) -> Result<String, Fault> {
        let canonical = self.canonical(method, uri, headers)?;
        let to_sign = format!(
            "{ALGORITHM}\n{}\n{}\n{}",
            self.stamp,
            self.scope,
            hex(&Sha256::digest(canonical.as_bytes()))
        );
        let mut key = mac(format!("AWS4{secret}").as_bytes(), self.day.as_bytes());
        for part in self.scope.split('/').skip(1) {
            key = mac(&key, part.as_bytes());
        }
        Ok(hex(&mac(&key, to_sign.as_bytes())))
    }

    /// The canonical request of `method` to `uri` with `headers`.
    fn canonical(&self, method: &Method, uri: &Uri, headers: &HeaderMap) -> Result<String, Fault> {
        let path = match uri.path() {
            "" => "/",
            path => path,
        };
        let mut query = Vec::new();
        for field in uri.query().unwrap_or_default().split('&') {
            if field.is_empty() {
                continue;
            }
            let (name, value) = field.split_once('=').unwrap_or((field, ""));
            let name = percent_decode(name).ok_or(Fault::InvalidArgument)?;
            let value = percent_decode(value).ok_or(Fault::InvalidArgument)?;
            query.push((
                aws_encode(&name, Slash::Escaped),
                aws_encode(&value, Slash::Escaped),
            ));
        }
        query.sort();
        let query: Vec<String> = query
            .into_iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect();
        let mut canonical = format!("{method}\n{path}\n{}\n", query.join("&"));
        for name in &self.headers {
            let values: Vec<String> = headers
                .get_all(name.as_str())
                .iter()
                .map(|value| {
                    String::from_utf8_lossy(value.as_bytes())
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .collect();
            if values.is_empty() {
                return Err(Fault::SignatureDoesNotMatch);
            }
            canonical.push_str(name);
            canonical.push(':');
            canonical.push_str(&values.join(","));
            canonical.push('\n');
        }
        canonical.push('\n');
        canonical.push_str(&self.headers.join(";"));
        canonical.push('\n');
        canonical.push_str(&self.named);
        Ok(canonical)
    }
}

/// The value of the header `name` of `headers`, as text.
fn text<'headers>(headers: &'headers HeaderMap, name: &str) -> Result<&'headers str, Fault> {
    headers
        .get(name)
        .ok_or(Fault::AccessDenied)?
        .to_str()
        .map_err(|_| Fault::AccessDenied)
}

/// The HMAC-SHA256 of `message` under `key`.
fn mac(key: &[u8], message: &[u8]) -> Vec<u8> {
    // HMAC takes a key of any length; were it to refuse one, the empty
    // signature would match none.
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(key) else {
        return Vec::new();
    };
    mac.update(message);
    mac.finalize().into_bytes().to_vec()
}

/// `bytes` in lowercase hex.
fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, byte| {
        let _digits = write!(out, "{byte:02x}");
        out
    })
}

/// The 32 bytes the 64 hex digits of `text` write.
fn hex_bytes(text: &str) -> Option<Vec<u8>> {
    if text.len() != 64 {
        return None;
    }
    let digits: Vec<char> = text.chars().collect();
    digits
        .chunks(2)
        .map(|pair| {
            let pair: String = pair.iter().collect();
            u8::from_str_radix(&pair, 16).ok()
        })
        .collect()
}

/// The moment `stamp` (`20261220T100000Z`) names.
fn moment(stamp: &str) -> Option<SystemTime> {
    let number = |range: std::ops::Range<usize>| stamp.get(range)?.parse::<i64>().ok();
    if stamp.len() != 16 || stamp.get(8..9) != Some("T") || stamp.get(15..16) != Some("Z") {
        return None;
    }
    let (year, month, day) = (number(0..4)?, number(4..6)?, number(6..8)?);
    let (hours, minutes, seconds) = (number(9..11)?, number(11..13)?, number(13..15)?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hours > 23 || minutes > 59 {
        return None;
    }
    // Howard Hinnant's days-from-civil.
    let year = if month <= 2 {
        year.checked_sub(1)?
    } else {
        year
    };
    let era = year.checked_div(400)?;
    let of_era = year.checked_sub(era.checked_mul(400)?)?;
    let shifted = if month > 2 {
        month.checked_sub(3)?
    } else {
        month.checked_add(9)?
    };
    let of_year = shifted
        .checked_mul(153)?
        .checked_add(2)?
        .checked_div(5)?
        .checked_add(day)?
        .checked_sub(1)?;
    let of_era_days = of_era
        .checked_mul(365)?
        .checked_add(of_era.checked_div(4)?)?
        .checked_sub(of_era.checked_div(100)?)?
        .checked_add(of_year)?;
    let days = era
        .checked_mul(146_097)?
        .checked_add(of_era_days)?
        .checked_sub(719_468)?;
    let seconds = days
        .checked_mul(86_400)?
        .checked_add(hours.checked_mul(3600)?)?
        .checked_add(minutes.checked_mul(60)?)?
        .checked_add(seconds)?;
    UNIX_EPOCH.checked_add(Duration::from_secs(u64::try_from(seconds).ok()?))
}

/// The data of an `aws-chunked` body: each chunk's size in hex (and its
/// extensions), CRLF, its bytes, CRLF, until a chunk of size 0, after
/// which come trailing headers.
fn unchunk(sent: &[u8]) -> Result<Vec<u8>, Fault> {
    let mut out = Vec::new();
    let mut rest = sent;
    loop {
        let line_end = rest
            .windows(2)
            .position(|pair| pair == b"\r\n")
            .ok_or(Fault::InvalidArgument)?;
        let line = rest.get(..line_end).ok_or(Fault::InvalidArgument)?;
        let line = std::str::from_utf8(line).map_err(|_| Fault::InvalidArgument)?;
        let size = line.split(';').next().unwrap_or_default().trim();
        let size = usize::from_str_radix(size, 16).map_err(|_| Fault::InvalidArgument)?;
        let start = line_end.checked_add(2).ok_or(Fault::InvalidArgument)?;
        if size == 0 {
            return Ok(out);
        }
        let end = start.checked_add(size).ok_or(Fault::InvalidArgument)?;
        out.extend_from_slice(rest.get(start..end).ok_or(Fault::InvalidArgument)?);
        let next = end.checked_add(2).ok_or(Fault::InvalidArgument)?;
        if rest.get(end..next) != Some(b"\r\n") {
            return Err(Fault::InvalidArgument);
        }
        rest = rest.get(next..).ok_or(Fault::InvalidArgument)?;
    }
}
