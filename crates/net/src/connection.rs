//! The client side: one persistent QUIC connection per peer, one
//! bidirectional stream per request. A client's requests to a node share
//! one connection too, so only the first pays for the handshake.
//!
//! A request is written whole and the stream finished; the answer is read
//! to the end of the stream. Its first byte says what it is: a Raft
//! message for a replica, or a call on the meta shard. QUIC multiplexes the streams, so a large
//! snapshot does not hold up heartbeats, and one connection carries every
//! request to a peer for as long as it stays up. A broken connection is
//! dropped and the next request opens a new one.
//!
//! Raft mail, which nothing answers, goes instead on one unidirectional
//! stream per link, kept open: its first byte names the channel, then
//! each message is framed by its length ([`frame`]). A courier posts the
//! next batch as soon as the last is written, in order, without waiting
//! for the peer to take it in.

pub(crate) mod losses;

use std::collections::BTreeMap;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use oleaph_client::{Mismatch, Reach, Reply, Request};
use oleaph_codec::put_bytes;
use oleaph_crypto::Principal;
use oleaph_meta::{Answer, Ask, Call};
use oleaph_raft::{Connection, Failure, Message, NodeId, Peer, Response, Said, Transport};
use oleaph_release::Speech;
use oleaph_shard::ShardId;
use parking_lot::Mutex;
use quinn::TransportErrorCode;
use quinn::crypto::rustls::QuicClientConfig;
use rustls::AlertDescription;
use tokio::time::{Instant, timeout};

use crate::frame::{self, MAX_MESSAGE};
use crate::steer::{Steer, Steered};
use crate::tls::{Identity, peer_key};

/// What a stream carries, as its first byte says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Channel {
    /// A [`Message`] for a replica, answered by a [`Response`].
    Raft,
    /// A [`Call`] on the meta shard, answered by an [`Answer`].
    Meta,
    /// A client's [`Request`], answered by a [`Reply`].
    Client,
    /// The same, after the client's introduction, which says whom it speaks
    /// for: for as long as the client does not know that the node read one on
    /// the connection.
    Introduced,
    /// A message of a shard's BFT consensus, framed with the shard's id,
    /// answered by nothing once the replica took it in.
    Bft,
    /// A [`Steer`] on the shards a node leads, answered by a [`Steered`].
    Steer,
    /// Messages published on channels at another node, posted one after
    /// another and answered by nothing.
    Publish,
    /// The id of a shard its node leads, answered by a copy of it.
    Copy,
    /// A question about what the apps of a node logged, answered as
    /// [`Logging`](crate::Logging) does.
    Logs,
    /// A letter that a client wrote to the node, which whoever asks passes on,
    /// answered by what the node signs.
    Letter,
}

impl Channel {
    const RAFT: u8 = 1;
    const META: u8 = 2;
    const CLIENT: u8 = 3;
    const BFT: u8 = 4;
    const STEER: u8 = 5;
    const PUBLISH: u8 = 6;
    const INTRODUCED: u8 = 7;
    const COPY: u8 = 8;
    const LOGS: u8 = 9;
    const LETTER: u8 = 10;

    const fn tag(self) -> u8 {
        match self {
            Self::Raft => Self::RAFT,
            Self::Meta => Self::META,
            Self::Client => Self::CLIENT,
            Self::Bft => Self::BFT,
            Self::Steer => Self::STEER,
            Self::Publish => Self::PUBLISH,
            Self::Introduced => Self::INTRODUCED,
            Self::Copy => Self::COPY,
            Self::Logs => Self::LOGS,
            Self::Letter => Self::LETTER,
        }
    }

    /// Who says what is on it.
    const fn speech(self) -> Speech {
        match self {
            Self::Client | Self::Introduced | Self::Letter => Speech::Clients,
            Self::Raft
            | Self::Meta
            | Self::Bft
            | Self::Steer
            | Self::Publish
            | Self::Copy
            | Self::Logs => Speech::Nodes,
        }
    }

