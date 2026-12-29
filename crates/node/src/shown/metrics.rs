//! Metrics: what each replica of the node is doing, as a Prometheus page
//! served over HTTP at `/metrics`, when `run --metrics <addr>` asks for
//! one.
//!
//! The page is [`Store::metrics`], then which of its members of committees are
//! behind, then what became of the chunks of large
//! objects ([`Chunks::metrics`]), then how far the copies of buckets are
//! ([`copies::metrics`]), then how the archiving goes when the node archives
//! ([`Archiving::metrics`]), then how the apps answered ([`watch::metrics`]),
//! then how often those who come in from each network did too much, built
//! when it is asked for.

use std::future;
use std::io;
use std::net::SocketAddr;
use std::time::Duration;

use oleaph_bft::Height;
use oleaph_bft::dag::Standing;
use oleaph_doors::senders::{Act, Senders};
use oleaph_http::Views;
use oleaph_metrics::{Exposition, Label, Values};
use oleaph_net::Store;
use oleaph_shard::ShardId;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

use crate::charter::Committees;
use crate::chores::archive::Archiving;
use crate::chores::balance::homes::Round;
use crate::client::chunks::Chunks;
use crate::client::keeping::copies;
use crate::client::watch;

/// How long a scraper may take to send its request and read the page.
const PATIENCE: Duration = Duration::from_secs(5);

/// The largest request head read; a longer one is answered as it stands.
const HEAD: usize = 8 << 10;

const BEHIND: Values = Values::gauge(
    "oleaph_committee_member_behind",
    "1 while this node's member of a BFT shard catches up with the others.",
);

const HEIGHT: Values = Values::gauge(
    "oleaph_committee_member_height",
    "The last height of a BFT shard that this node's member applied.",
);

const ACTS: Values = Values::counter(
    "oleaph_sender_acts_total",
    "Requests that came to this node, and failures of those who came to prove who they are.",
);

const BEYOND: Values = Values::counter(
    "oleaph_sender_acts_beyond_pace_total",
    "Those of them that were more than one address or network may do in time.",
);

/// Where scrapers connect, when the node serves metrics.
#[derive(Debug)]
pub struct Endpoint {
    listener: Option<TcpListener>,
}

impl Endpoint {
    /// Listens at `addr`, or nowhere when it is `None`.
    ///
    /// # Errors
    ///
    /// When `addr` cannot be bound.
    pub async fn bind(addr: Option<SocketAddr>) -> io::Result<Self> {
        let listener = match addr {
            Some(addr) => Some(TcpListener::bind(addr).await?),
            None => None,
        };
        Ok(Self { listener })
    }

    /// Where it listens, if anywhere.
    ///
    /// # Errors
    ///
    /// When the socket cannot say.
    pub fn local_addr(&self) -> io::Result<Option<SocketAddr>> {
        self.listener
            .as_ref()
            .map(TcpListener::local_addr)
            .transpose()
    }

    /// The next scraper; never, when it listens nowhere.
    ///
    /// # Errors
    ///
    /// When accepting fails.
    pub async fn accept(&self) -> io::Result<TcpStream> {
        match &self.listener {
            Some(listener) => Ok(listener.accept().await?.0),
            None => future::pending().await,
        }
    }
}

/// What a node's page of metrics tells of besides its replicas' logs.
#[derive(Debug, Clone, Copy)]
pub struct Beside<'node> {
    chunks: &'node Chunks,
    archiving: Option<&'node Archiving>,
    committees: &'node Committees,
    views: &'node Views,
    homes: &'node Round,
}

impl<'node> Beside<'node> {
    /// The large objects in `chunks`, and the archives of `archiving`, if the
    /// node makes any; and how the apps of its replicas, `committees` among
    /// them, answered, and it with their pages, as `views` counts; and what
    /// the last round of placing replicas, `homes`, found.
    #[must_use]
    pub const fn new(
        (chunks, archiving): (&'node Chunks, Option<&'node Archiving>),
        (committees, views): (&'node Committees, &'node Views),
        homes: &'node Round,
    ) -> Self {
        Self {
            chunks,
            archiving,
            committees,
            views,
            homes,
        }
    }
}

/// Answers one request on `stream`: the page of `store` and what is
/// `beside` it for `GET /metrics`, and 404 for anything else. A scraper slower than
/// five seconds is dropped.
///
/// # Errors
///
/// When the stream fails or the scraper is too slow.
pub async fn answer(store: &Store, beside: Beside<'_>, stream: TcpStream) -> io::Result<()> {
    tokio::time::timeout(PATIENCE, respond(store, beside, stream))
        .await
        .map_err(io::Error::other)?
}

