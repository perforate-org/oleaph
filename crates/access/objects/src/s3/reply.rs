//! What an S3 entry point answers: XML documents, an object's headers
//! and body, and errors.

use std::fmt::Write as _;

use http_body_util::Full;
use hyper::body::Bytes;
use hyper::header::{
    ACCEPT_RANGES, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, ETAG, HeaderName, HeaderValue,
    LAST_MODIFIED,
};
use hyper::{Response, StatusCode};
use oleaph_storage::BucketName;

use crate::catalog::Listed;
use crate::entry::{Bucket, ETag, Entry};
use crate::name::ObjectKey;
use crate::s3::fault::Fault;
use crate::s3::request::Shown;
use crate::s3::text::{base64_encode, http_date, iso8601, xml};
use crate::upload::UploadId;

/// The namespace S3's XML documents are in.
const XMLNS: &str = "http://s3.amazonaws.com/doc/2006-03-01/";

/// What a response is.
pub(crate) type Reply = Response<Full<Bytes>>;

/// The response that tells of `fault`: S3's XML error document.
pub(crate) fn fault(fault: &Fault) -> Reply {
    let (status, code) = fault.status_code();
    let body = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Error><Code>{code}</Code><Message>{}</Message></Error>",
        xml(&fault.message())
    );
    document(status, body)
}

/// A response with `status` and no body.
pub(crate) fn empty(status: StatusCode) -> Reply {
    let mut reply = Response::new(Full::new(Bytes::new()));
    *reply.status_mut() = status;
    reply
}

/// A response with `status` whose body is the XML `body`.
fn document(status: StatusCode, body: String) -> Reply {
    let mut reply = Response::new(Full::new(Bytes::from(body)));
    *reply.status_mut() = status;
    set(&mut reply, CONTENT_TYPE, "application/xml");
    reply
}

/// Sets `name` of `reply` to `value`, when it is a header's value.
fn set(reply: &mut Reply, name: HeaderName, value: &str) {
    if let Ok(value) = HeaderValue::from_str(value) {
        let _earlier = reply.headers_mut().insert(name, value);
    }
}

/// The response to `ListBuckets`: the buckets no app owns, as an app's
/// own are closed to S3 clients.
pub(crate) fn buckets(buckets: &[(BucketName, Bucket)]) -> Reply {
    let mut body = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<ListAllMyBucketsResult xmlns=\"{XMLNS}\"><Owner><ID>oleaph</ID></Owner><Buckets>"
    );
    for (name, bucket) in buckets
        .iter()
        .filter(|(_, bucket)| bucket.owner().is_none())
    {
        let _written = write!(
            body,
            "<Bucket><Name>{}</Name><CreationDate>{}</CreationDate></Bucket>",
            xml(&name.to_string()),
            iso8601(bucket.created())
        );
    }
    body.push_str("</Buckets></ListAllMyBucketsResult>");
    document(StatusCode::OK, body)
}

/// The response to `ListObjectsV2` of `bucket`.
pub(crate) fn listed(bucket: &BucketName, shown: &Shown, listed: &Listed) -> Reply {
    let count = listed
        .objects()
        .len()
        .saturating_add(listed.prefixes().len());
    let mut body = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<ListBucketResult xmlns=\"{XMLNS}\"><Name>{}</Name>",
        xml(&bucket.to_string())
    );
    shown.echo(&mut body);
    let truncated = listed.next().is_some();
    let _written = write!(
        body,
        "<KeyCount>{count}</KeyCount><IsTruncated>{truncated}</IsTruncated>"
    );
    if let Some(next) = listed.next() {
        let _token = write!(
            body,
            "<NextContinuationToken>{}</NextContinuationToken>",
            base64_encode(next.as_bytes())
        );
    }
    for (key, entry) in listed.objects() {
        let _content = write!(
            body,
            "<Contents><Key>{}</Key><LastModified>{}</LastModified><ETag>{}</ETag><Size>{}</Size><StorageClass>STANDARD</StorageClass></Contents>",
            xml(key.as_str()),
            iso8601(entry.created()),
            xml(&entry.etag().to_string()),
            entry.size()
        );
    }
    for prefix in listed.prefixes() {
        let _prefix = write!(
            body,
            "<CommonPrefixes><Prefix>{}</Prefix></CommonPrefixes>",
            xml(prefix)
        );
    }
    body.push_str("</ListBucketResult>");
    document(StatusCode::OK, body)
}

