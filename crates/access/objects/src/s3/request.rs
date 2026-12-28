//! What an S3 request asks, read from its method, path, query and
//! headers.

use std::fmt::Write as _;

use hyper::header::{CONTENT_TYPE, HeaderMap, HeaderName, IF_MATCH, IF_NONE_MATCH, RANGE};
use hyper::{Method, Uri};
use oleaph_storage::BucketName;

use crate::catalog::{Listing, Resume};
use crate::entry::{ETag, Upload};
use crate::name::ObjectKey;
use crate::s3::fault::Fault;
use crate::s3::text::{base64_decode, percent_decode, query_pairs, xml};
use crate::s3::uploading::{Named, Uploading, named};
use crate::store::When;

/// The header that names the object a `PUT` copies.
const COPY_SOURCE: &str = "x-amz-copy-source";

/// Where the headers start that say of which source a copy is made.
const COPY_CONDITIONS: &str = "x-amz-copy-source-if-";

/// The header that says whether a copy keeps the metadata of its source.
const METADATA_DIRECTIVE: &str = "x-amz-metadata-directive";

/// Where the user's metadata headers start.
const METADATA: &str = "x-amz-meta-";

/// An object, by its bucket and key.
pub(crate) type At = (BucketName, ObjectKey);

/// Whether a read returns the body or only what is known of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Read {
    /// `GET`: the body too.
    Get,
    /// `HEAD`: only the headers.
    Head,
}

/// The bytes of a body a read asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Range {
    /// From the first offset to the second, both included.
    Within(u64, u64),
    /// From the offset to the end.
    From(u64),
    /// The last so many bytes.
    Last(u64),
}

impl Range {
    /// The first offset and the end (excluded) of the range in a body of
    /// `size` bytes, or `None` when it starts past the end.
    pub(crate) fn of(self, size: u64) -> Option<(u64, u64)> {
        let (start, end) = match self {
            Self::Within(start, last) => (start, last.saturating_add(1).min(size)),
            Self::From(start) => (start, size),
            Self::Last(count) => (size.saturating_sub(count), size),
        };
        (start < end).then_some((start, end))
    }
}

/// Which object a read is of, as `If-Match` says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Expected {
    /// Whichever is there.
    Any,
    /// One that has one of these tags.
    Tagged(Vec<ETag>),
}

impl Expected {
    /// What `headers` expect. A tag that no object here has is left out, and
    /// so met by none.
    fn of(headers: &HeaderMap) -> Result<Self, Fault> {
        let mut tags = Vec::new();
        for value in headers.get_all(IF_MATCH) {
            let value = value.to_str().map_err(|_| Fault::InvalidArgument)?;
            if value.trim() == "*" {
                return Ok(Self::Any);
            }
            tags.extend(value.split(',').filter_map(|tag| tag.parse::<ETag>().ok()));
        }
        Ok(if headers.contains_key(IF_MATCH) {
            Self::Tagged(tags)
        } else {
            Self::Any
        })
    }

    /// Whether an object tagged `tag` is one of them.
    pub(crate) fn takes(&self, tag: &ETag) -> bool {
        match self {
            Self::Any => true,
            Self::Tagged(tags) => tags.contains(tag),
        }
    }
}

/// What a request asks of the space its key opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Asked {
    /// `GET /`.
    ListBuckets,
    /// `PUT /<bucket>`.
    CreateBucket(BucketName),
    /// `DELETE /<bucket>`.
    DeleteBucket(BucketName),
    /// `HEAD /<bucket>`.
    HeadBucket(BucketName),
    /// `GET /<bucket>`.
    ListObjects(BucketName, Listing, Shown),
    /// `PUT /<bucket>/<key>`.
    PutObject(At, Upload, When),
    /// `PUT /<bucket>/<key>` with `x-amz-copy-source`.
    CopyObject(At, At),
    /// `GET` or `HEAD /<bucket>/<key>`.
    GetObject(At, Read, Option<Range>, Expected),
    /// `DELETE /<bucket>/<key>`.
    DeleteObject(At),
    /// A request about an upload in parts to an object.
    Upload(At, Uploading),
}

/// What a listing echoes of its request.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Shown {
    /// `prefix`.
    prefix: String,
    /// `delimiter`.
    delimiter: Option<String>,
    /// `max-keys`.
    most: usize,
    /// `start-after`.
    after: Option<String>,
    /// `continuation-token`.
    token: Option<String>,
}

impl Shown {
    /// Writes what it echoes into `body`, as `ListObjectsV2` does.
    pub(crate) fn echo(&self, body: &mut String) {
        let _prefix = write!(body, "<Prefix>{}</Prefix>", xml(&self.prefix));
        if let Some(delimiter) = &self.delimiter {
            let _written = write!(body, "<Delimiter>{}</Delimiter>", xml(delimiter));
        }
        let _most = write!(body, "<MaxKeys>{}</MaxKeys>", self.most);
        if let Some(after) = &self.after {
            let _written = write!(body, "<StartAfter>{}</StartAfter>", xml(after));
        }
        if let Some(token) = &self.token {
            let _written = write!(
                body,
                "<ContinuationToken>{}</ContinuationToken>",
                xml(token)
            );
        }
    }
}

