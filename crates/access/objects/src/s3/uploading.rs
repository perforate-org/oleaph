//! What a request about an upload in parts asks: S3's multipart
//! uploads, told apart by their query, and the parts a completion lists.

use std::num::NonZeroU16;

use crate::catalog::Refused;
use crate::entry::{ETag, Upload};
use crate::s3::fault::Fault;
use crate::s3::text::query_pairs;
use crate::store::When;
use crate::upload::{MOST_PARTS, UploadId};

/// The most bytes the body of a completion may hold: room for every
/// part S3 takes, each listed with its tag and checksums.
pub(crate) const MOST_COMPLETION: usize = 2 << 20;

/// What a request asks of an upload in parts to an object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Uploading {
    /// `POST /<bucket>/<key>?uploads`: `CreateMultipartUpload`.
    Begin(Upload),
    /// `PUT /<bucket>/<key>?partNumber=…&uploadId=…`: `UploadPart`.
    Part(UploadId, NonZeroU16),
    /// `POST /<bucket>/<key>?uploadId=…`: `CompleteMultipartUpload`,
    /// with the parts it keeps in its body.
    Complete(UploadId, When),
    /// `DELETE /<bucket>/<key>?uploadId=…`: `AbortMultipartUpload`.
    Abort(UploadId),
}

/// What of an upload in parts a query names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Named {
    /// Nothing: the request is about the object.
    Nothing,
    /// `uploads`: uploads to begin.
    Uploads,
    /// `uploadId`: an upload.
    Upload(UploadId),
    /// `uploadId` and `partNumber`: a part of an upload.
    Part(UploadId, NonZeroU16),
}

/// What of an upload in parts `query` names. Whatever else it names is not
/// the object itself, such as its `?tagging`, and must not be taken for it.
pub(crate) fn named(query: &str) -> Result<Named, Fault> {
    let (mut uploads, mut id, mut number) = (None, None, None);
    for (name, value) in query_pairs(query).ok_or(Fault::InvalidArgument)? {
        match name.as_str() {
            "uploads" => uploads = Some(()),
            // S3 answers an id it never gave as an upload it does not have.
            "uploadId" => id = Some(value.parse().map_err(|_| Refused::NoSuchUpload)?),
            "partNumber" => {
                let parsed = value.parse::<u16>().ok().and_then(NonZeroU16::new);
                let within = parsed.filter(|parsed_number| parsed_number.get() <= MOST_PARTS);
                number = Some(within.ok_or(Fault::InvalidArgument)?);
            }
            // The AWS SDKs repeat here what the request does.
            "x-id" => {}
            _ => return Err(Fault::NotImplemented),
        }
    }
    match (uploads, id, number) {
        (None, None, None) => Ok(Named::Nothing),
        (Some(()), None, None) => Ok(Named::Uploads),
        (None, Some(id), None) => Ok(Named::Upload(id)),
        (None, Some(id), Some(number)) => Ok(Named::Part(id, number)),
        // A read of one part of an object, or a mix S3 does not take.
        _ => Err(Fault::NotImplemented),
    }
}

/// The parts a `CompleteMultipartUpload` document lists, each a number
/// and the tag it was put with, in the order listed.
pub(crate) fn completion(body: &[u8]) -> Result<Vec<(NonZeroU16, ETag)>, Fault> {
    let text = std::str::from_utf8(body).map_err(|_| Fault::MalformedXml)?;
    let (_, mut rest) = text
        .split_once("<CompleteMultipartUpload")
        .ok_or(Fault::MalformedXml)?;
    let mut parts = Vec::new();
    while let Some((_, after)) = rest.split_once("<Part>") {
        let (part, next) = after.split_once("</Part>").ok_or(Fault::MalformedXml)?;
        let number = inner(part, "PartNumber")?
            .parse::<u16>()
            .ok()
            .and_then(NonZeroU16::new)
            .ok_or(Fault::MalformedXml)?;
        let tag = inner(part, "ETag")?
            .replace("&quot;", "\"")
            .replace("&#34;", "\"");
        parts.push((
            number,
            tag.parse::<ETag>().map_err(|_| Refused::InvalidPart)?,
        ));
        rest = next;
    }
    if parts.is_empty() {
        return Err(Fault::MalformedXml);
    }
    Ok(parts)
}

/// The text inside the element `name` of `part`, trimmed.
fn inner<'a>(part: &'a str, name: &str) -> Result<&'a str, Fault> {
    let (_, after) = part
        .split_once(&format!("<{name}>"))
        .ok_or(Fault::MalformedXml)?;
    let (text, _) = after
        .split_once(&format!("</{name}>"))
        .ok_or(Fault::MalformedXml)?;
    Ok(text.trim())
}
