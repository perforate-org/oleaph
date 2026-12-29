use std::fmt::Write as _;
use std::net::SocketAddr;
use std::num::NonZeroU16;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use http_body_util::{BodyExt as _, Collected, Full};
use hyper::body::Bytes;
use hyper::client::conn::http1::handshake;
use hyper::header::{AUTHORIZATION, HeaderMap, HeaderName, HeaderValue};
use hyper::{Method, StatusCode, Uri};
use hyper_util::rt::TokioIo;
use oleaph_doors::senders::{Act, Senders};
use oleaph_shard::SpaceId;
use oleaph_support_pages::{Page, Works};
use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

use super::fault::Fault;
use super::reply;
use super::request::{Asked, Range, Read};
use super::sigv4::{Payload, Signed};
use super::text::{aws_encode, base64_decode, base64_encode, http_date, iso8601, percent_decode};
use super::uploading::{Uploading, completion};
use super::{Access, Gate, Keyed, Keyring, Remote, Unreadable, serve};
use oleaph_client::{Chunk, ChunkName};

use crate::Memory;
use crate::catalog::{Catalog, Refused};
use crate::entry::{ETag, Moment, Upload};
use crate::store::{Failed, Found, Put, Store, When};

fn moment(seconds: u64) -> SystemTime {
    UNIX_EPOCH
        .checked_add(Duration::from_secs(seconds))
        .unwrap_or(UNIX_EPOCH)
}

fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
    let mut map = HeaderMap::new();
    for (name, value) in pairs {
        if let (Ok(name), Ok(value)) = (HeaderName::try_from(*name), HeaderValue::from_str(value)) {
            let _appended = map.append(name, value);
        }
    }
    map
}

fn uri(text: &str) -> Uri {
    text.parse().unwrap_or_default()
}

/// What `request` (`method`, `target`, `headers`, `body`) asks.
fn asked(method: &Method, target: &str, pairs: &[(&str, &str)]) -> Result<Asked, Fault> {
    Asked::new(method, &uri(target), &headers(pairs))
}

/// What a request was answered: its status, headers and body as text.
struct Answer {
    status: StatusCode,
    headers: HeaderMap,
    text: String,
    bytes: Vec<u8>,
}

impl Answer {
    fn of(parts: hyper::http::response::Parts, bytes: &[u8]) -> Self {
        Self {
            status: parts.status,
            headers: parts.headers,
            text: String::from_utf8_lossy(bytes).into_owned(),
            bytes: bytes.to_vec(),
        }
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|value| value.to_str().ok())
    }

    fn says(&self, part: &str) -> bool {
        self.text.contains(part)
    }
}

/// What `catalog` answers `method` of `target`, with header `pairs`
/// and `body`.
async fn ran(
    catalog: &Catalog<Memory>,
    (method, target): (Method, &str),
    pairs: &[(&str, &str)],
    body: &[u8],
) -> Answer {
    let now = moment(1_800_000_000);
    let reply = match asked(&method, target, pairs) {
        Ok(asked) => {
            let sent = super::Sent::new(
                Full::new(Bytes::copy_from_slice(body)),
                Payload::Unsigned.opening(),
            );
            super::run(catalog, asked, sent, now).await
        }
        Err(fault) => Err(fault),
    };
    let (parts, sent) = reply
        .unwrap_or_else(|fault| reply::fault(&fault))
        .into_parts();
    let bytes = sent
        .collect()
        .await
        .map(Collected::to_bytes)
        .unwrap_or_default();
    Answer::of(parts, &bytes)
}

/// The example of AWS's documentation: `GET /test.txt` of
/// `examplebucket`, with a range, signed by the example key.
const EXAMPLE: [(&str, &str); 5] = [
    ("host", "examplebucket.s3.amazonaws.com"),
    ("range", "bytes=0-9"),
    (
        "x-amz-content-sha256",
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
    ),
    ("x-amz-date", "20130524T000000Z"),
    (
        "authorization",
        "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request,SignedHeaders=host;range;x-amz-content-sha256;x-amz-date,Signature=f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41",
    ),
];

const SECRET: &str = "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY";

/// 2013-05-24T00:00:00Z.
const SIGNED_AT: u64 = 1_369_353_600;

/// The `authorization` header of `headers`, as text.
fn authorization(headers: &HeaderMap) -> String {
    headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned()
}

#[test]
fn the_example_of_aws_is_signed_by_its_key() {
    let headers = headers(&EXAMPLE);
    let signed = Signed::of(&headers);
    let Ok(signed) = signed else {
        panic!("signed {signed:?}");
    };
    assert_eq!(signed.key(), "AKIAIOSFODNN7EXAMPLE");
    let empty = Payload::Hashed(Sha256::digest(b"").to_vec());
    let request = (&Method::GET, &uri("/test.txt"), &headers);
    assert_eq!(signed.check(SECRET, request, moment(SIGNED_AT)), Ok(&empty));
    assert_eq!(
        signed.check("another secret", request, moment(SIGNED_AT)),
        Err(Fault::SignatureDoesNotMatch)
    );
    let other = (&Method::GET, &uri("/other.txt"), &headers);
    assert_eq!(
        signed.check(SECRET, other, moment(SIGNED_AT)),
        Err(Fault::SignatureDoesNotMatch)
    );
    assert_eq!(
        signed.check(SECRET, request, moment(SIGNED_AT + 15 * 60)),
        Ok(&empty)
    );
    assert_eq!(
        signed.check(SECRET, request, moment(SIGNED_AT + 15 * 60 + 1)),
        Err(Fault::RequestTimeTooSkewed)
    );
    assert_eq!(
        signed.check(SECRET, request, moment(SIGNED_AT - 15 * 60 - 1)),
        Err(Fault::RequestTimeTooSkewed)
    );
    for stamp in [
        "20130524X000000Z",
        "20130524T000000+",
        "20130524T00000Z",
        "20130524T240000Z",
        "20130524T006000Z",
        "20130524T000000Z0",
    ] {
        let mut dated = headers.clone();
        if let Ok(value) = HeaderValue::from_str(stamp) {
            let _earlier = dated.insert("x-amz-date", value);
        }
        let check = Signed::of(&dated).and_then(|misdated| {
            let asked_for = (&Method::GET, &uri("/test.txt"), &dated);
            misdated
                .check(SECRET, asked_for, moment(SIGNED_AT))
                .cloned()
        });
        assert_eq!(check, Err(Fault::AccessDenied), "{stamp}");
    }
    // The last hour and minute of a day are dated, though not as signed.
    for (stamp, seconds) in [
        ("20130524T005900Z", 59 * 60),
        ("20130524T230000Z", 23 * 3600),
    ] {
        let mut dated = headers.clone();
        if let Ok(value) = HeaderValue::from_str(stamp) {
            let _earlier = dated.insert("x-amz-date", value);
        }
        let check = Signed::of(&dated).and_then(|redated| {
            let asked_for = (&Method::GET, &uri("/test.txt"), &dated);
            redated
                .check(SECRET, asked_for, moment(SIGNED_AT + seconds))
                .cloned()
        });
        assert_eq!(check, Err(Fault::SignatureDoesNotMatch), "{stamp}");
    }
    // A signature's bytes all count: two that differ alike do not cancel.
    let mut twice = headers.clone();
    let altered = authorization(&twice).replace("Signature=f0e8", "Signature=f1e9");
    if let Ok(value) = HeaderValue::from_str(&altered) {
        let _earlier = twice.insert("authorization", value);
    }
    let cancelled = Signed::of(&twice).and_then(|resigned| {
        let asked_for = (&Method::GET, &uri("/test.txt"), &twice);
        resigned
            .check(SECRET, asked_for, moment(SIGNED_AT))
            .cloned()
    });
    assert_eq!(cancelled, Err(Fault::SignatureDoesNotMatch));
    // A leap day, dated as it is: not as signed, but not skewed either.
    let mut leap = headers.clone();
    if let Ok(value) = HeaderValue::from_str("20000229T000000Z") {
        let _earlier = leap.insert("x-amz-date", value);
    }
    let releaped = authorization(&leap).replace("/20130524/", "/20000229/");
    if let Ok(value) = HeaderValue::from_str(&releaped) {
        let _earlier = leap.insert("authorization", value);
    }
    let check = Signed::of(&leap).and_then(|leaping| {
        let asked_for = (&Method::GET, &uri("/test.txt"), &leap);
        leaping
            .check(SECRET, asked_for, moment(951_782_400))
            .cloned()
    });
    assert_eq!(check, Err(Fault::SignatureDoesNotMatch));
}