async fn respond(store: &Store, beside: Beside<'_>, mut stream: TcpStream) -> io::Result<()> {
    let head = read_head(&mut stream).await?;
    let (status, body) = if head.starts_with(b"GET /metrics ") {
        let archived = beside.archiving.map(Archiving::metrics);
        (
            "200 OK",
            [
                store.metrics(),
                members(
                    beside
                        .committees
                        .iter()
                        .map(|(shard, member)| (*shard, member.standing(), member.height())),
                ),
                beside.chunks.metrics(),
                copies::metrics(store),
                archived.unwrap_or_default(),
                beside.homes.metrics(),
                watch::metrics((store, beside.committees), beside.views).await,
                senders(Senders::here()),
            ]
            .concat(),
        )
    } else {
        ("404 Not Found", "not found; try /metrics\n".to_owned())
    };
    let response = format!(
        "HTTP/1.1 {status}\r\ncontent-type: text/plain; version=0.0.4\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await?;
    stream.shutdown().await
}

/// The page that says how the member of each shard stands. One that is behind
/// counts as one that failed: whoever stops members in turn waits for it.
fn members(standings: impl IntoIterator<Item = (ShardId, Standing, Height)>) -> String {
    let mut out = Exposition::default();
    for (shard, standing, height) in standings {
        let behind = u64::from(standing == Standing::Behind);
        let labels = [Label::new("shard", &shard.get())];
        out.value(&BEHIND, &labels, behind);
        out.value(&HEIGHT, &labels, height.get());
    }
    out.into_text()
}

/// The page that says how much the `senders` did.
fn senders(senders: &Senders) -> String {
    let mut out = Exposition::default();
    for act in Act::ALL {
        let tally = senders.tally(act);
        let labels = [Label::new("act", &act)];
        out.value(&ACTS, &labels, tally.all());
        out.value(&BEYOND, &labels, tally.beyond());
    }
    out.into_text()
}

/// Reads up to the blank line that ends a request's head, or [`HEAD`]
/// bytes, whichever comes first.
async fn read_head(stream: &mut (impl AsyncRead + Unpin)) -> io::Result<Vec<u8>> {
    let mut head = Vec::new();
    let mut chunk = [0_u8; 1024];
    while head.len() < HEAD && !head.windows(4).any(|end| end == b"\r\n\r\n") {
        let read = stream.read(&mut chunk).await?;
        let Some(bytes) = chunk.get(..read).filter(|bytes| !bytes.is_empty()) else {
            break;
        };
        head.extend_from_slice(bytes);
    }
    Ok(head)
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncRead, AsyncReadExt as _};

    use oleaph_doors::Network;

    use super::{Act, HEAD, Height, Senders, ShardId, Standing, members, read_head, senders};

    #[test]
    fn a_member_that_is_behind_is_told_of() {
        let page = members([
            (ShardId::new(40), Standing::Abreast, Height::new(9)),
            (ShardId::new(41), Standing::Behind, Height::new(5)),
        ]);
        assert!(page.contains("oleaph_committee_member_behind{shard=\"40\"} 0\n"));
        assert!(page.contains("oleaph_committee_member_behind{shard=\"41\"} 1\n"));
        assert!(page.contains("oleaph_committee_member_height{shard=\"41\"} 5\n"));
    }

    #[test]
    fn what_senders_did_is_told_without_who_they_are() {
        let of = Senders::default();
        let network = Network::of([203, 0, 113, 7].into());
        for _ in 0..=Act::Failure.pace().at_once() + 9 {
            of.count(network, Act::Failure);
        }
        of.count(None, Act::Request);
        let page = senders(&of);
        assert!(page.contains("oleaph_sender_acts_total{act=\"request\"} 1\n"));
        assert!(page.contains("oleaph_sender_acts_total{act=\"failure\"} 70\n"));
        assert!(page.contains("oleaph_sender_acts_beyond_pace_total{act=\"request\"} 0\n"));
        assert!(!page.contains("oleaph_sender_acts_beyond_pace_total{act=\"failure\"} 0\n"));
        assert!(!page.contains("203"), "{page}");
    }

    /// What `read_head` takes from a client that sends `parts`, each read
    /// apart from the next.
    async fn head_of(parts: Vec<Vec<u8>>) -> Vec<u8> {
        let mut stream: Box<dyn AsyncRead + Send + Unpin> = Box::new(tokio::io::empty());
        for part in parts.into_iter().rev() {
            stream = Box::new(std::io::Cursor::new(part).chain(stream));
        }
        read_head(&mut stream).await.unwrap()
    }

    #[tokio::test]
    async fn a_head_is_read_to_its_blank_line_or_its_limit() {
        let split = vec![b"GET /met".to_vec(), b"rics HTTP/1.1\r\n\r\n".to_vec()];
        assert_eq!(
            head_of(split).await,
            b"GET /metrics HTTP/1.1\r\n\r\n",
            "across two segments"
        );
        let endless = vec![vec![b'x'; HEAD + 4096]];
        assert_eq!(
            head_of(endless).await.len(),
            HEAD,
            "no further than the limit"
        );
        assert!(
            head_of(Vec::new()).await.is_empty(),
            "a client that hangs up"
        );
    }
}