/// The response to `PutObject` or `UploadPart`: the `ETag` of what it
/// put.
pub(crate) fn put(etag: ETag) -> Reply {
    let mut reply = empty(StatusCode::OK);
    set(&mut reply, ETAG, &etag.to_string());
    reply
}

/// The response to `CreateMultipartUpload` of `key` in `bucket`: the
/// upload's id.
pub(crate) fn begun(bucket: &BucketName, key: &ObjectKey, id: UploadId) -> Reply {
    let body = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<InitiateMultipartUploadResult xmlns=\"{XMLNS}\"><Bucket>{}</Bucket><Key>{}</Key><UploadId>{id}</UploadId></InitiateMultipartUploadResult>",
        xml(&bucket.to_string()),
        xml(key.as_str())
    );
    document(StatusCode::OK, body)
}

/// The response to `CompleteMultipartUpload` of `key` in `bucket`, whose
/// entry is `entry`.
pub(crate) fn completed(bucket: &BucketName, key: &ObjectKey, entry: &Entry) -> Reply {
    let (bucket, key) = (xml(&bucket.to_string()), xml(key.as_str()));
    let body = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<CompleteMultipartUploadResult xmlns=\"{XMLNS}\"><Location>/{bucket}/{key}</Location><Bucket>{bucket}</Bucket><Key>{key}</Key><ETag>{}</ETag></CompleteMultipartUploadResult>",
        xml(&entry.etag().to_string())
    );
    document(StatusCode::OK, body)
}

/// The response to `CopyObject`.
pub(crate) fn copied(entry: &Entry) -> Reply {
    let body = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<CopyObjectResult xmlns=\"{XMLNS}\"><LastModified>{}</LastModified><ETag>{}</ETag></CopyObjectResult>",
        iso8601(entry.created()),
        xml(&entry.etag().to_string())
    );
    document(StatusCode::OK, body)
}

/// The response to `GetObject` or `HeadObject` of `entry`: `part`, the
/// bytes `within` of its body if a range was asked, or all of it.
pub(crate) fn object(entry: &Entry, part: Carried, within: Option<(u64, u64)>) -> Reply {
    let length = within.map_or_else(|| entry.size(), |(start, end)| end.saturating_sub(start));
    let status = if within.is_some() {
        StatusCode::PARTIAL_CONTENT
    } else {
        StatusCode::OK
    };
    let mut reply = Response::new(Full::new(match part {
        Carried::Bytes(bytes) => Bytes::from(bytes),
        Carried::Nothing => Bytes::new(),
    }));
    *reply.status_mut() = status;
    set(&mut reply, CONTENT_TYPE, entry.content_type());
    set(&mut reply, CONTENT_LENGTH, &length.to_string());
    set(&mut reply, ETAG, &entry.etag().to_string());
    set(&mut reply, LAST_MODIFIED, &http_date(entry.created()));
    set(&mut reply, ACCEPT_RANGES, "bytes");
    if let Some((start, end)) = within {
        let last = end.saturating_sub(1);
        let shown_range = format!("bytes {start}-{last}/{}", entry.size());
        set(&mut reply, CONTENT_RANGE, &shown_range);
    }
    for (name, value) in entry.metadata() {
        if let Ok(name) = HeaderName::try_from(format!("x-amz-meta-{name}")) {
            set(&mut reply, name, value);
        }
    }
    reply
}

/// What a response to a read of an object carries of its body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Carried {
    /// These bytes of it.
    Bytes(Vec<u8>),
    /// None: it only says what the body is.
    Nothing,
}