/// `pairs` with an `authorization` under `scope` that signs the headers
/// `names`, as whoever knows [`SECRET`] signs a `PUT` of `/b/k`.
fn signing(pairs: &[(&str, &str)], names: &str, scope: &str) -> HeaderMap {
    let mut sent = headers(pairs);
    let mut authorize = |signature: &str| {
        let text = format!(
            "AWS4-HMAC-SHA256 Credential=AK/{scope}, SignedHeaders={names}, Signature={signature}"
        );
        if let Ok(value) = HeaderValue::from_str(&text) {
            let _earlier = sent.insert(AUTHORIZATION, value);
        }
        sent.clone()
    };
    let unsigned = authorize("00");
    let signature = Signed::of(&unsigned)
        .and_then(|signed| signed.signature(SECRET, (&Method::PUT, &uri("/b/k"), &unsigned)))
        .unwrap_or_default();
    authorize(&signature)
}

/// What a check of a `PUT` of `/b/k` with `headers` says.
fn checked(headers: &HeaderMap) -> Result<Payload, Fault> {
    Signed::of(headers)?
        .check(
            SECRET,
            (&Method::PUT, &uri("/b/k"), headers),
            moment(SIGNED_AT),
        )
        .cloned()
}

const SCOPE: &str = "20130524/auto/s3/aws4_request";

/// A `PUT` of an unsigned body.
const PLAIN: [(&str, &str); 3] = [
    ("host", "localhost"),
    ("x-amz-content-sha256", "UNSIGNED-PAYLOAD"),
    ("x-amz-date", "20130524T000000Z"),
];

#[test]
fn a_header_that_tells_s3_what_to_do_is_signed() {
    // S3 does not ask that the hash of the body be named.
    let bare = signing(&PLAIN, "host;x-amz-date", SCOPE);
    assert_eq!(checked(&bare), Ok(Payload::Unsigned));
    for unsigned in ["x-amz-date", "host"] {
        let left_out = signing(&PLAIN, unsigned, SCOPE);
        assert_eq!(checked(&left_out), Err(Fault::AccessDenied), "{unsigned}");
    }
    // Whoever carries the request adds a header to it.
    for (name, value) in [
        ("x-amz-copy-source", "/secrets/key"),
        ("x-amz-meta-note", "forged"),
        ("x-amz-unheard-of", "1"),
    ] {
        let mut added = bare.clone();
        if let Ok(value) = HeaderValue::from_str(value) {
            let _none = added.insert(name, value);
        }
        assert_eq!(checked(&added), Err(Fault::AccessDenied), "{name}");
        let mut pairs = PLAIN.to_vec();
        pairs.push((name, value));
        let named = signing(&pairs, &format!("host;{name};x-amz-date"), SCOPE);
        assert_eq!(checked(&named), Ok(Payload::Unsigned), "{name}");
    }
    // One that tells S3 nothing may be added on the way.
    let mut traced = bare;
    let _none = traced.insert("x-amzn-trace-id", HeaderValue::from_static("1"));
    assert_eq!(checked(&traced), Ok(Payload::Unsigned));
}

#[test]
fn a_signed_header_is_not_split_in_two() {
    let names = "host;x-amz-copy-source;x-amz-date";
    let mut pairs = PLAIN.to_vec();
    pairs.push(("x-amz-copy-source", "/b/one,two"));
    let whole = signing(&pairs, names, SCOPE);
    assert_eq!(checked(&whole), Ok(Payload::Unsigned));
    let mut split = whole;
    let _whole = split.insert("x-amz-copy-source", HeaderValue::from_static("/b/one"));
    let _appended = split.append("x-amz-copy-source", HeaderValue::from_static("two"));
    assert_eq!(checked(&split), Err(Fault::AccessDenied));
    let mut twice = signing(&PLAIN, "host;x-amz-date", SCOPE);
    let _doubled = twice.append(
        "x-amz-content-sha256",
        HeaderValue::from_static("UNSIGNED-PAYLOAD"),
    );
    assert_eq!(checked(&twice), Err(Fault::AccessDenied));
}

#[test]
fn a_key_derived_for_another_scope_signs_nothing() {
    for (scope, fault) in [
        ("", Fault::AccessDenied),
        ("20130524", Fault::AccessDenied),
        ("20130524//s3/aws4_request", Fault::AccessDenied),
        ("20130524/auto/iam/aws4_request", Fault::AccessDenied),
        ("20130524/auto/s3", Fault::AccessDenied),
        ("20130524/auto/s3/aws4_request/more", Fault::AccessDenied),
        ("/auto/s3/aws4_request", Fault::SignatureDoesNotMatch),
        ("2013/auto/s3/aws4_request", Fault::SignatureDoesNotMatch),
    ] {
        let sent = signing(&PLAIN, "host;x-amz-date", scope);
        assert_eq!(checked(&sent), Err(fault), "{scope}");
    }
}

#[test]
fn a_month_or_a_day_no_calendar_has_is_no_date() {
    let headers = headers(&EXAMPLE);
    for day in ["20131324", "20130532"] {
        let mut misdated = headers.clone();
        if let Ok(value) = HeaderValue::from_str(&format!("{day}T000000Z")) {
            let _earlier = misdated.insert("x-amz-date", value);
        }
        let rescoped = authorization(&misdated).replace("/20130524/", &format!("/{day}/"));
        if let Ok(value) = HeaderValue::from_str(&rescoped) {
            let _earlier = misdated.insert("authorization", value);
        }
        let check = Signed::of(&misdated).and_then(|rescoped_signed| {
            let asked_for = (&Method::GET, &uri("/test.txt"), &misdated);
            rescoped_signed
                .check(SECRET, asked_for, moment(SIGNED_AT))
                .cloned()
        });
        assert_eq!(check, Err(Fault::AccessDenied), "{day}");
    }
}

//= docs/protection.md#who-asks-too-often
//# and so is a key, a token or a password that does not hold
#[test]
fn a_fault_of_who_asks_is_told_from_one_of_what_it_asks() {
    for (fault, is_of_proof) in [
        (Fault::InvalidAccessKeyId, true),
        (Fault::SignatureDoesNotMatch, true),
        (Fault::RequestTimeTooSkewed, true),
        (Fault::AccessDenied, false),
        (Fault::ContentMismatch, false),
    ] {
        assert_eq!(fault.is_of_proof(), is_of_proof, "{fault:?}");
    }
}

#[test]
fn a_request_without_a_signature_is_denied() {
    assert_eq!(Signed::of(&headers(&[])), Err(Fault::AccessDenied));
    let unsigned = [("authorization", "AWS sometoken")];
    assert_eq!(Signed::of(&headers(&unsigned)), Err(Fault::AccessDenied));
}

#[test]
fn a_body_is_what_its_payload_says() {
    let hashed = Payload::Hashed(Sha256::digest(b"abc").to_vec());
    assert_eq!(hashed.body(b"abc"), Ok(b"abc".to_vec()));
    assert_eq!(hashed.body(b"abd"), Err(Fault::ContentMismatch));
    assert_eq!(Payload::Unsigned.body(b"abd"), Ok(b"abd".to_vec()));
    let chunked = b"5\r\nhello\r\n6\r\n world\r\n0\r\nx-amz-checksum-crc32:AAAAAA==\r\n\r\n";
    assert_eq!(
        Payload::UnsignedChunks.body(chunked),
        Ok(b"hello world".to_vec())
    );
    let cut = b"5\r\nhel";
    assert_eq!(
        Payload::UnsignedChunks.body(cut),
        Err(Fault::InvalidArgument)
    );
}