    /// The channel that the `bytes` of a stream are on, and the rest of them,
    /// where the two ends talk as `speech`, which has no other channels.
    pub(crate) fn split(speech: Speech, bytes: &[u8]) -> Option<(Self, &[u8])> {
        let (tag, rest) = bytes.split_first()?;
        let channel = match *tag {
            Self::RAFT => Self::Raft,
            Self::META => Self::Meta,
            Self::CLIENT => Self::Client,
            Self::BFT => Self::Bft,
            Self::STEER => Self::Steer,
            Self::PUBLISH => Self::Publish,
            Self::INTRODUCED => Self::Introduced,
            Self::COPY => Self::Copy,
            Self::LOGS => Self::Logs,
            Self::LETTER => Self::Letter,
            _ => return None,
        };
        (channel.speech() == speech).then_some((channel, rest))
    }
}

/// How long a call on the meta shard may take, the leader's commit
/// included.
const ASK_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a node that copies a shard may send nothing of it: it reads
/// all of the shard's keys first.
const COPY_TIMEOUT: Duration = Duration::from_secs(300);

/// How many microseconds each byte of a request is given to travel: an app
/// a controller installs from afar holds tens of megabytes.
const TRAVELS: u64 = 8;

/// How long a request of `length` bytes may travel before it is answered.
fn travel(length: usize) -> Duration {
    Duration::from_micros(
        u64::try_from(length)
            .unwrap_or(u64::MAX)
            .saturating_mul(TRAVELS),
    )
}

/// How long a client's request waits for a connection to a node before the
/// client asks another, however slowly a machine that answers shakes hands.
const DIAL_TIMEOUT: Duration = Duration::from_secs(1);

/// The server name sent in the handshake. Peers are known by key, not
/// name, so it is the same for all.
const SERVER_NAME: &str = "oleaph";

/// How long a link that failed to post waits before it shakes hands with
/// its peer again, unless it heard nothing from the peer: that took its
/// time already.
const REDIAL: Duration = Duration::from_secs(1);

/// Whether a link whose post failed `since` ago still waits before it
/// dials again.
fn resting(since: Option<Duration>) -> bool {
    since.is_some_and(|since| since < REDIAL)
}

/// What `error` says keeps this end and the peer from talking, if it is that:
/// the TLS alert that ended the handshake, and which end sent it.
fn mismatch(error: &quinn::ConnectionError) -> Option<Mismatch> {
    let ended = |code, alert: AlertDescription| code == TransportErrorCode::crypto(alert.into());
    match error {
        quinn::ConnectionError::ConnectionClosed(closed) => {
            if ended(closed.error_code, AlertDescription::NoApplicationProtocol) {
                return Some(Mismatch::Release);
            }
            ended(closed.error_code, AlertDescription::AccessDenied).then_some(Mismatch::Stranger)
        }
        quinn::ConnectionError::TransportError(error) => {
            ended(error.code, AlertDescription::AccessDenied).then_some(Mismatch::Impostor)
        }
        quinn::ConnectionError::VersionMismatch
        | quinn::ConnectionError::ApplicationClosed(_)
        | quinn::ConnectionError::Reset
        | quinn::ConnectionError::TimedOut
        | quinn::ConnectionError::LocallyClosed
        | quinn::ConnectionError::CidsExhausted => None,
    }
}

/// `error` of a connection, as what a link failed with: of the kind
/// [`io::ErrorKind::TimedOut`] if nothing came from the peer for as long as
/// a connection waits, as from one that is down, and a [`Mismatch`] if the
/// two do not talk.
fn lost(error: quinn::ConnectionError) -> io::Error {
    if let Some(mismatch) = mismatch(&error) {
        return io::Error::new(io::ErrorKind::ConnectionRefused, mismatch);
    }
    if error == quinn::ConnectionError::TimedOut {
        return io::Error::from(error);
    }
    io::Error::other(error)
}

/// `error` of a stream a link writes to, as what the link failed with
/// ([`lost`]).
fn cut(error: quinn::WriteError) -> io::Error {
    if let quinn::WriteError::ConnectionLost(error) = error {
        return lost(error);
    }
    io::Error::other(error)
}

/// `error` of a stream a link reads an answer from, as what the link failed
/// with ([`lost`]).
fn unread(error: quinn::ReadToEndError) -> io::Error {
    if let quinn::ReadToEndError::Read(quinn::ReadError::ConnectionLost(error)) = error {
        return lost(error);
    }
    io::Error::other(error)
}

