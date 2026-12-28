//! An S3-compatible entry point: path-style requests (`/<bucket>/<key>`)
//! signed with AWS Signature Version 4, each on the space its
//! access key opens.
//!
//! | Request | Operation |
//! |---------|-----------|
//! | `GET /` | `ListBuckets` |
//! | `PUT`, `HEAD`, `DELETE /<bucket>` | `CreateBucket`, `HeadBucket`, `DeleteBucket` |
//! | `GET /<bucket>?list-type=2&prefix=…&delimiter=…&max-keys=…&start-after=…&continuation-token=…` | `ListObjectsV2` |
//! | `PUT /<bucket>/<key>` | `PutObject` (`If-None-Match: *`, `Content-Type`, `x-amz-meta-*`), or `CopyObject` with `x-amz-copy-source` |
//! | `GET`, `HEAD /<bucket>/<key>` | `GetObject` (`Range: bytes=…`, `If-Match`), `HeadObject` |
//! | `DELETE /<bucket>/<key>` | `DeleteObject` |
//! | `POST /<bucket>/<key>?uploads` | `CreateMultipartUpload` |
//! | `PUT /<bucket>/<key>?partNumber=…&uploadId=…` | `UploadPart` |
//! | `POST /<bucket>/<key>?uploadId=…` | `CompleteMultipartUpload` |
//! | `DELETE /<bucket>/<key>?uploadId=…` | `AbortMultipartUpload` |
//!
//! What a query or a condition asks beyond these is refused with `501`, never
//! ignored: `DELETE /<bucket>/<key>?tagging` is not to delete the object.
//!
//! A body may be signed by its SHA-256, unsigned, or sent unsigned in
//! `aws-chunked` chunks with trailing checksums, as the AWS SDKs send it
//! by default. A request whose signature does not check out, or that is
//! dated more than 15 minutes from now, answers `403`.
//!
//! [`Remote`] is the other side: a bucket at an S3 server elsewhere.

mod fault;
mod keyring;
mod opening;
mod remote;
mod reply;
mod request;
mod sigv4;
mod text;
mod uploading;

use std::convert::Infallible;
use std::future::Future;
use std::sync::Arc;
use std::time::SystemTime;

use http_body_util::BodyExt as _;
use hyper::body::{Body, Bytes, Incoming};
use hyper::service::service_fn;
use hyper::{Request, StatusCode};
use hyper_util::rt::TokioIo;
use oleaph_shard::SpaceId;
use tokio::net::TcpListener;

use crate::catalog::{Catalog, Filling, Refused};
use crate::s3::fault::Fault;
pub use crate::s3::keyring::{Keyed, Keyring, LEAST_SECRET, Unreadable};
use crate::s3::opening::Opening;
pub use crate::s3::remote::{Address, Credentials, Illegible, Listing, NotAnAddress, Remote};
use crate::s3::reply::{Carried, Reply};
use crate::s3::request::{Asked, At, Read};
use crate::s3::sigv4::Signed;
use crate::s3::uploading::{MOST_COMPLETION, Uploading, completion};
use crate::store::Store;
use crate::view::multipart::Uploads;

/// The most bytes the body of a request that puts no object may hold as
/// it is sent; an object's body is taken as it comes, up to
/// [`MOST_BODY`](crate::MOST_BODY).
const MOST_ASIDE: usize = 64 << 10;

/// What an access key opens: the space whose buckets it reaches,
/// and the secret it signs with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Access {
    space: SpaceId,
    secret: String,
}

impl Access {
    /// A key whose `secret` opens `space`.
    #[must_use]
    pub const fn new(space: SpaceId, secret: String) -> Self {
        Self { space, secret }
    }
}

/// The access keys an entry point takes, and the spaces they open.
pub trait Gate: Send + Sync + 'static {
    /// The keys of a space, as a catalog's store.
    type Store<'gate>: Store
    where
        Self: 'gate;

    /// What the access key `id` opens, if the entry point knows it.
    fn access(&self, id: &str) -> impl Future<Output = Option<Access>> + Send;

    /// The keys of `space`.
    fn store(&self, space: SpaceId) -> Self::Store<'_>;

    /// The moment it is, which a request must be signed near.
    fn now(&self) -> SystemTime {
        SystemTime::now()
    }
}