#[test]
fn a_chunked_body_opens_however_it_is_cut() {
    let chunked = b"5;chunk-signature=x\r\nhello\r\n6\r\n world\r\n0\r\nx-amz-checksum-crc32:AAAAAA==\r\n\r\n";
    for cut in 1..=chunked.len() {
        let mut opening = Payload::UnsignedChunks.opening();
        let mut body = Vec::new();
        for piece in chunked.chunks(cut) {
            body.extend(opening.take(piece).unwrap());
        }
        opening.finish().unwrap();
        assert_eq!(body, b"hello world", "in pieces of {cut}");
    }
    let unended = b"5\r\nhelloXY0\r\n\r\n";
    assert_eq!(
        Payload::UnsignedChunks.body(unended),
        Err(Fault::InvalidArgument),
        "no line end"
    );
    let mut kept = Payload::UnsignedChunks.opening();
    let longest = [b"1;".as_slice(), &[b'x'; 4094]].concat();
    assert_eq!(kept.take(&longest), Ok(Vec::new()), "the longest line");
    assert_eq!(kept.take(b"\r\nZ\r\n0\r\n\r\n"), Ok(b"Z".to_vec()));
    assert_eq!(kept.finish(), Ok(()), "the longest line, ended");
    let mut opening = Payload::UnsignedChunks.opening();
    assert_eq!(
        opening.take(&[b'1'; 4097]),
        Err(Fault::InvalidArgument),
        "a line too long"
    );
    let mut hashed = Payload::Hashed(Sha256::digest(b"abc").to_vec()).opening();
    assert_eq!(hashed.take(b"ab"), Ok(b"ab".to_vec()));
    assert_eq!(hashed.take(b"c"), Ok(b"c".to_vec()));
    assert_eq!(hashed.finish(), Ok(()), "hashed as it came");
}

#[test]
fn moments_are_written_as_s3_writes_them() {
    let moment = Moment::of(moment(1_800_000_000));
    assert_eq!(iso8601(moment), "2027-01-15T08:00:00.000Z");
    assert_eq!(http_date(moment), "Fri, 15 Jan 2027 08:00:00 GMT");
    assert_eq!(base64_encode(b"hello"), "aGVsbG8");
    assert_eq!(base64_decode("aGVsbG8"), Some(b"hello".to_vec()));
    assert_eq!(base64_decode("not base64!"), None);
    assert_eq!(
        percent_decode("%2f%2F%e3%83%8E"),
        Some("//ノ".as_bytes().to_vec())
    );
    assert_eq!(aws_encode(b"a b/c~-._+"), "a%20b%2Fc~-._%2B");
    assert_eq!(aws_encode("ノ".as_bytes()), "%E3%83%8E");
    let leap = Moment::of(UNIX_EPOCH + Duration::from_millis(951_782_400_123));
    assert_eq!(iso8601(leap), "2000-02-29T00:00:00.123Z");
}

#[test]
fn a_request_is_read_as_the_operation_it_asks() {
    assert_eq!(asked(&Method::GET, "/", &[]), Ok(Asked::ListBuckets));
    assert_eq!(asked(&Method::PUT, "/", &[]), Err(Fault::MethodNotAllowed));
    assert_eq!(
        asked(&Method::PUT, "/Bad_Name", &[]),
        Err(Fault::InvalidBucketName)
    );
    assert!(matches!(
        asked(&Method::GET, "/notes/a%20b.txt", &[("range", "bytes=-3")]),
        Ok(Asked::GetObject((_, key), Read::Get, Some(Range::Last(3)), _)) if key.as_str() == "a b.txt"
    ));
    assert!(matches!(
        asked(&Method::PUT, "/notes/b", &[("x-amz-copy-source", "/other/a%2Fb")]),
        Ok(Asked::CopyObject((from, key), _)) if from.to_string() == "other" && key.as_str() == "a/b"
    ));
    assert!(matches!(
        asked(&Method::PUT, "/notes/b", &[("if-none-match", "*")]),
        Ok(Asked::PutObject(_, _, When::Absent))
    ));
    assert!(matches!(
        asked(&Method::PUT, "/notes/b", &[]),
        Ok(Asked::PutObject(_, _, When::Always))
    ));
    assert_eq!(
        asked(&Method::PUT, "/notes/b", &[("if-none-match", "\"5eb6\"")]),
        Err(Fault::NotImplemented)
    );
    assert_eq!(
        asked(&Method::GET, "/notes?versions", &[]),
        Err(Fault::NotImplemented)
    );
    assert!(matches!(
        asked(&Method::GET, "/notes/a", &[("range", "bytes=5-5")]),
        Ok(Asked::GetObject(_, Read::Get, Some(Range::Within(5, 5)), _))
    ));
    assert_eq!(
        asked(&Method::GET, "/notes/a", &[("range", "bytes=5-2")]),
        Err(Fault::InvalidRange)
    );
}

#[tokio::test]
async fn a_part_of_an_object_or_of_a_bucket_is_not_taken_for_it() {
    let catalog = noted().await;
    for (method, target) in [
        (Method::DELETE, "/notes/a/b.txt?tagging"),
        (Method::PUT, "/notes/a/b.txt?tagging"),
        (Method::PUT, "/notes/a/b.txt?acl="),
        (Method::GET, "/notes/a/b.txt?versionId=1"),
        (Method::PUT, "/other?versioning"),
        (Method::DELETE, "/notes?policy"),
        (Method::HEAD, "/notes?uploads"),
    ] {
        let refused = ran(&catalog, (method.clone(), target), &[], b"<Tagging/>").await;
        assert_eq!(
            refused.status,
            StatusCode::NOT_IMPLEMENTED,
            "{method} {target}"
        );
    }
    let kept = ran(&catalog, (Method::GET, "/notes/a/b.txt"), &[], b"").await;
    assert_eq!(kept.status, StatusCode::OK);
    assert_ne!(kept.text, "<Tagging/>");
    let other = ran(&catalog, (Method::HEAD, "/other"), &[], b"").await;
    assert_eq!(other.status, StatusCode::NOT_FOUND);
    // The AWS SDKs name the operation too.
    let named = ran(
        &catalog,
        (Method::DELETE, "/notes/a/b.txt?x-id=DeleteObject"),
        &[],
        b"",
    )
    .await;
    assert_eq!(named.status, StatusCode::NO_CONTENT);
}

#[test]
fn the_page_of_s3_tells_what_works() {
    let page = Page::read(include_str!("../../../../../docs/support/s3.md"));
    assert!(page.rows().len() > 20, "{}", page.rows().len());
    for works in [Works::Yes, Works::No] {
        for example in page.examples(works) {
            let (method, rest) = example.split_once(' ').unwrap_or_default();
            let (target, header) = rest.split_once(' ').unwrap_or((rest, ""));
            let header: Vec<_> = header.split_once(": ").into_iter().collect();
            let method = method.parse().unwrap_or_default();
            let read = asked(&method, target, &header);
            let right = match works {
                Works::Yes => read.is_ok(),
                Works::No => read == Err(Fault::NotImplemented),
            };
            assert!(right, "{works:?}: {example}: {read:?}");
        }
    }
}