impl Asked {
    /// What a request of `method` to `uri` with `headers` asks. An
    /// object put is put with the body as it comes.
    pub(crate) fn new(method: &Method, uri: &Uri, headers: &HeaderMap) -> Result<Self, Fault> {
        let path = uri.path().strip_prefix('/').unwrap_or_default();
        let (bucket, key) = match path.split_once('/') {
            Some((bucket, key)) => (bucket, Some(key)),
            None => (path, None),
        };
        if bucket.is_empty() {
            return if *method == Method::GET {
                Ok(Self::ListBuckets)
            } else {
                Err(Fault::MethodNotAllowed)
            };
        }
        let bucket: BucketName = bucket.parse().map_err(|_| Fault::InvalidBucketName)?;
        let key = key.filter(|key| !key.is_empty());
        let Some(key) = key else {
            return Self::of_bucket(method, uri, bucket);
        };
        let key: ObjectKey = percent_decode(key)
            .and_then(|key| String::from_utf8(key).ok())
            .ok_or(Fault::InvalidArgument)?
            .parse()
            .map_err(|_| Fault::KeyTooLong)?;
        let at = (bucket, key);
        if let Some(uploading) = uploading(method, uri.query().unwrap_or_default(), headers)? {
            return Ok(Self::Upload(at, uploading));
        }
        match *method {
            Method::GET => Self::read(at, Read::Get, headers),
            Method::HEAD => Self::read(at, Read::Head, headers),
            Method::DELETE => match when(headers)? {
                When::Always => Ok(Self::DeleteObject(at)),
                When::Absent => Err(Fault::NotImplemented),
            },
            Method::PUT => match headers.get(COPY_SOURCE) {
                Some(source) => {
                    plain_copy(headers)?;
                    Ok(Self::CopyObject(source_of(source.as_bytes())?, at))
                }
                None => Ok(Self::PutObject(at, upload(headers)?, when(headers)?)),
            },
            _ => Err(Fault::MethodNotAllowed),
        }
    }

    /// The `read` of the object `at` that `headers` tell of.
    fn read(at: At, read: Read, headers: &HeaderMap) -> Result<Self, Fault> {
        let expected = Expected::of(headers)?;
        Ok(Self::GetObject(at, read, range(headers)?, expected))
    }

    /// What a request of `method` to `uri` asks of `bucket` itself.
    fn of_bucket(method: &Method, uri: &Uri, bucket: BucketName) -> Result<Self, Fault> {
        // Only a listing reads its query. `?policy` and its like name a part
        // of the bucket, which must not be taken for the bucket.
        if *method != Method::GET && named(uri.query().unwrap_or_default())? != Named::Nothing {
            return Err(Fault::NotImplemented);
        }
        match *method {
            Method::PUT => Ok(Self::CreateBucket(bucket)),
            Method::DELETE => Ok(Self::DeleteBucket(bucket)),
            Method::HEAD => Ok(Self::HeadBucket(bucket)),
            Method::GET => {
                let (listing, shown) = listing(uri.query().unwrap_or_default())?;
                Ok(Self::ListObjects(bucket, listing, shown))
            }
            _ => Err(Fault::MethodNotAllowed),
        }
    }
}

/// What a request of `method` to an object, with `query` and `headers`,
/// asks of an upload in parts, or `None` for a request about the object
/// itself.
fn uploading(
    method: &Method,
    query: &str,
    headers: &HeaderMap,
) -> Result<Option<Uploading>, Fault> {
    Ok(Some(match (named(query)?, method.as_str()) {
        (Named::Nothing, _) => return Ok(None),
        (Named::Uploads, "POST") => Uploading::Begin(upload(headers)?),
        (Named::Part(_, _), "PUT") if headers.contains_key(COPY_SOURCE) => {
            // `UploadPartCopy`.
            return Err(Fault::NotImplemented);
        }
        (Named::Part(id, number), "PUT") => Uploading::Part(id, number),
        (Named::Upload(id), "POST") => Uploading::Complete(id, when(headers)?),
        (Named::Upload(id), "DELETE") => Uploading::Abort(id),
        // `ListParts`, `ListMultipartUploads` and a read of one part.
        (Named::Upload(_) | Named::Part(..) | Named::Uploads, "GET" | "HEAD") => {
            return Err(Fault::NotImplemented);
        }
        _ => return Err(Fault::MethodNotAllowed),
    }))
}