/// Answers the S3 requests of every connection to `listener` through
/// `gate`, until the task that runs it is dropped.
pub async fn serve<G: Gate>(listener: TcpListener, gate: Arc<G>) {
    loop {
        let stream = oleaph_doors::next(&listener).await;
        let gate = Arc::clone(&gate);
        let service = service_fn(move |request| {
            let gate = Arc::clone(&gate);
            async move { Ok::<_, Infallible>(answer(gate.as_ref(), request).await) }
        });
        drop(tokio::spawn(async move {
            // A connection that breaks ends; the others go on.
            let _ended = hyper::server::conn::http1::Builder::new()
                .serve_connection(TokioIo::new(stream), service)
                .await;
        }));
    }
}

/// The response to `request`.
async fn answer<G: Gate>(gate: &G, request: Request<Incoming>) -> Reply {
    let (parts, body) = request.into_parts();
    match respond(gate, &parts, body).await {
        Ok(reply) => reply,
        Err(fault) => reply::fault(&fault),
    }
}

/// The response to a request of `parts` with the body `body`, once its
/// signature checks out.
async fn respond<G: Gate>(
    gate: &G,
    parts: &hyper::http::request::Parts,
    body: Incoming,
) -> Result<Reply, Fault> {
    let signed = Signed::of(&parts.headers)?;
    let access = gate
        .access(signed.key())
        .await
        .ok_or(Fault::InvalidAccessKeyId)?;
    let request = (&parts.method, &parts.uri, &parts.headers);
    let opening = signed.check(&access.secret, request, gate.now())?.opening();
    let asked = Asked::new(&parts.method, &parts.uri, &parts.headers)?;
    let catalog = Catalog::new(gate.store(access.space));
    run(&catalog, asked, Sent::new(body, opening), gate.now()).await
}

/// The body of a request as it arrives, and how to open it.
struct Sent<B> {
    body: B,
    /// How to open it, until it ended.
    opening: Option<Opening>,
}

impl<B: Body<Data = Bytes> + Unpin> Sent<B> {
    /// The body `body`, opened as `opening` says.
    const fn new(body: B, opening: Opening) -> Self {
        Self {
            body,
            opening: Some(opening),
        }
    }

    /// The next bytes of the body, opened, or `None` once it ended whole.
    async fn next(&mut self) -> Result<Option<Vec<u8>>, Fault> {
        while let Some(opening) = self.opening.as_mut() {
            let data = match self.body.frame().await {
                Some(Ok(frame)) => frame.into_data().unwrap_or_default(),
                Some(Err(_)) => return Err(Fault::IncompleteBody),
                None => break,
            };
            if !data.is_empty() {
                return opening.take(&data).map(Some);
            }
        }
        self.opening.take().map_or(Ok(()), Opening::finish)?;
        Ok(None)
    }

    /// Takes the rest of the body, which only its checks need: at most
    /// [`MOST_ASIDE`] bytes.
    async fn drain(&mut self) -> Result<(), Fault> {
        let _aside = self.gather(MOST_ASIDE).await?;
        Ok(())
    }

    /// The rest of the body, of at most `most` bytes.
    async fn gather(&mut self, most: usize) -> Result<Vec<u8>, Fault> {
        let mut gathered = Vec::new();
        while let Some(bytes) = self.next().await? {
            if gathered.len().saturating_add(bytes.len()) > most {
                return Err(Fault::EntityTooLarge);
            }
            gathered.extend_from_slice(&bytes);
        }
        Ok(gathered)
    }

    /// Fills `filling` with the rest of the body, as it comes.
    async fn pour<S: Store>(
        &mut self,
        catalog: &Catalog<S>,
        filling: &mut Filling,
    ) -> Result<(), Fault> {
        while let Some(bytes) = self.next().await? {
            catalog.fill(filling, &bytes).await?;
        }
        Ok(())
    }
}