#[test]
fn a_condition_that_is_not_kept_is_refused() {
    let source = ("x-amz-copy-source", "/notes/a");
    let delete = [("if-match", "*")];
    for (method, pairs) in [
        (Method::PUT, &[("if-match", "\"5eb6\"")][..]),
        (Method::DELETE, &delete[..]),
        (Method::DELETE, &[("if-none-match", "*")][..]),
        (Method::PUT, &[source, ("if-none-match", "*")][..]),
        (Method::PUT, &[source, ("if-match", "*")][..]),
        (
            Method::PUT,
            &[source, ("x-amz-copy-source-if-match", "*")][..],
        ),
        (
            Method::PUT,
            &[source, ("x-amz-metadata-directive", "REPLACE")][..],
        ),
    ] {
        assert_eq!(
            asked(&method, "/notes/b", pairs),
            Err(Fault::NotImplemented),
            "{method} {pairs:?}"
        );
    }
    let kept = [source, ("x-amz-metadata-directive", "COPY")];
    assert!(matches!(
        asked(&Method::PUT, "/notes/b", &kept),
        Ok(Asked::CopyObject(..))
    ));
}

#[tokio::test]
async fn an_object_is_read_only_while_it_has_the_tag_it_should() {
    let catalog = noted().await;
    let at = (Method::GET, "/notes/a/b.txt");
    let whole = ran(&catalog, at.clone(), &[], b"").await;
    let tag = whole.header("etag").unwrap_or_default().to_owned();
    let either = format!("\"nothing\", {tag}");
    for taken in [tag.as_str(), either.as_str(), "*"] {
        let read = ran(&catalog, at.clone(), &[("if-match", taken)], b"").await;
        assert_eq!((read.status, &read.text), (StatusCode::OK, &whole.text));
    }
    for other in ["\"00112233445566778899aabbccddeeff\"", "\"nothing\""] {
        let read = ran(&catalog, at.clone(), &[("if-match", other)], b"").await;
        assert_eq!(read.status, StatusCode::PRECONDITION_FAILED, "{other}");
        let head = (Method::HEAD, at.1);
        let looked = ran(&catalog, head, &[("if-match", other)], b"").await;
        assert_eq!(looked.status, StatusCode::PRECONDITION_FAILED, "{other}");
    }
}

#[tokio::test]
async fn objects_are_put_and_got_whole_or_in_part() {
    let catalog = Catalog::new(Memory::default());
    assert_eq!(
        ran(&catalog, (Method::PUT, "/notes"), &[], b"")
            .await
            .status,
        StatusCode::OK
    );
    let again = ran(&catalog, (Method::PUT, "/notes"), &[], b"").await;
    assert_eq!(again.status, StatusCode::CONFLICT);
    assert!(
        again.says("<Code>BucketAlreadyOwnedByYou</Code>"),
        "{}",
        again.text
    );

    let typed = [
        ("content-type", "text/plain"),
        ("x-amz-meta-author", "yota"),
    ];
    let put = ran(
        &catalog,
        (Method::PUT, "/notes/a/b.txt"),
        &typed,
        b"hello world",
    )
    .await;
    assert_eq!(put.status, StatusCode::OK);
    assert_eq!(
        put.header("etag"),
        Some("\"5eb63bbbe01eeed093cb22bb8f5acdc3\"")
    );
    let part = ran(
        &catalog,
        (Method::GET, "/notes/a/b.txt"),
        &[("range", "bytes=6-")],
        b"",
    )
    .await;
    assert_eq!(part.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(part.text, "world");
    assert_eq!(part.header("content-range"), Some("bytes 6-10/11"));
    assert_eq!(part.header("content-type"), Some("text/plain"));
    assert_eq!(part.header("x-amz-meta-author"), Some("yota"));
    assert_eq!(
        part.header("last-modified"),
        Some("Fri, 15 Jan 2027 08:00:00 GMT")
    );
    let head = ran(&catalog, (Method::HEAD, "/notes/a/b.txt"), &[], b"").await;
    assert_eq!(head.status, StatusCode::OK);
    assert!(head.text.is_empty());
    assert_eq!(head.header("content-length"), Some("11"));
    let beyond = ran(
        &catalog,
        (Method::GET, "/notes/a/b.txt"),
        &[("range", "bytes=11-")],
        b"",
    )
    .await;
    assert_eq!(beyond.status, StatusCode::RANGE_NOT_SATISFIABLE);
}

#[tokio::test]
async fn a_bucket_an_app_made_is_closed_to_s3_clients() {
    let memory = Memory::default();
    let notes = Catalog::new(memory.of_app("notes".parse().unwrap()));
    let catalog = Catalog::new(memory);
    notes
        .create(&"attached".parse().unwrap(), moment(0))
        .await
        .unwrap();
    let made = ran(&catalog, (Method::PUT, "/open"), &[], b"").await;
    assert_eq!(made.status, StatusCode::OK);
    let listed = ran(&catalog, (Method::GET, "/"), &[], b"").await;
    assert!(listed.says("<Name>open</Name>"), "{}", listed.text);
    assert!(!listed.says("attached"), "{}", listed.text);
    for asked in [
        (Method::HEAD, "/attached"),
        (Method::GET, "/attached"),
        (Method::PUT, "/attached/a.txt"),
        (Method::GET, "/attached/a.txt"),
        (Method::DELETE, "/attached/a.txt"),
    ] {
        let reply = ran(&catalog, asked, &[], b"").await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN);
    }
}

/// A catalog with bucket `notes` and in it `a/b.txt`, "hello world".
async fn noted() -> Catalog<Memory> {
    let catalog = Catalog::new(Memory::default());
    let _made = ran(&catalog, (Method::PUT, "/notes"), &[], b"").await;
    let _put = ran(
        &catalog,
        (Method::PUT, "/notes/a/b.txt"),
        &[],
        b"hello world",
    )
    .await;
    catalog
}

#[tokio::test]
async fn objects_are_copied_and_listed_in_pages() {
    let catalog = noted().await;
    let source = [("x-amz-copy-source", "notes/a/b.txt")];
    let copied = ran(&catalog, (Method::PUT, "/notes/c.txt"), &source, b"").await;
    assert_eq!(copied.status, StatusCode::OK);
    assert!(copied.says("<CopyObjectResult xmlns="), "{}", copied.text);
    let first = ran(
        &catalog,
        (Method::GET, "/notes?list-type=2&delimiter=%2F&max-keys=1"),
        &[],
        b"",
    )
    .await;
    assert!(
        first.says("<CommonPrefixes><Prefix>a/</Prefix></CommonPrefixes>"),
        "{}",
        first.text
    );
    assert!(
        first.says("<IsTruncated>true</IsTruncated>"),
        "{}",
        first.text
    );
    assert!(
        first.says("<MaxKeys>1</MaxKeys><KeyCount>1</KeyCount>"),
        "{}",
        first.text
    );
    let token = first
        .text
        .split("<NextContinuationToken>")
        .nth(1)
        .and_then(|rest| rest.split('<').next())
        .unwrap_or_default();
    let next = format!("/notes?list-type=2&delimiter=%2F&continuation-token={token}");
    assert!(!token.is_empty(), "{}", first.text);
    let second = ran(&catalog, (Method::GET, &next), &[], b"").await;
    assert!(second.says("<Key>c.txt</Key>"), "{}", second.text);
    assert!(!second.says("<CommonPrefixes>"), "{}", second.text);
    assert!(
        second.says("<MaxKeys>1000</MaxKeys>"),
        "as many as a listing returns, unasked: {}",
        second.text
    );
    assert!(
        second.says("<IsTruncated>false</IsTruncated>"),
        "{}",
        second.text
    );
}