/// `error` of a request that the peer did not get, as [`Reach::reach`] says
/// so.
fn unsent(error: io::Error) -> io::Error {
    let kind = io::ErrorKind::NotConnected;
    Mismatch::of(&error).map_or_else(
        || io::Error::new(kind, error),
        |mismatch| io::Error::new(kind, mismatch),
    )
}

/// Opens [`QuicLink`]s from one endpoint.
#[derive(Debug, Clone)]
pub struct Quic {
    endpoint: quinn::Endpoint,
    identity: Identity,
    transport: Arc<quinn::TransportConfig>,
    /// The connection a client's requests to each node go over, with the
    /// peer it reached: shared by every clone.
    reached: Arc<Mutex<BTreeMap<NodeId, Reached>>>,
    /// Whom a client's requests say it speaks for, as it encodes: nothing
    /// when they say none.
    introduction: Arc<[u8]>,
}

/// A connection kept to a node.
#[derive(Debug)]
struct Reached {
    peer: Peer,
    connection: quinn::Connection,
    met: Met,
}

/// Whether a node answered a client on a connection, and so read whom it
/// speaks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Met {
    NotYet,
    Before,
}

impl Quic {
    /// Asks `node`, reached as `peer`, to `steer` the shards it leads, on
    /// a connection of its own, as a call on the meta shard does: the
    /// meta shard's leader asks each node once in a while.
    ///
    /// # Errors
    ///
    /// When `steer` does not encode, the node cannot be reached in time,
    /// or its answer does not decode.
    pub async fn steer(&self, node: NodeId, peer: &Peer, steer: &Steer) -> io::Result<Steered> {
        let asked = steer.encode()?;
        let reply = self.asked((node, peer), Channel::Steer, &asked).await?;
        Steered::decode(&reply).map_err(io::Error::other)
    }

    /// Asks `node`, reached as `peer`, `question` about what its apps logged,
    /// on a connection of its own: what its [`Logging`](crate::Logging)
    /// answers. It shows whom it speaks for, if it is
    /// [introduced](Self::introduced).
    ///
    /// # Errors
    ///
    /// When the node cannot be reached in time.
    pub async fn logs(&self, node: NodeId, peer: &Peer, question: &[u8]) -> io::Result<Vec<u8>> {
        let mut asked = Vec::new();
        put_bytes(&mut asked, &self.introduction)?;
        asked.extend_from_slice(question);
        self.asked((node, peer), Channel::Logs, &asked).await
    }

    /// Whether `key` is what it connects with itself.
    #[must_use]
    pub fn holds(&self, key: &oleaph_crypto::VerifyingKey) -> bool {
        self.identity.key().is_some_and(|own| own.key() == key)
    }