/// The listing a query asks for, and what it echoes.
fn listing(query: &str) -> Result<(Listing, Shown), Fault> {
    let mut listing = Listing::all();
    let mut shown = Shown {
        most: crate::catalog::MOST_LISTED,
        ..Shown::default()
    };
    for (name, value) in query_pairs(query).ok_or(Fault::InvalidArgument)? {
        match name.as_str() {
            "prefix" => {
                listing = listing.under(value.clone());
                shown.prefix = value;
            }
            "delimiter" => {
                listing = listing.split_at(value.clone());
                shown.delimiter = Some(value).filter(|value| !value.is_empty());
            }
            "max-keys" => {
                let most: usize = value.parse().map_err(|_| Fault::InvalidArgument)?;
                listing = listing.at_most(most);
                shown.most = most.min(crate::catalog::MOST_LISTED);
            }
            "start-after" => {
                listing = listing.after(value.clone());
                shown.after = Some(value);
            }
            "continuation-token" => {
                let resume = base64_decode(&value).ok_or(Fault::InvalidArgument)?;
                listing = listing.resuming(Resume::from_bytes(resume));
                shown.token = Some(value);
            }
            "list-type" | "encoding-type" | "fetch-owner" => {}
            _ => return Err(Fault::NotImplemented),
        }
    }
    Ok((listing, shown))
}

/// The range a `Range` header asks for, if any.
fn range(headers: &HeaderMap) -> Result<Option<Range>, Fault> {
    let Some(asked) = headers.get(RANGE) else {
        return Ok(None);
    };
    let asked = asked.to_str().map_err(|_| Fault::InvalidRange)?;
    let bytes = asked.strip_prefix("bytes=").ok_or(Fault::InvalidRange)?;
    let (start, end) = bytes.split_once('-').ok_or(Fault::InvalidRange)?;
    let number = |text: &str| text.trim().parse::<u64>().map_err(|_| Fault::InvalidRange);
    match (start.trim().is_empty(), end.trim().is_empty()) {
        (true, false) => Ok(Some(Range::Last(number(end)?))),
        (false, true) => Ok(Some(Range::From(number(start)?))),
        (false, false) => {
            let (start, end) = (number(start)?, number(end)?);
            if start > end {
                return Err(Fault::InvalidRange);
            }
            Ok(Some(Range::Within(start, end)))
        }
        (true, true) => Err(Fault::InvalidRange),
    }
}

/// The object `x-amz-copy-source` names: `<bucket>/<key>`, percent
/// encoded, with or without a leading `/`.
fn source_of(source: &[u8]) -> Result<At, Fault> {
    let source = std::str::from_utf8(source).map_err(|_| Fault::InvalidArgument)?;
    let source = source.strip_prefix('/').unwrap_or(source);
    let source = percent_decode(source)
        .and_then(|source| String::from_utf8(source).ok())
        .ok_or(Fault::InvalidArgument)?;
    let (bucket, key) = source.split_once('/').ok_or(Fault::InvalidArgument)?;
    let bucket = bucket.parse().map_err(|_| Fault::InvalidBucketName)?;
    Ok((bucket, key.parse().map_err(|_| Fault::KeyTooLong)?))
}

/// What a `PUT` of an object uploads.
fn upload(headers: &HeaderMap) -> Result<Upload, Fault> {
    let mut upload = Upload::of(Vec::new());
    if let Some(content_type) = headers.get(CONTENT_TYPE) {
        let content_type = content_type.to_str().map_err(|_| Fault::InvalidArgument)?;
        upload = upload.typed(content_type);
    }
    for (name, value) in headers {
        if let Some(name) = name.as_str().strip_prefix(METADATA) {
            let value = value.to_str().map_err(|_| Fault::InvalidArgument)?;
            upload = upload.noting(name, value);
        }
    }
    Ok(upload)
}

/// Takes a copy that keeps the metadata of its source and is made whatever
/// the source and the target hold. No other is made yet.
fn plain_copy(headers: &HeaderMap) -> Result<(), Fault> {
    let mut names = headers.keys().map(HeaderName::as_str);
    let source_bound = names.any(|name| name.starts_with(COPY_CONDITIONS));
    let directive = headers.get(METADATA_DIRECTIVE);
    let keeps = directive.is_none_or(|directive| directive.as_bytes() == b"COPY");
    match when(headers)? {
        When::Always if keeps && !source_bound => Ok(()),
        When::Always | When::Absent => Err(Fault::NotImplemented),
    }
}

/// When a change is made: only over nothing when it says
/// `If-None-Match: *`. Any other condition is not one it keeps yet.
fn when(headers: &HeaderMap) -> Result<When, Fault> {
    if headers.contains_key(IF_MATCH) {
        return Err(Fault::NotImplemented);
    }
    match headers.get(IF_NONE_MATCH) {
        Some(value) if value.as_bytes() == b"*" => Ok(When::Absent),
        Some(_) => Err(Fault::NotImplemented),
        None => Ok(When::Always),
    }
}