#[tokio::test]
async fn objects_and_buckets_are_deleted() {
    let catalog = noted().await;
    let _copied = ran(
        &catalog,
        (Method::PUT, "/notes/c.txt"),
        &[("x-amz-copy-source", "notes/a/b.txt")],
        b"",
    )
    .await;
    let full = ran(&catalog, (Method::DELETE, "/notes"), &[], b"").await;
    assert_eq!(full.status, StatusCode::CONFLICT);
    assert!(full.says("BucketNotEmpty"), "{}", full.text);
    for key in ["/notes/a/b.txt", "/notes/c.txt"] {
        assert_eq!(
            ran(&catalog, (Method::DELETE, key), &[], b"").await.status,
            StatusCode::NO_CONTENT
        );
    }
    let gone = ran(&catalog, (Method::GET, "/notes/c.txt"), &[], b"").await;
    assert_eq!(gone.status, StatusCode::NOT_FOUND);
    assert!(gone.says("<Code>NoSuchKey</Code>"), "{}", gone.text);
    assert_eq!(
        ran(&catalog, (Method::DELETE, "/notes"), &[], b"")
            .await
            .status,
        StatusCode::NO_CONTENT
    );
    let removed = ran(&catalog, (Method::HEAD, "/notes"), &[], b"").await;
    assert_eq!(removed.status, StatusCode::NOT_FOUND);
    assert!(removed.says("NoSuchBucket"), "{}", removed.text);
    let none = ran(&catalog, (Method::GET, "/"), &[], b"").await;
    assert!(none.says("<Buckets></Buckets>"), "{}", none.text);
}

#[tokio::test]
async fn a_listing_starts_after_a_key_under_a_prefix() {
    let catalog = Catalog::new(Memory::default());
    let _made = ran(&catalog, (Method::PUT, "/notes"), &[], b"").await;
    for key in ["/notes/a/1", "/notes/b/1", "/notes/b/2"] {
        let _put = ran(&catalog, (Method::PUT, key), &[], b"x").await;
    }
    let listed = ran(
        &catalog,
        (
            Method::GET,
            "/notes?list-type=2&prefix=b%2F&start-after=b%2F1&delimiter=",
        ),
        &[],
        b"",
    )
    .await;
    assert!(listed.says("<Prefix>b/</Prefix>"), "{}", listed.text);
    assert!(
        listed.says("<StartAfter>b/1</StartAfter>"),
        "{}",
        listed.text
    );
    assert!(!listed.says("<Delimiter>"), "{}", listed.text);
    assert!(listed.says("<KeyCount>1</KeyCount>"), "{}", listed.text);
    assert!(listed.says("<Key>b/2</Key>"), "{}", listed.text);
    let missing = ran(&catalog, (Method::GET, "/notes/c"), &[], b"").await;
    assert!(
        missing.says("<Message>no such key</Message>"),
        "{}",
        missing.text
    );
    let unsigned = reply::fault(&Fault::AccessDenied);
    let (_, sent) = unsigned.into_parts();
    let bytes = sent
        .collect()
        .await
        .map(Collected::to_bytes)
        .unwrap_or_default();
    assert!(
        String::from_utf8_lossy(&bytes).contains("<Message>AccessDenied</Message>"),
        "{bytes:?}"
    );
}

#[tokio::test]
async fn a_put_too_long_or_over_an_object_is_refused() {
    let catalog = Catalog::new(Memory::default());
    let _made = ran(&catalog, (Method::PUT, "/notes"), &[], b"").await;
    let long = vec![0; crate::MOST_BODY + 1];
    let large = ran(&catalog, (Method::PUT, "/notes/a"), &[], &long).await;
    assert_eq!(large.status, StatusCode::BAD_REQUEST);
    assert!(large.says("EntityTooLarge"), "{}", large.text);
    let absent = [("if-none-match", "*")];
    assert_eq!(
        ran(&catalog, (Method::PUT, "/notes/a"), &absent, b"x")
            .await
            .status,
        StatusCode::OK
    );
    let over = ran(&catalog, (Method::PUT, "/notes/a"), &absent, b"y").await;
    assert_eq!(over.status, StatusCode::PRECONDITION_FAILED);
    assert!(over.says("PreconditionFailed"), "{}", over.text);
    assert_eq!(
        reply::fault(&Fault::Refused(Refused::Store(Failed::new("down")))).status(),
        StatusCode::INTERNAL_SERVER_ERROR
    );
}

/// A gate that takes one key, [`KEY`], to the space kept in memory.
#[derive(Debug, Default)]
struct Hall(Memory);

const KEY: &str = "OLEAPHTESTKEY";

impl Store for &Memory {
    async fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>, Failed> {
        (**self).get(key).await
    }

    async fn scan(&self, start: &[u8], end: &[u8], most: usize) -> Result<Found, Failed> {
        (**self).scan(start, end, most).await
    }

    async fn put(&self, key: Vec<u8>, value: Vec<u8>, when: When) -> Result<Put, Failed> {
        (**self).put(key, value, when).await
    }

    async fn delete(&self, key: Vec<u8>) -> Result<(), Failed> {
        (**self).delete(key).await
    }

    async fn hold(&self, key: &[u8], chunk: &Chunk) -> Result<(), Failed> {
        (**self).hold(key, chunk).await
    }

    async fn chunk(&self, key: &[u8], name: ChunkName) -> Result<Option<Chunk>, Failed> {
        (**self).chunk(key, name).await
    }
}

impl Gate for Hall {
    type Store<'gate> = &'gate Memory;

    async fn access(&self, id: &str) -> Option<Access> {
        (id == KEY).then(|| Access::new(SpaceId::new(3), SECRET.to_owned()))
    }

    fn store(&self, _space: SpaceId) -> Self::Store<'_> {
        &self.0
    }

    fn now(&self) -> SystemTime {
        moment(1_800_000_000)
    }
}

/// `method` of `target` with `body`, signed by `secret` of [`KEY`] at
/// 2027-01-15T08:00:00Z, as an S3 client sends it.
fn signed(
    (method, target): (Method, &str),
    secret: &str,
    body: &[u8],
) -> hyper::Request<Full<Bytes>> {
    let digest = Sha256::digest(body)
        .iter()
        .fold(String::new(), |mut digits, byte| {
            let _written = write!(digits, "{byte:02x}");
            digits
        });
    let mut sent = headers(&[
        ("host", "localhost"),
        ("x-amz-content-sha256", &digest),
        ("x-amz-date", "20270115T080000Z"),
        (
            "authorization",
            &format!(
                "AWS4-HMAC-SHA256 Credential={KEY}/20270115/auto/s3/aws4_request,SignedHeaders=host;x-amz-content-sha256;x-amz-date,Signature=00"
            ),
        ),
    ]);
    let target_uri = uri(target);
    let signature = Signed::of(&sent)
        .and_then(|signed| signed.signature(secret, (&method, &target_uri, &sent)))
        .unwrap_or_default();
    let authorization = format!(
        "AWS4-HMAC-SHA256 Credential={KEY}/20270115/auto/s3/aws4_request, SignedHeaders=host;x-amz-content-sha256;x-amz-date, Signature={signature}"
    );
    if let Ok(value) = HeaderValue::from_str(&authorization) {
        let _earlier = sent.insert(AUTHORIZATION, value);
    }
    let mut request = hyper::Request::new(Full::new(Bytes::copy_from_slice(body)));
    *request.method_mut() = method;
    *request.uri_mut() = target_uri;
    *request.headers_mut() = sent;
    request
}

/// How long an entry point may take to answer.
const ANSWER_WITHIN: Duration = Duration::from_secs(10);

/// What the entry point at `address` answers `request`.
async fn sent(address: SocketAddr, request: hyper::Request<Full<Bytes>>) -> Answer {
    let Ok(stream) = TcpStream::connect(address).await else {
        panic!("no connection to {address}");
    };
    let Ok((mut sender, connection)) = handshake(TokioIo::new(stream)).await else {
        panic!("no handshake with {address}");
    };
    let _connection = tokio::spawn(connection);
    let answer = tokio::time::timeout(ANSWER_WITHIN, sender.send_request(request)).await;
    let Ok(Ok(response)) = answer else {
        panic!("no response from {address}: {answer:?}");
    };
    let (parts, body) = response.into_parts();
    let bytes = body
        .collect()
        .await
        .map(Collected::to_bytes)
        .unwrap_or_default();
    Answer::of(parts, &bytes)
}