    /// What `node`, reached as `peer`, answers `bytes` on `channel`, in time.
    async fn asked(
        &self,
        (node, peer): (NodeId, &Peer),
        channel: Channel,
        bytes: &[u8],
    ) -> io::Result<Vec<u8>> {
        let mut link = self.connect(node, peer);
        timeout(ASK_TIMEOUT, link.exchange(channel, bytes))
            .await
            .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))?
    }

    /// Asks `node`, reached as `peer`, for a copy of `shard`, for a backup
    /// ([`Backup::add`](oleaph_raft::Backup::add)): `None` unless it leads
    /// the shard.
    ///
    /// # Errors
    ///
    /// When the node cannot be reached, or stops sending.
    pub async fn copy(
        &self,
        node: NodeId,
        peer: &Peer,
        shard: ShardId,
    ) -> io::Result<Option<Vec<u8>>> {
        let late = |_| io::Error::from(io::ErrorKind::TimedOut);
        let mut link = self.connect(node, peer);
        let id = shard.get().to_le_bytes();
        let asked = link.asked(Channel::Copy, &id);
        let mut answer = timeout(ASK_TIMEOUT, asked).await.map_err(late)??;
        // Longer than any other answer may be, so read as it comes.
        let mut copy = Vec::new();
        while let Some(chunk) = timeout(COPY_TIMEOUT, answer.read_chunk(usize::MAX, true))
            .await
            .map_err(late)?
            .map_err(io::Error::other)?
        {
            copy.extend_from_slice(&chunk.bytes);
        }
        Ok((!copy.is_empty()).then_some(copy))
    }

    pub(crate) fn new(
        endpoint: quinn::Endpoint,
        identity: Identity,
        transport: Arc<quinn::TransportConfig>,
    ) -> Self {
        Self {
            endpoint,
            identity,
            transport,
            reached: Arc::default(),
            introduction: Arc::default(),
        }
    }

    /// The same, over connections of its own, for a client that writes as
    /// `signer`: it shows the nodes that it speaks for whom that does, with
    /// the first request on each connection. A node that does not know the
    /// client lets it read what is theirs.
    #[cfg(feature = "bft")]
    #[must_use]
    pub fn introduced(self, signer: &oleaph_client::Signer) -> Self {
        let introduction = self.identity.key().and_then(|key| {
            let mut bytes = Vec::new();
            let introduction = oleaph_client::Introduction::new(signer, key.key());
            introduction.encode(&mut bytes).ok().map(|()| bytes)
        });
        Self {
            introduction: introduction.unwrap_or_default().into(),
            reached: Arc::default(),
            ..self
        }
    }

    /// How many nodes a connection is kept open to, for the requests of
    /// a client.
    #[must_use]
    pub fn kept_connections(&self) -> usize {
        self.reached.lock().len()
    }

    /// A link to `node`, reached as `peer`, over the connection kept for
    /// a client's requests to it, if one is kept and still open.
    fn reaching(&self, node: NodeId, peer: &Peer) -> QuicLink {
        let mut link = self.link(node, peer, Speech::Clients);
        let reached = self.reached.lock();
        let open = reached
            .get(&node)
            .filter(|reached| reached.peer == *peer && reached.connection.close_reason().is_none());
        if let Some(open) = open {
            link.connection = Some(open.connection.clone());
            link.met = open.met;
        }
        drop(reached);
        link
    }

    /// A link to `node`, reached as `peer`, whose connection is open: the
    /// one kept, or a new one, which is kept as soon as it opens. It goes
    /// on opening though the request that asked for it is given up
    /// meanwhile, and forgets the one kept if it does not open, so that a node that nothing waits for, asked once in a
    /// while whether it is back, is connected to by the next time.
    async fn opened(&self, node: NodeId, peer: &Peer) -> io::Result<QuicLink> {
        let mut link = self.reaching(node, peer);
        if link.connection.is_some() {
            return Ok(link);
        }
        let reached = Arc::clone(&self.reached);
        let peer = peer.clone();
        let opening = tokio::spawn(async move {
            let opened = timeout(DIAL_TIMEOUT, link.connection()).await;
            let opened = opened.map_err(io::Error::from).flatten();
            let mut reached = reached.lock();
            let _replaced = match &opened {
                Ok(open) => {
                    let connection = open.clone();
                    let met = Met::NotYet;
                    reached.insert(
                        node,
                        Reached {
                            peer,
                            connection,
                            met,
                        },
                    )
                }
                Err(_) => reached.remove(&node),
            };
            drop(reached);
            opened.map(|_| link)
        });
        opening.await.map_err(io::Error::other)?
    }

    /// Keeps `link`'s connection for the next request to `node`, reached
    /// as `peer`, or forgets the one kept when the request failed.
    fn kept(&self, node: NodeId, peer: &Peer, link: QuicLink, outcome: Outcome) {
        let mut reached = self.reached.lock();
        match (outcome, link.connection) {
            (Outcome::Answered, Some(open)) => {
                let answered = Reached {
                    peer: peer.clone(),
                    connection: open,
                    met: Met::Before,
                };
                let _replaced = reached.insert(node, answered);
            }
            (Outcome::Answered, None) | (Outcome::Failed, _) => {
                let _forgotten = reached.remove(&node);
            }
        }
    }

    /// The node at `addr` whose key `principal` is the hash of, with that
    /// key, which the node shows as it shakes hands.
    ///
    /// # Errors
    ///
    /// When none answers there in time, or a [`Mismatch`] when one does that
    /// holds another key or does not talk to this client.
    pub async fn seek(&self, addr: SocketAddr, principal: Principal) -> io::Result<Peer> {
        let config = self.configured(self.identity.seeking(principal))?;
        let connecting = self.endpoint.connect_with(config, addr, SERVER_NAME);
        let connecting = connecting.map_err(io::Error::other)?;
        let connection = timeout(DIAL_TIMEOUT, connecting).await?.map_err(lost)?;
        peer_key(&connection)
            .map(|key| Peer::new(addr, key))
            .ok_or_else(|| io::Error::other("the node showed no key"))
    }

    /// What `node`, reached as `peer`, answers to `letter`, which a client wrote
    /// to it.
    ///
    /// # Errors
    ///
    /// When it does not answer in time.
    #[cfg(feature = "bft")]
    pub async fn pass_on(&self, node: NodeId, peer: &Peer, letter: &[u8]) -> io::Result<Vec<u8>> {
        self.sent((node, peer), Sent::Letter(letter), ASK_TIMEOUT)
            .await
    }

    /// What `node`, reached as `peer`, answers to what is `sent` over the
    /// connection kept for it, within `patience`.
    async fn sent(
        &self,
        (node, peer): (NodeId, &Peer),
        sent: Sent<'_>,
        patience: Duration,
    ) -> io::Result<Vec<u8>> {
        let mut link = self.opened(node, peer).await.map_err(unsent)?;
        let reply = timeout(patience, link.sent(sent))
            .await
            .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))
            .and_then(|reply| reply)
            // A peer that turns the client down does so before it reads.
            .map_err(|error| match Mismatch::of(&error) {
                Some(_) => unsent(error),
                None => error,
            });
        let outcome = if reply.is_ok() {
            Outcome::Answered
        } else {
            Outcome::Failed
        };
        self.kept(node, peer, link, outcome);
        reply
    }

    fn client_config(&self, peer: &Peer, speech: Speech) -> io::Result<quinn::ClientConfig> {
        self.configured(self.identity.client(peer.key(), speech))
    }

    /// A link to `target`, reached as `peer`, which talks to it as `speech`.
    fn link(&self, target: NodeId, peer: &Peer, speech: Speech) -> QuicLink {
        QuicLink {
            target,
            quic: self.clone(),
            peer: peer.clone(),
            speech,
            connection: None,
            posting: None,
            broke: None,
            met: Met::NotYet,
        }
    }

    fn configured(
        &self,
        tls: Result<rustls::ClientConfig, rustls::Error>,
    ) -> io::Result<quinn::ClientConfig> {
        let tls = tls.map_err(io::Error::other)?;
        let quic = QuicClientConfig::try_from(tls).map_err(io::Error::other)?;
        let mut config = quinn::ClientConfig::new(Arc::new(quic));
        let _configured = config.transport_config(Arc::clone(&self.transport));
        Ok(config)
    }
}

