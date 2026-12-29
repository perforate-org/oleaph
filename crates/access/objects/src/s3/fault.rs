//! Why an S3 entry point refuses a request, as S3 names it.

use hyper::StatusCode;

use crate::catalog::Refused;

/// Why a request failed, as S3 names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Fault {
    /// The request carries no signature an entry point takes.
    AccessDenied,
    /// The access key is not one the entry point knows.
    InvalidAccessKeyId,
    /// The signature is not the key's.
    SignatureDoesNotMatch,
    /// The request was signed too long before or after now.
    RequestTimeTooSkewed,
    /// The body is not what `x-amz-content-sha256` says.
    ContentMismatch,
    /// The bucket's name is not one S3 allows.
    InvalidBucketName,
    /// The key is longer than S3 allows.
    KeyTooLong,
    /// A header or query field does not decode.
    InvalidArgument,
    /// The range is not one this body has.
    InvalidRange,
    /// The method is not one the resource takes.
    MethodNotAllowed,
    /// The request asks for what the entry point does not do yet.
    NotImplemented,
    /// The body is longer than the entry point takes.
    EntityTooLarge,
    /// The body broke off before it ended.
    IncompleteBody,
    /// The XML document of the body does not read as the request's.
    MalformedXml,
    /// The catalog refused.
    Refused(Refused),
}

impl Fault {
    /// The status and S3's code of the fault.
    pub(crate) const fn status_code(&self) -> (StatusCode, &'static str) {
        match self {
            Self::AccessDenied => (StatusCode::FORBIDDEN, "AccessDenied"),
            Self::InvalidAccessKeyId => (StatusCode::FORBIDDEN, "InvalidAccessKeyId"),
            Self::SignatureDoesNotMatch => (StatusCode::FORBIDDEN, "SignatureDoesNotMatch"),
            Self::RequestTimeTooSkewed => (StatusCode::FORBIDDEN, "RequestTimeTooSkewed"),
            Self::ContentMismatch => (StatusCode::BAD_REQUEST, "XAmzContentSHA256Mismatch"),
            Self::InvalidBucketName => (StatusCode::BAD_REQUEST, "InvalidBucketName"),
            Self::KeyTooLong => (StatusCode::BAD_REQUEST, "KeyTooLongError"),
            Self::InvalidArgument => (StatusCode::BAD_REQUEST, "InvalidArgument"),
            Self::InvalidRange => (StatusCode::RANGE_NOT_SATISFIABLE, "InvalidRange"),
            Self::MethodNotAllowed => (StatusCode::METHOD_NOT_ALLOWED, "MethodNotAllowed"),
            Self::NotImplemented => (StatusCode::NOT_IMPLEMENTED, "NotImplemented"),
            Self::EntityTooLarge => (StatusCode::BAD_REQUEST, "EntityTooLarge"),
            Self::IncompleteBody => (StatusCode::BAD_REQUEST, "IncompleteBody"),
            Self::MalformedXml => (StatusCode::BAD_REQUEST, "MalformedXML"),
            Self::Refused(refused) => match refused {
                Refused::NoSuchBucket => (StatusCode::NOT_FOUND, "NoSuchBucket"),
                Refused::BucketExists => (StatusCode::CONFLICT, "BucketAlreadyOwnedByYou"),
                Refused::BucketNotEmpty => (StatusCode::CONFLICT, "BucketNotEmpty"),
                Refused::NoSuchKey => (StatusCode::NOT_FOUND, "NoSuchKey"),
                Refused::TooLarge => (StatusCode::BAD_REQUEST, "EntityTooLarge"),
                Refused::MetadataTooLarge => (StatusCode::BAD_REQUEST, "MetadataTooLarge"),
                Refused::Precondition => (StatusCode::PRECONDITION_FAILED, "PreconditionFailed"),
                Refused::Outside => (StatusCode::RANGE_NOT_SATISFIABLE, "InvalidRange"),
                Refused::NoSuchUpload => (StatusCode::NOT_FOUND, "NoSuchUpload"),
                Refused::InvalidPart => (StatusCode::BAD_REQUEST, "InvalidPart"),
                Refused::InvalidPartOrder => (StatusCode::BAD_REQUEST, "InvalidPartOrder"),
                Refused::EntityTooSmall => (StatusCode::BAD_REQUEST, "EntityTooSmall"),
                Refused::Owned | Refused::Unvouched => (StatusCode::FORBIDDEN, "AccessDenied"),
                Refused::Corrupt | Refused::Lost | Refused::Store(_) => {
                    (StatusCode::INTERNAL_SERVER_ERROR, "InternalError")
                }
            },
        }
    }

    /// Whether what the request showed to prove whose it is did not hold.
    pub(crate) const fn is_of_proof(&self) -> bool {
        matches!(
            self,
            Self::InvalidAccessKeyId | Self::SignatureDoesNotMatch | Self::RequestTimeTooSkewed
        )
    }

    /// What the fault says, for people.
    pub(crate) fn message(&self) -> String {
        match self {
            Self::Refused(refused) => refused.to_string(),
            Self::AccessDenied
            | Self::InvalidAccessKeyId
            | Self::SignatureDoesNotMatch
            | Self::RequestTimeTooSkewed
            | Self::ContentMismatch
            | Self::InvalidBucketName
            | Self::KeyTooLong
            | Self::InvalidArgument
            | Self::InvalidRange
            | Self::MethodNotAllowed
            | Self::NotImplemented
            | Self::EntityTooLarge
            | Self::IncompleteBody
            | Self::MalformedXml => self.status_code().1.to_owned(),
        }
    }
}

impl From<Refused> for Fault {
    fn from(refused: Refused) -> Self {
        Self::Refused(refused)
    }
}