#[tokio::test]
async fn an_entry_point_answers_requests_its_keys_signed() {
    let Ok(listener) = TcpListener::bind("127.0.0.1:0").await else {
        panic!("no listener");
    };
    let Ok(address) = listener.local_addr() else {
        panic!("no address");
    };
    let serving = tokio::spawn(serve(listener, Arc::new(Hall::default())));

    let made = sent(address, signed((Method::PUT, "/notes"), SECRET, b"")).await;
    assert_eq!(made.status, StatusCode::OK, "{}", made.text);
    let put = sent(
        address,
        signed((Method::PUT, "/notes/a.txt"), SECRET, b"hello world"),
    )
    .await;
    assert_eq!(put.status, StatusCode::OK, "{}", put.text);
    let got = sent(address, signed((Method::GET, "/notes/a.txt"), SECRET, b"")).await;
    assert_eq!(got.status, StatusCode::OK, "{}", got.text);
    assert_eq!(got.text, "hello world");
    let listed = sent(
        address,
        signed((Method::GET, "/notes?list-type=2"), SECRET, b""),
    )
    .await;
    assert!(listed.says("<Key>a.txt</Key>"), "{}", listed.text);

    let failures = || Senders::here().tally(Act::Failure).all();
    let before = failures();
    let forged = sent(
        address,
        signed((Method::GET, "/notes/a.txt"), "not the secret", b""),
    )
    .await;
    assert!(failures() > before, "it goes on record");
    assert_eq!(forged.status, StatusCode::FORBIDDEN);
    assert!(
        forged.says("<Code>SignatureDoesNotMatch</Code>"),
        "{}",
        forged.text
    );
    let mut unknown = signed((Method::GET, "/notes/a.txt"), SECRET, b"");
    let renamed = unknown
        .headers()
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .replace(KEY, "ANOTHERKEY");
    if let Ok(value) = HeaderValue::from_str(&renamed) {
        let _earlier = unknown.headers_mut().insert(AUTHORIZATION, value);
    }
    let stranger = sent(address, unknown).await;
    assert!(
        stranger.says("<Code>InvalidAccessKeyId</Code>"),
        "{}",
        stranger.text
    );
    let mut altered = signed((Method::PUT, "/notes/b.txt"), SECRET, b"hello");
    *altered.body_mut() = Full::new(Bytes::from_static(b"jello"));
    let mismatch = sent(address, altered).await;
    assert!(
        mismatch.says("<Code>XAmzContentSHA256Mismatch</Code>"),
        "{}",
        mismatch.text
    );
    // A body twice as long as an object may be still reaches the
    // signature's check, as chunks with their framing may be that long.
    let mut framed = signed((Method::PUT, "/notes/b.txt"), SECRET, b"hello");
    *framed.body_mut() = Full::new(Bytes::from(vec![0; crate::MOST_INLINE * 2 + 1]));
    let checked = sent(address, framed).await;
    assert!(
        checked.says("<Code>XAmzContentSHA256Mismatch</Code>"),
        "{}",
        checked.text
    );
    // An object's body is taken as it comes, a chunk at a time.
    let long: Vec<u8> = (0..oleaph_client::MOST_CHUNK * 2 + 7)
        .map(|at| u8::try_from(at % 253).unwrap_or(0))
        .collect();
    let put_long = sent(
        address,
        signed((Method::PUT, "/notes/c.bin"), SECRET, &long),
    )
    .await;
    assert_eq!(put_long.status, StatusCode::OK, "{}", put_long.text);
    let got_long = sent(address, signed((Method::GET, "/notes/c.bin"), SECRET, b"")).await;
    assert_eq!(got_long.bytes, long, "read back whole");
    let gone = sent(
        address,
        signed((Method::DELETE, "/notes/a.txt"), SECRET, b""),
    )
    .await;
    assert_eq!(gone.status, StatusCode::NO_CONTENT);
    serving.abort();
}

#[test]
fn a_keyring_reads_a_key_on_each_line() {
    let text = "\n# the notes app\n  NOTESAPP notes 0123456789abcdef  \nLOGS logs fedcba9876543210fedcba\n";
    let keyring: Result<Keyring, _> = text.parse();
    let Ok(keyring) = keyring else {
        panic!("{keyring:?}");
    };
    let notes = keyring.get("NOTESAPP");
    assert_eq!(notes.map(Keyed::space), Some("notes"));
    assert_eq!(
        notes.map(|keyed| keyed.opens(SpaceId::new(3))),
        Some(Access::new(SpaceId::new(3), "0123456789abcdef".to_owned()))
    );
    assert_eq!(keyring.get("LOGS").map(Keyed::space), Some("logs"));
    assert_eq!(keyring.get("notes"), None);
    assert_eq!("".parse(), Ok(Keyring::default()));
    assert_eq!("A notes".parse::<Keyring>(), Err(Unreadable::Line(1)));
    assert_eq!(
        "\nA notes 0123456789abcdef more".parse::<Keyring>(),
        Err(Unreadable::Line(2))
    );
    assert_eq!(
        "A notes 0123456789abcde".parse::<Keyring>(),
        Err(Unreadable::ShortSecret(1))
    );
    assert_eq!(
        "A notes 0123456789abcdef\nA logs 0123456789abcdef".parse::<Keyring>(),
        Err(Unreadable::Twice(2))
    );
}

#[tokio::test]
async fn a_body_beside_the_request_is_taken_up_to_a_bound() {
    let catalog = Catalog::new(Memory::default());
    let short = b"<CreateBucketConfiguration/>";
    let made = ran(&catalog, (Method::PUT, "/short"), &[], short).await;
    assert_eq!(made.status, StatusCode::OK, "a short body: {}", made.text);
    let mut configured = short.to_vec();
    configured.resize(super::MOST_ASIDE, b' ');
    let beside = ran(&catalog, (Method::PUT, "/other"), &[], &configured).await;
    assert_eq!(
        beside.status,
        StatusCode::OK,
        "the longest: {}",
        beside.text
    );
    let aside = vec![0; super::MOST_ASIDE + 1];
    let large = ran(&catalog, (Method::PUT, "/another"), &[], &aside).await;
    assert!(large.says("<Code>EntityTooLarge</Code>"), "{}", large.text);
}

#[tokio::test]
async fn a_body_past_the_entry_is_read_back_from_its_chunks() {
    let catalog = Catalog::new(Memory::default());
    let _made = ran(&catalog, (Method::PUT, "/notes"), &[], b"").await;
    let body: Vec<u8> = (0..crate::MOST_INLINE + 3)
        .map(|at| u8::try_from(at % 251).unwrap_or(0))
        .collect();
    let put = ran(&catalog, (Method::PUT, "/notes/long"), &[], &body).await;
    assert_eq!(put.status, StatusCode::OK, "{}", put.text);
    let got = ran(&catalog, (Method::GET, "/notes/long"), &[], b"").await;
    assert_eq!(got.status, StatusCode::OK);
    assert_eq!(got.bytes, body, "whole");
    let tail = ran(
        &catalog,
        (Method::GET, "/notes/long"),
        &[("range", "bytes=-3")],
        b"",
    )
    .await;
    assert_eq!(tail.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        tail.bytes,
        body.get(crate::MOST_INLINE..).unwrap_or_default(),
        "its tail"
    );
    let head = ran(&catalog, (Method::HEAD, "/notes/long"), &[], b"").await;
    assert_eq!(
        head.header("content-length"),
        Some(body.len().to_string().as_str()),
        "the length, without the body"
    );
    assert!(head.bytes.is_empty(), "no body");
}

/// The text between `<name>` and `</name>` in `text`.
fn element<'a>(text: &'a str, name: &str) -> &'a str {
    text.split_once(&format!("<{name}>"))
        .and_then(|(_, after)| after.split_once(&format!("</{name}>")))
        .map_or("", |(inner, _)| inner)
}