impl Transport for Quic {
    type Connection = QuicLink;

    fn connect(&self, target: NodeId, peer: &Peer) -> QuicLink {
        self.link(target, peer, Speech::Nodes)
    }
}

/// The persistent connection to one peer.
#[derive(Debug)]
pub struct QuicLink {
    target: NodeId,
    /// Where it connects from, and how it shakes hands.
    quic: Quic,
    /// Who it connects to: the handshake expects the peer's key. A link
    /// over a kept connection never shakes hands, so it makes the
    /// configuration for one only when it opens a connection.
    peer: Peer,
    /// As whom it talks to the peer.
    speech: Speech,
    connection: Option<quinn::Connection>,
    /// The stream it posts on, in order, over `connection`.
    posting: Option<Posting>,
    /// When a post last failed on it other than by running out of time, or
    /// as nothing came from the peer: that turned the stream down.
    broke: Option<Instant>,
    /// Whether the peer answered a client on `connection` before.
    met: Met,
}

/// A stream a link posts on.
#[derive(Debug)]
struct Posting {
    stream: quinn::SendStream,
    /// What the Raft messages on it said before, and the next leave out.
    said: Said,
}

/// Something to post, on the channel it goes out on.
#[derive(Debug, Clone, Copy)]
enum Post<'a> {
    /// A Raft message.
    Mail(&'a Message),
    /// The bytes of a message of another channel.
    Bytes(Channel, &'a [u8]),
}

impl Post<'_> {
    const fn channel(self) -> Channel {
        match self {
            Self::Mail(_) => Channel::Raft,
            Self::Bytes(channel, _) => channel,
        }
    }

    /// It as the next frame on a stream that said `said` before.
    fn framed(self, said: &mut Said) -> io::Result<Vec<u8>> {
        match self {
            Self::Mail(message) => frame::framing(|out| message.encode_after(said, out)),
            Self::Bytes(_, bytes) => frame::framed(bytes),
        }
    }
}

