//! AWS Signature Version 4, as S3 clients sign a request in its
//! `Authorization` header.

use std::fmt::Write as _;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hmac::{Hmac, KeyInit as _, Mac as _};
use hyper::header::{AUTHORIZATION, HOST, HeaderMap, HeaderName, HeaderValue};
use hyper::{Method, Uri};
use sha2::{Digest as _, Sha256};

use crate::entry::Moment;
use crate::s3::fault::Fault;
use crate::s3::opening::{Opening, Unchunking};
use crate::s3::text::{aws_encode, iso8601, percent_decode};

/// The algorithm a signature names.
const ALGORITHM: &str = "AWS4-HMAC-SHA256";

/// The header that dates a request: `20261220T100000Z`.
const DATE: &str = "x-amz-date";

/// The header that names the hash of a request's body.
const CONTENT: &str = "x-amz-content-sha256";

/// How the headers begin that say what S3 is to do. Every one of a
/// request must be signed, or whoever carries the request could add one.
const OURS: &str = "x-amz-";

/// The service and the end of the scope of every key this entry point
/// takes: a key derived for another service signs nothing here.
const SERVICE: [&str; 2] = ["s3", "aws4_request"];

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
    /// A body of this payload, to open as it arrives.
    pub(crate) fn opening(&self) -> Opening {
        match self {
            Self::Hashed(hash) => Opening::Hashed {
                hash: hash.clone(),
                hashing: Sha256::new(),
            },
            Self::Unsigned => Opening::Unsigned,
            Self::UnsignedChunks => Opening::Chunked(Unchunking::default()),
        }
    }

    /// The body a request of this payload carries in `sent`, all of it:
    /// its chunks put together, checked against the hash it was signed
    /// with.
    #[cfg(test)]
    pub(crate) fn body(&self, sent: &[u8]) -> Result<Vec<u8>, Fault> {
        let mut opening = self.opening();
        let body = opening.take(sent)?;
        opening.finish()?;
        Ok(body)
    }
}

/// A request's signature, as its headers give it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Signed {
    key: String,
    scope: String,
    day: String,
    region: String,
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
        let mut parts = scope.split('/');
        let (day, region) = parts
            .next()
            .zip(parts.next())
            .filter(|(_, region)| !region.is_empty())
            .ok_or(Fault::AccessDenied)?;
        if !parts.eq(SERVICE) {
            return Err(Fault::AccessDenied);
        }
        let stamp = text(headers, DATE)?.to_owned();
        let (dated, _time) = stamp.split_once('T').ok_or(Fault::AccessDenied)?;
        if dated != day {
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
            day: day.to_owned(),
            region: region.to_owned(),
            stamp,
            headers: names,
            signature: signature.ok_or(Fault::AccessDenied)?.to_owned(),
            payload,
            named: content,
        })
    }

    /// Has `headers` carry the signature of a request, `method` to `uri`,
    /// whose body is `body`, by the access key `key`, its id, its secret and
    /// the region it is for, at `now`.
    pub(crate) fn sign(
        (key, secret, region): (&str, &str, &str),
        (method, uri, headers): (&Method, &Uri, &mut HeaderMap),
        body: &[u8],
        now: SystemTime,
    ) -> Result<(), Fault> {
        let value = |text: &str| HeaderValue::from_str(text).map_err(|_| Fault::InvalidArgument);
        let hash = Sha256::digest(body).to_vec();
        let named = hex(&hash);
        let stamp = stamp(now);
        let day: String = stamp.chars().take(8).collect();
        let _date = headers.insert(DATE, value(&stamp)?);
        let _content = headers.insert(CONTENT, value(&named)?);
        let mut covered: Vec<String> = headers
            .keys()
            .map(|name| name.as_str().to_owned())
            .collect();
        covered.sort_unstable();
        let mut signed = Self {
            key: key.to_owned(),
            scope: format!("{day}/{region}/{}", SERVICE.join("/")),
            day,
            region: region.to_owned(),
            stamp,
            headers: covered,
            signature: String::new(),
            payload: Payload::Hashed(hash),
            named,
        };
        signed.signature = signed.signature(secret, (method, uri, headers))?;
        let authorization = format!(
            "{ALGORITHM} Credential={}/{},SignedHeaders={},Signature={}",
            signed.key,
            signed.scope,
            signed.headers.join(";"),
            signed.signature
        );
        let _before = headers.insert(AUTHORIZATION, value(&authorization)?);
        Ok(())
    }

    /// The access key that signed it.
    pub(crate) fn key(&self) -> &str {
        &self.key
    }

    /// Checks that the secret `secret` of the key signed `request`
    /// (`method`, `uri`, `headers`), dated within [`SKEW`] of `now`,
    /// and if so what the signature says of the body. A request that
    /// leaves unsigned what S3 has every client sign is refused.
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
        self.covers(headers)?;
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

    /// Refuses `headers` unless `host` and every header of [`OURS`] is
    /// signed. [`CONTENT`] need not be named, as S3 has it: its value
    /// ends the canonical request whether or not it is.
    ///
    /// One of [`OURS`] given twice is refused too. It is signed as its
    /// values joined by commas, so one value `a,b` could be split into
    /// `a` and `b` on the way, under the same signature.
    fn covers(&self, headers: &HeaderMap) -> Result<(), Fault> {
        let signs = |name: &str| self.headers.iter().any(|signed| signed == name);
        let told = |name: &str| {
            (name == CONTENT || signs(name)) && headers.get_all(name).iter().nth(1).is_none()
        };
        let covered = signs(HOST.as_str())
            && headers
                .keys()
                .map(HeaderName::as_str)
                .filter(|name| name.starts_with(OURS))
                .all(told);
        if covered {
            Ok(())
        } else {
            Err(Fault::AccessDenied)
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
        for part in std::iter::once(self.region.as_str()).chain(SERVICE) {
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
            query.push((aws_encode(&name), aws_encode(&value)));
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

/// What [`moment`] reads as `now`, to the second.
fn stamp(now: SystemTime) -> String {
    let dated = iso8601(Moment::of(now));
    let (seconds, _) = dated.split_once('.').unwrap_or((&dated, ""));
    let digits = seconds.chars().filter(|sign| !matches!(sign, '-' | ':'));
    digits.chain(['Z']).collect()
}

/// The moment `date` (`2026-12-20T10:00:00.000Z`), as a listing says when
/// an object was put, names, to the second.
pub(crate) fn listed(date: &str) -> Option<SystemTime> {
    let seconds = date.split(['.', 'Z']).next()?;
    let digits = seconds.chars().filter(|sign| !matches!(sign, '-' | ':'));
    moment(&digits.chain(['Z']).collect::<String>())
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