#[test]
fn a_request_about_an_upload_in_parts_is_told_by_its_query() {
    let id = "00112233445566778899aabbccddeeff";
    assert!(matches!(
        asked(&Method::POST, "/notes/v?uploads", &[("content-type", "video/mp4")]),
        Ok(Asked::Upload(_, Uploading::Begin(upload))) if upload == Upload::of(Vec::new()).typed("video/mp4")
    ));
    assert!(matches!(
        asked(&Method::PUT, &format!("/notes/v?partNumber=7&uploadId={id}"), &[]),
        Ok(Asked::Upload(_, Uploading::Part(found, number))) if found.to_string() == id && number.get() == 7
    ));
    assert!(matches!(
        asked(
            &Method::POST,
            &format!("/notes/v?uploadId={id}"),
            &[("if-none-match", "*")]
        ),
        Ok(Asked::Upload(_, Uploading::Complete(_, When::Absent)))
    ));
    assert!(matches!(
        asked(&Method::DELETE, &format!("/notes/v?uploadId={id}"), &[]),
        Ok(Asked::Upload(_, Uploading::Abort(_)))
    ));
    assert_eq!(
        asked(&Method::DELETE, "/notes/v?uploadId=nope", &[]),
        Err(Fault::Refused(Refused::NoSuchUpload)),
        "an id never given"
    );
    for number in ["0", "10001", "x"] {
        assert_eq!(
            asked(
                &Method::PUT,
                &format!("/notes/v?partNumber={number}&uploadId={id}"),
                &[]
            ),
            Err(Fault::InvalidArgument),
            "{number}"
        );
    }
    let copy = [("x-amz-copy-source", "/notes/w")];
    for (method, target, pairs) in [
        (Method::GET, format!("/notes/v?uploadId={id}"), &[][..]),
        (Method::GET, "/notes/v?partNumber=1".to_owned(), &[][..]),
        (
            Method::PUT,
            format!("/notes/v?partNumber=1&uploadId={id}"),
            &copy[..],
        ),
    ] {
        assert_eq!(
            asked(&method, &target, pairs),
            Err(Fault::NotImplemented),
            "{target}"
        );
    }
    assert_eq!(
        asked(&Method::PUT, "/notes/v?uploads", &[]),
        Err(Fault::MethodNotAllowed)
    );
}

#[test]
fn a_completion_lists_its_parts_with_their_tags() {
    let tag = ETag::of(b"part");
    let quoted = tag.to_string();
    let bare = quoted.trim_matches('"');
    let document = format!(
        "<?xml version=\"1.0\"?><CompleteMultipartUpload xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">\
         <Part><ETag>{quoted}</ETag><PartNumber>1</PartNumber></Part>\
         <Part><PartNumber> 3 </PartNumber><ChecksumCRC32>AAAAAA==</ChecksumCRC32><ETag>&quot;{bare}&quot;</ETag></Part>\
         <Part><ETag>{bare}</ETag><PartNumber>2</PartNumber></Part></CompleteMultipartUpload>"
    );
    let number = |n: u16| NonZeroU16::new(n).unwrap_or(NonZeroU16::MIN);
    assert_eq!(
        completion(document.as_bytes()),
        Ok(vec![(number(1), tag), (number(3), tag), (number(2), tag)]),
        "as listed"
    );
    assert_eq!(quoted.parse(), Ok(tag));
    let whole = ETag::of_parts(&[tag, tag]).unwrap_or(tag);
    assert_eq!(whole.to_string().parse(), Ok(whole), "with its count");
    for broken in [
        "<CompleteMultipartUpload></CompleteMultipartUpload>",
        "<Other><Part><ETag>x</ETag><PartNumber>1</PartNumber></Part></Other>",
        "<CompleteMultipartUpload><Part><PartNumber>1</PartNumber></Part></CompleteMultipartUpload>",
        "<CompleteMultipartUpload><Part><ETag>x</ETag><PartNumber>0</PartNumber></Part></CompleteMultipartUpload>",
        "<CompleteMultipartUpload><Part><ETag>x</ETag>",
    ] {
        assert_eq!(
            completion(broken.as_bytes()),
            Err(Fault::MalformedXml),
            "{broken}"
        );
    }
    let short = "<CompleteMultipartUpload><Part><ETag>\"abc\"</ETag><PartNumber>1</PartNumber></Part></CompleteMultipartUpload>";
    assert_eq!(
        completion(short.as_bytes()),
        Err(Fault::Refused(Refused::InvalidPart)),
        "a tag no part has"
    );
}

#[tokio::test]
async fn an_object_is_put_in_parts_and_completed_or_aborted() {
    let catalog = Catalog::new(Memory::default());
    let _made = ran(&catalog, (Method::PUT, "/notes"), &[], b"").await;
    let typed = [("content-type", "video/mp4")];
    let begun = ran(
        &catalog,
        (Method::POST, "/notes/v.mp4?uploads"),
        &typed,
        b"",
    )
    .await;
    assert_eq!(begun.status, StatusCode::OK, "{}", begun.text);
    assert_eq!(element(&begun.text, "Key"), "v.mp4");
    let id = element(&begun.text, "UploadId").to_owned();
    let first: Vec<u8> = (0..crate::LEAST_PART)
        .map(|at| u8::try_from(at % 251).unwrap_or(0))
        .collect();
    let mut tags = Vec::new();
    for (number, body) in [(1, first.as_slice()), (2, b"the end".as_slice())] {
        let target = format!("/notes/v.mp4?partNumber={number}&uploadId={id}");
        let part = ran(&catalog, (Method::PUT, &target), &[], body).await;
        assert_eq!(part.status, StatusCode::OK, "{}", part.text);
        tags.push(part.header("etag").unwrap_or_default().to_owned());
    }
    assert_eq!(
        tags.last().map(String::as_str),
        Some(ETag::of(b"the end").to_string().as_str())
    );
    let listed = tags
        .iter()
        .zip(1..)
        .fold(String::new(), |mut listed, (tag, number)| {
            let _written = write!(
                listed,
                "<Part><PartNumber>{number}</PartNumber><ETag>{tag}</ETag></Part>"
            );
            listed
        });
    let document = format!("<CompleteMultipartUpload>{listed}</CompleteMultipartUpload>");
    let target = format!("/notes/v.mp4?uploadId={id}");
    let done = ran(&catalog, (Method::POST, &target), &[], document.as_bytes()).await;
    assert_eq!(done.status, StatusCode::OK, "{}", done.text);
    assert!(
        element(&done.text, "ETag").ends_with("-2&quot;"),
        "{}",
        done.text
    );
    let got = ran(&catalog, (Method::GET, "/notes/v.mp4"), &[], b"").await;
    assert_eq!(got.status, StatusCode::OK);
    assert_eq!(got.bytes, [first.as_slice(), b"the end"].concat());
    assert_eq!(got.header("content-type"), Some("video/mp4"));
    let again = ran(&catalog, (Method::POST, &target), &[], document.as_bytes()).await;
    assert_eq!(again.status, StatusCode::NOT_FOUND);
    assert!(again.says("<Code>NoSuchUpload</Code>"), "{}", again.text);
}