impl QuicLink {
    /// The open connection, or a new one.
    async fn connection(&mut self) -> io::Result<quinn::Connection> {
        if let Some(open) = &self.connection
            && open.close_reason().is_none()
        {
            return Ok(open.clone());
        }
        let config = self.quic.client_config(&self.peer, self.speech)?;
        let connecting = self
            .quic
            .endpoint
            .connect_with(config, self.peer.addr(), SERVER_NAME)
            .map_err(io::Error::other)?;
        let connection = connecting.await.map_err(lost)?;
        self.connection = Some(connection.clone());
        self.met = Met::NotYet;
        Ok(connection)
    }

    /// Sends `request` on `channel` on a new stream and reads the answer.
    async fn exchange(&mut self, channel: Channel, request: &[u8]) -> io::Result<Vec<u8>> {
        let mut recv = self.asked(channel, request).await?;
        recv.read_to_end(MAX_MESSAGE).await.map_err(unread)
    }

    /// Sends `request` on `channel` on a new stream, on which the answer
    /// comes.
    async fn asked(&mut self, channel: Channel, request: &[u8]) -> io::Result<quinn::RecvStream> {
        let connection = self.connection().await?;
        let (mut send, recv) = connection.open_bi().await.map_err(lost)?;
        send.write_all(&[channel.tag()]).await.map_err(cut)?;
        send.write_all(request).await.map_err(cut)?;
        send.finish().map_err(io::Error::other)?;
        Ok(recv)
    }

    /// Sends `sent` and reads the answer.
    async fn sent(&mut self, sent: Sent<'_>) -> io::Result<Vec<u8>> {
        match sent {
            Sent::Request(request) => self.requested(request).await,
            #[cfg(feature = "bft")]
            Sent::Letter(letter) => self.exchange(Channel::Letter, letter).await,
        }
    }

    /// Sends a client's `request` and reads the answer, saying whom the
    /// client speaks for if the peer may not have read that yet.
    async fn requested(&mut self, request: &[u8]) -> io::Result<Vec<u8>> {
        let _open = self.connection().await?;
        let introduction = Arc::clone(&self.quic.introduction);
        if self.met == Met::Before || introduction.is_empty() {
            return self.exchange(Channel::Client, request).await;
        }
        let introduced = [&introduction, request].concat();
        self.exchange(Channel::Introduced, &introduced).await
    }

    /// Writes `post` to the stream it posts on, opening one on its
    /// channel first.
    async fn write_posted(&mut self, post: Post<'_>) -> io::Result<()> {
        if self.posting.is_none() {
            let connection = self.connection().await?;
            let mut opened = connection.open_uni().await.map_err(lost)?;
            opened
                .write_all(&[post.channel().tag()])
                .await
                .map_err(cut)?;
            self.posting = Some(Posting {
                stream: opened,
                said: Said::default(),
            });
        }
        let posting = self
            .posting
            .as_mut()
            .ok_or_else(|| io::Error::other("no stream to post on"))?;
        let frame = post.framed(&mut posting.said)?;
        posting.stream.write_chunk(frame.into()).await.map_err(cut)
    }

    /// Writes `post` after those posted before it, within `deadline`. One
    /// it could not write in time breaks the stream, and the connection
    /// with it: the next opens new ones, as a peer may have gone away or
    /// come back. One that failed otherwise does too, but those posted
    /// within [`REDIAL`] after it are lost, as the network may lose them:
    /// not after one that failed as nothing came from the peer, which may
    /// be back any moment. A link posts on one channel only.
    async fn posted(&mut self, post: Post<'_>, deadline: Duration) -> io::Result<()> {
        // A peer that turned the last stream down, as one that does not
        // know this node yet does, would turn the next down too: the link
        // does not shake hands again for every message, only once a while.
        if self.posting.is_none() && resting(self.broke.map(|broke| broke.elapsed())) {
            return Err(io::Error::from(io::ErrorKind::NotConnected));
        }
        let written = timeout(deadline, self.write_posted(post)).await;
        match written {
            Ok(Ok(())) => Ok(()),
            Ok(Err(error)) => {
                self.posting = None;
                self.connection = None;
                let silent = error.kind() == io::ErrorKind::TimedOut;
                self.broke = (!silent).then(Instant::now);
                Err(error)
            }
            Err(_) => {
                self.posting = None;
                self.connection = None;
                Err(io::Error::from(io::ErrorKind::TimedOut))
            }
        }
    }