/// Runs `asked` on `catalog`, at `now`, with the body `sent`.
async fn run<S: Store, B: Body<Data = Bytes> + Unpin>(
    catalog: &Catalog<S>,
    asked: Asked,
    mut sent: Sent<B>,
    now: SystemTime,
) -> Result<Reply, Fault> {
    let taken = matches!(
        asked,
        Asked::PutObject(..) | Asked::Upload(_, Uploading::Part(..) | Uploading::Complete(..))
    );
    if !taken {
        sent.drain().await?;
    }
    Ok(match asked {
        Asked::ListBuckets => reply::buckets(&catalog.buckets().await?),
        Asked::CreateBucket(bucket) => {
            catalog.create(&bucket, now).await?;
            reply::empty(StatusCode::OK)
        }
        Asked::DeleteBucket(bucket) => {
            catalog.remove(&bucket).await?;
            reply::empty(StatusCode::NO_CONTENT)
        }
        Asked::HeadBucket(bucket) => {
            let _bucket = catalog.bucket(&bucket).await?;
            reply::empty(StatusCode::OK)
        }
        Asked::ListObjects(bucket, listing, shown) => {
            reply::listed(&bucket, &shown, &catalog.list(&bucket, listing).await?)
        }
        Asked::PutObject((bucket, key), upload, when) => {
            let mut filling = catalog.filling((&bucket, &key)).await?;
            sent.pour(catalog, &mut filling).await?;
            reply::put(catalog.finish(filling, upload, when, now).await?.etag())
        }
        Asked::CopyObject((from_bucket, from_key), (to_bucket, to_key)) => {
            let from = (&from_bucket, &from_key);
            reply::copied(&catalog.copy(from, (&to_bucket, &to_key), now).await?)
        }
        Asked::GetObject((bucket, key), read, range, expected) => {
            let entry = catalog.get(&bucket, &key).await?;
            if !expected.takes(&entry.etag()) {
                return Err(Refused::Precondition.into());
            }
            let within = range
                .map(|range| range.of(entry.size()).ok_or(Fault::InvalidRange))
                .transpose()?;
            let part = match read {
                Read::Get => {
                    let (start, end) = within.unwrap_or_else(|| (0, entry.size()));
                    let at = (&bucket, &key);
                    Carried::Bytes(catalog.read(at, &entry, start..end).await?)
                }
                Read::Head => Carried::Nothing,
            };
            reply::object(&entry, part, within)
        }
        Asked::DeleteObject((bucket, key)) => {
            catalog.delete(&bucket, &key).await?;
            reply::empty(StatusCode::NO_CONTENT)
        }
        Asked::Upload(at, uploading) => upload(catalog, (at, uploading), sent, now).await?,
    })
}

/// Runs `uploading`, of an upload in parts to `at`, on `catalog`, at
/// `now`, with the body `sent`.
async fn upload<S: Store, B: Body<Data = Bytes> + Unpin>(
    catalog: &Catalog<S>,
    ((bucket, key), uploading): (At, Uploading),
    mut sent: Sent<B>,
    now: SystemTime,
) -> Result<Reply, Fault> {
    let uploads = Uploads::of(catalog);
    Ok(match uploading {
        Uploading::Begin(upload) => {
            let id = uploads.begin((&bucket, &key), upload, now).await?;
            reply::begun(&bucket, &key, id)
        }
        Uploading::Part(id, number) => {
            let mut filling = uploads.part((&bucket, &key, id), number).await?;
            sent.pour(catalog, &mut filling).await?;
            reply::put(uploads.finish_part(filling, (id, number), now).await?)
        }
        Uploading::Complete(id, when) => {
            let listed = completion(&sent.gather(MOST_COMPLETION).await?)?;
            let entry = uploads
                .complete((&bucket, &key, id), &listed, when, now)
                .await?;
            reply::completed(&bucket, &key, &entry)
        }
        Uploading::Abort(id) => {
            uploads.abort((&bucket, &key, id)).await?;
            reply::empty(StatusCode::NO_CONTENT)
        }
    })
}

#[cfg(test)]
mod tests;