#[tokio::test]
async fn an_upload_is_aborted_or_refused_parts_too_small() {
    let catalog = Catalog::new(Memory::default());
    let _made = ran(&catalog, (Method::PUT, "/notes"), &[], b"").await;
    let other = ran(&catalog, (Method::POST, "/notes/w?uploads"), &[], b"").await;
    let other = format!("/notes/w?uploadId={}", element(&other.text, "UploadId"));
    let aborted = ran(&catalog, (Method::DELETE, &other), &[], b"").await;
    assert_eq!(aborted.status, StatusCode::NO_CONTENT);
    let gone = ran(&catalog, (Method::DELETE, &other), &[], b"").await;
    assert_eq!(gone.status, StatusCode::NOT_FOUND);
    let small = ran(&catalog, (Method::POST, "/notes/x?uploads"), &[], b"").await;
    let small = element(&small.text, "UploadId").to_owned();
    for number in [1, 2] {
        let target = format!("/notes/x?partNumber={number}&uploadId={small}");
        let _part = ran(&catalog, (Method::PUT, &target), &[], b"tiny").await;
    }
    let tiny = ETag::of(b"tiny");
    let document = format!(
        "<CompleteMultipartUpload><Part><PartNumber>1</PartNumber><ETag>{tiny}</ETag></Part><Part><PartNumber>2</PartNumber><ETag>{tiny}</ETag></Part></CompleteMultipartUpload>"
    );
    let target = format!("/notes/x?uploadId={small}");
    let refused = ran(&catalog, (Method::POST, &target), &[], document.as_bytes()).await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    assert!(
        refused.says("<Code>EntityTooSmall</Code>"),
        "{}",
        refused.text
    );
}

/// A [`Hall`] whose clock is right.
#[derive(Debug, Default)]
struct Open(Hall);

impl Gate for Open {
    type Store<'gate> = &'gate Memory;

    async fn access(&self, id: &str) -> Option<Access> {
        self.0.access(id).await
    }

    fn store(&self, space: SpaceId) -> Self::Store<'_> {
        self.0.store(space)
    }
}

/// The objects under `prefix` of the bucket `notes` at `address`, reached
/// with `secret`.
fn remote(address: SocketAddr, secret: &str) -> Remote {
    let at = format!("http://{address}/notes/deeper");
    let credentials = format!("{KEY} {secret}").parse().unwrap();
    Remote::new(at.parse().unwrap(), credentials).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_remote_reaches_the_objects_under_its_prefix() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let gate = Arc::new(Open::default());
    let serving = tokio::spawn(serve(listener, Arc::clone(&gate)));
    let empty = tokio::task::spawn_blocking(move || {
        let notes = remote(address, SECRET);
        let refused = notes.put("a", b"1").unwrap_err().to_string();
        assert!(refused.contains("NoSuchBucket"), "{refused}");
        assert!(notes.get("a").is_err(), "no bucket is no empty one");
        assert!(notes.part("a", (0, 1)).is_err(), "nor to parts");
    });
    empty.await.unwrap();
    Catalog::new(&gate.0.0)
        .create(&"notes".parse().unwrap(), moment(1))
        .await
        .unwrap();
    let asking = tokio::task::spawn_blocking(move || {
        let notes = remote(address, SECRET);
        assert_eq!(notes.get("a").unwrap(), None);
        notes.remove("a").unwrap();
        assert_eq!(notes.list("").unwrap(), super::Listing::default());
        let long = vec![7; 100_000];
        for (key, body) in [("a", &b"1"[..]), ("a", b"2"), ("b/c", &long), ("b/d", b"")] {
            notes.put(key, body).unwrap();
        }
        assert_eq!(notes.get("a").unwrap().unwrap(), b"2", "the last put");
        assert_eq!(notes.get("b/c").unwrap().unwrap(), long);
        assert!(notes.holds("b/c").unwrap() && !notes.holds("b").unwrap());
        notes.put("e", b"abcdef").unwrap();
        let part = |start, len| notes.part("e", (start, len)).unwrap().unwrap();
        assert_eq!(part(0, 2), b"ab");
        assert_eq!(part(2, 3), b"cde");
        assert_eq!(part(4, 9), b"ef", "as many as there are");
        assert_eq!(part(9, 1), b"");
        assert_eq!(part(1, 0), b"");
        assert_eq!(notes.part("f", (0, 1)).unwrap(), None);
        assert_eq!(notes.part("f", (0, 0)).unwrap(), None);
        notes.remove("e").unwrap();
        let names = |prefix: &str| {
            let listing = notes.list(prefix).unwrap();
            let objects = listing.objects.into_iter().map(|(name, _)| name);
            (objects.collect::<Vec<_>>(), listing.folders)
        };
        let whole =
            |keys: &[&str]| -> Vec<String> { keys.iter().map(|&name| name.to_owned()).collect() };
        assert_eq!(names(""), (whole(&["a"]), whole(&["b"])));
        assert_eq!(names("b/"), (whole(&["c", "d"]), Vec::new()));
        notes.remove("b/c").unwrap();
        assert_eq!(names("b/"), (whole(&["d"]), Vec::new()));
        let place = format!("http://{address}/notes/deeper/a");
        assert_eq!(notes.place("a"), place);
        let forged = remote(address, "forged").get("a").unwrap_err();
        let forged = forged.to_string();
        assert!(forged.contains(&place), "{forged}");
        assert!(forged.contains("SignatureDoesNotMatch"), "{forged}");
    });
    asking.await.unwrap();
    serving.abort();
}

/// A server that gives each of `answers` to one connection, then none.
async fn answering(answers: &'static [&'static str]) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let _answering = tokio::spawn(async move {
        for answer in answers {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut asked = Vec::new();
            while !asked.ends_with(b"\r\n\r\n") {
                asked.push(stream.read_u8().await.unwrap());
            }
            stream.write_all(answer.as_bytes()).await.unwrap();
        }
    });
    address
}

#[tokio::test(flavor = "multi_thread")]
async fn a_remote_asks_again_when_the_server_is_overloaded() {
    let address = answering(&[
        "",
        "HTTP/1.1 503 Slow Down\r\nconnection: close\r\ncontent-length: 0\r\n\r\n",
        "HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-length: 2\r\n\r\nhi",
    ])
    .await;
    let asking = tokio::task::spawn_blocking(move || remote(address, SECRET).get("a"));
    assert_eq!(asking.await.unwrap().unwrap().unwrap(), b"hi");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_knows_no_ranges_is_told_apart() {
    let address =
        answering(&["HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-length: 2\r\n\r\nhi"]).await;
    let asking = tokio::task::spawn_blocking(move || remote(address, SECRET).part("a", (0, 1)));
    let refused = asking.await.unwrap().unwrap_err().to_string();
    assert!(refused.contains("200 OK"), "{refused}");
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_not_there_is_removed_but_not_from_a_bucket_that_is_not() {
    let address = answering(&[
        "HTTP/1.1 404 Not Found\r\nconnection: close\r\ncontent-length: 22\r\n\r\n<Code>NoSuchKey</Code>",
        "HTTP/1.1 404 Not Found\r\nconnection: close\r\ncontent-length: 25\r\n\r\n<Code>NoSuchBucket</Code>",
    ])
    .await;
    let removing = tokio::task::spawn_blocking(move || {
        let notes = remote(address, SECRET);
        (notes.remove("a"), notes.remove("a"))
    });
    let (key, bucket) = removing.await.unwrap();
    key.unwrap();
    let refused = bucket.unwrap_err().to_string();
    assert!(refused.contains("NoSuchBucket"), "{refused}");
}

#[tokio::test]
async fn a_task_may_drop_a_remote() {
    drop(remote(SocketAddr::from(([127, 0, 0, 1], 1)), SECRET));
}

/// The example of signing a `GET` that AWS documents for S3.
#[test]
fn a_request_is_signed_as_aws_documents() {
    let mut sent = headers(&[
        ("host", "examplebucket.s3.amazonaws.com"),
        ("range", "bytes=0-9"),
    ]);
    let key = (
        "AKIAIOSFODNN7EXAMPLE",
        "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
        "us-east-1",
    );
    let at = moment(1_369_353_600);
    let request = (&Method::GET, &uri("/test.txt"), &mut sent);
    assert_eq!(Signed::sign(key, request, b"", at), Ok(()));
    let authorization = sent
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok());
    assert_eq!(
        authorization,
        Some(
            "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request,SignedHeaders=host;range;x-amz-content-sha256;x-amz-date,Signature=f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41"
        )
    );
}