    /// Writes a message published on a channel after those before it.
    pub(crate) async fn post_published(
        &mut self,
        published: &[u8],
        deadline: Duration,
    ) -> io::Result<()> {
        self.posted(Post::Bytes(Channel::Publish, published), deadline)
            .await
    }

    /// Writes a BFT frame after those before it, within `deadline`.
    #[cfg(feature = "bft")]
    pub(crate) async fn post_bft(&mut self, frame: &[u8], deadline: Duration) -> io::Result<()> {
        self.posted(Post::Bytes(Channel::Bft, frame), deadline)
            .await
    }

    /// Sends `request` on `channel` and reads the answer within
    /// `deadline`. A connection that failed is dropped, so the next
    /// request opens a new one.
    pub(crate) async fn call_on(
        &mut self,
        channel: Channel,
        request: &[u8],
        deadline: Duration,
    ) -> Result<Vec<u8>, Failure> {
        match timeout(deadline, self.exchange(channel, request)).await {
            Ok(Ok(reply)) => Ok(reply),
            Ok(Err(error)) => {
                self.connection = None;
                Err(Failure::Unreachable(io::Error::other(format!(
                    "{} at {}: {error}",
                    self.target,
                    self.peer.addr()
                ))))
            }
            Err(_) => Err(Failure::Timeout),
        }
    }
}

impl Connection for QuicLink {
    async fn call(&mut self, message: Message, deadline: Duration) -> Result<Response, Failure> {
        let bytes = message.encode().map_err(Failure::Unreachable)?;
        let reply = self.call_on(Channel::Raft, &bytes, deadline).await?;
        Response::decode(&reply).map_err(|error| Failure::Unreachable(io::Error::other(error)))
    }

    /// Writes `message` after those posted before it on a stream kept for
    /// them, which keeps their order. One it could not write in time
    /// breaks the stream, and the connection with it: the next opens new
    /// ones, as a peer may have gone away or come back.
    async fn post(&mut self, message: Message, deadline: Duration) {
        let _broken = self.posted(Post::Mail(&message), deadline).await;
    }
}

impl Ask for Quic {
    /// Opens a connection of its own for the call: calls on the meta shard
    /// are rare next to Raft's traffic.
    async fn ask(&self, node: NodeId, peer: &Peer, call: &Call) -> io::Result<Answer> {
        let request = call.encode()?;
        let mut link = self.connect(node, peer);
        let patience = ASK_TIMEOUT.saturating_add(travel(request.len()));
        let reply = timeout(patience, link.exchange(Channel::Meta, &request))
            .await
            .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))??;
        Answer::decode(&reply).map_err(io::Error::other)
    }
}

/// What goes over a kept connection.
#[derive(Debug, Clone, Copy)]
enum Sent<'a> {
    /// A request of the client's own, as it encodes.
    Request(&'a [u8]),
    /// A letter that another client wrote.
    #[cfg(feature = "bft")]
    Letter(&'a [u8]),
}

/// How a request over a kept connection went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Answered,
    Failed,
}

impl Reach for Quic {
    /// Sends the request over the connection kept for `node`, opening
    /// one if none is: a client that sends many requests, as a gateway
    /// does, shakes hands once.
    async fn reach(&self, node: NodeId, peer: &Peer, request: &Request) -> io::Result<Reply> {
        // A judge takes longer than a shard to answer.
        let patience = match request {
            Request::Judge(_) => oleaph_client::JUDGE_PATIENCE,
            Request::Map | Request::Shard(..) | _ => ASK_TIMEOUT,
        };
        let request = request.encode()?;
        let reply = self.sent((node, peer), Sent::Request(&request), patience);
        let reply = reply.await?;
        // Builds between two releases share a name, not always what they say.
        Reply::decode(&reply)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, Mismatch::Release))
    }
}

#[cfg(test)]
mod tests;
