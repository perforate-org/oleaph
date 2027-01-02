//! The server side, and the endpoint both sides share.

mod knocks;
pub(crate) mod socket;
pub(crate) mod way;

use std::collections::BTreeMap;
use std::future::pending;
use std::io;
use std::net::SocketAddr;
#[cfg(feature = "bft")]
use std::num::NonZeroU32;
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use oleaph_client::{Reach, Reply, Request, Sharing};
use oleaph_codec::DecodeError;
use oleaph_consensus::{Duty, Replicated};
use oleaph_crypto::{NodeSecret, ResistantKey, VerifyingKey};
use oleaph_feed::Followable;
use oleaph_meta::{Answer, Call, Meta, Placement};
use oleaph_raft::{Backup, Message, NodeId, Peer, Refusal, Response, Said};
use oleaph_release::Speech;
use oleaph_shard::{ShardId, SpaceId};
use oleaph_storage::{Deadline, Unsettled};
use quinn::crypto::rustls::QuicServerConfig;
use tokio::task::JoinSet;

use crate::Inbox;
#[cfg(feature = "bft")]
use crate::bft::guests::{self, Guests, Hosting, spoken_for};
#[cfg(feature = "bft")]
use crate::bft::letterbox::Letterbox;
#[cfg(feature = "bft")]
use crate::bft::{Replicas, Share};
use crate::connection::losses::Tolerant;
use crate::connection::{Channel, Quic};
use crate::frame::{self, MAX_MESSAGE};
use crate::given::{
    Asker, Gone, Holding, Judges, Logging, Offer, Routing, Running, Scoring, Searching, Telling,
    Told, Unsearched, logged, ran, shared,
};
use crate::publish::{self, Hearing, Plane};
use crate::roster::{Caller, Members, Roster, Strangers};
use crate::steer::{Founding, Steer, Steered, leading};
use crate::tls::{Identity, agreed, peer_key};
use crate::wall::while_there;
use knocks::{Knock, Knocks};
use socket::Cramped;

/// Why an endpoint could not start.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum NetError {
    /// The socket could not be bound.
    #[error("cannot bind the endpoint: {0}")]
    Io(#[from] io::Error),
    /// The TLS configuration is invalid.
    #[error("TLS configuration: {0}")]
    Tls(#[from] rustls::Error),
    /// The TLS configuration does not suit QUIC.
    #[error("QUIC configuration: {0}")]
    Quic(#[from] quinn::crypto::rustls::NoInitialCipherSuite),
}

/// How often an idle connection is kept alive: a few times within
/// [`IDLE_TIMEOUT`], so that a live peer is never taken for a dead one.
const KEEP_ALIVE: Duration = Duration::from_millis(250);

/// How long a connection may stay silent before it counts as broken. A
/// request to a peer that died waits this long for its answer before the
/// client asks another node: a few elections' worth, not much more, so a
/// leader's death stops requests for about as long as electing the next.
const IDLE_TIMEOUT: Duration = Duration::from_secs(1);

/// How long a packet and its answer are taken to be under way until one
/// was timed. QUIC's own guess, a third of a second, is for any path: a
/// first packet that is lost goes out again after three times that, then
/// after twice as long, and a peer that does not answer is given up on
/// after nine times that at the least. One that starts up, or that the
/// network is whole to again, would wait up to four seconds for others to
/// speak to it, and a committee that needs it with it. With this one goes
/// out several times within [`IDLE_TIMEOUT`], and then a connection is
/// tried anew. A path that is longer only has the first packets sent twice.
const FIRST_RTT: Duration = Duration::from_millis(100);

/// How much a connection sends at first before it hears back. The usual, ten
/// packets, grows only while more waits to be sent: a member's blocks, one a
/// round, would each take several round trips while the connection is young.
/// This lets a round's blocks go at once; a path without the room loses much
/// of it and the connection slows down (see [`Tolerant`]).
const FIRST_WINDOW: u64 = 1_048_576;

/// How much of one stream may be under way before its reader took any of it:
/// 16 MiB, the longest burst of blocks a member sends another. QUIC's usual,
/// 1.25 MB, is what a path of 100 ms there and back carries at 100 Mbit/s: a
/// member sends its blocks, of up to 4 MiB each, to another on one stream,
/// and members on two continents would wait for each other's word with the
/// path all but empty.
const STREAM_WINDOW: quinn::VarInt = quinn::VarInt::from_u32(16 << 20);

/// How much of all streams of a connection may be: four streams' worth. The
/// node holds no more of a member or a client that it did not read yet.
const WINDOW: quinn::VarInt = quinn::VarInt::from_u32(64 << 20);

/// How much of what it sent on a connection the node holds until its peer
/// says it came: two streams' worth.
const UNHEARD: u64 = 32 << 20;

/// How its connections are kept, in either direction.
fn tuned() -> io::Result<quinn::TransportConfig> {
    let mut transport = quinn::TransportConfig::default();
    let _tuned = transport
        .congestion_controller_factory(Arc::new(Tolerant::new(FIRST_WINDOW)))
        .keep_alive_interval(Some(KEEP_ALIVE))
        .initial_rtt(FIRST_RTT)
        .stream_receive_window(STREAM_WINDOW)
        .receive_window(WINDOW)
        .send_window(UNHEARD)
        .max_idle_timeout(Some(
            quinn::IdleTimeout::try_from(IDLE_TIMEOUT).map_err(io::Error::other)?,
        ));
    Ok(transport)
}

/// A replica's QUIC endpoint: it connects to peers from the moment it is
/// bound, and listens once it serves a replica, authenticated by the
/// replica's transport key.
#[derive(Debug)]
pub struct Endpoint {
    socket: quinn::Endpoint,
    identity: Identity,
    bootstrap: BTreeMap<NodeId, ResistantKey>,
    clients: Vec<ResistantKey>,
    transport: Arc<quinn::TransportConfig>,
    cramped: Option<Cramped>,
    #[cfg(feature = "bft")]
    committees: Replicas,
    /// How it takes guests, if it does.
    #[cfg(feature = "bft")]
    guests: Option<Arc<Guests>>,
    /// What opens the letters to the node, and signs the answers.
    #[cfg(feature = "bft")]
    desk: oleaph_letters::Desk,
}

impl Endpoint {
    /// Binds to `addr` as the replica holding `secret`. Until the replica
    /// it serves knows a membership, it accepts the peers in `bootstrap`.
    ///
    /// # Errors
    ///
    /// When the socket cannot be bound or the key cannot be loaded.
    pub fn bind(
        addr: SocketAddr,
        secret: &NodeSecret,
        bootstrap: BTreeMap<NodeId, ResistantKey>,
    ) -> Result<Self, NetError> {
        let identity = Identity::new(secret)?;
        let (socket, cramped) = socket::bound(addr)?;
        let transport = tuned()?;
        Ok(Self {
            socket: quinn::Endpoint::new(
                quinn::EndpointConfig::default(),
                None,
                socket,
                quinn::default_runtime().ok_or_else(|| io::Error::other("no async runtime"))?,
            )?,
            identity,
            bootstrap,
            clients: Vec::new(),
            transport: Arc::new(transport),
            cramped,
            #[cfg(feature = "bft")]
            committees: Replicas::default(),
            #[cfg(feature = "bft")]
            guests: None,
            #[cfg(feature = "bft")]
            desk: oleaph_letters::Desk::new(secret),
        })
    }

    /// Whether the system gives its socket less room than it asks for.
    #[must_use]
    pub const fn cramped(&self) -> Option<Cramped> {
        self.cramped
    }

    /// Serves the clients that hold `clients` too, as clients: they may
    /// read and write, but not take part in replication.
    #[must_use]
    pub fn with_clients(self, clients: Vec<ResistantKey>) -> Self {
        Self { clients, ..self }
    }

    /// Takes guests too, `most` connections of them, if any: whoever holds a key that
    /// no membership, committee or list of clients has. A guest asks what the
    /// rules of the BFT shards here show one, by whom it shows it speaks for
    /// ([`Quic::introduced`]).
    #[cfg(feature = "bft")]
    #[must_use]
    pub fn with_guests(self, most: Option<NonZeroU32>) -> Self {
        Self {
            guests: most.map(Guests::new).map(Arc::new),
            ..self
        }
    }

    /// Serves the BFT `replicas` too, by shard, and trusts the members of
    /// their committees with their messages, as `replicas` grows.
    #[cfg(feature = "bft")]
    #[must_use]
    pub fn with_bft(self, replicas: Replicas) -> Self {
        Self {
            committees: replicas,
            ..self
        }
    }

    /// Where it listens.
    ///
    /// # Errors
    ///
    /// When the socket is gone.
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr()
    }

    /// The transport a replica sends through.
    #[must_use]
    pub fn transport(&self) -> Quic {
        Quic::new(
            self.socket.clone(),
            self.identity.clone(),
            Arc::clone(&self.transport),
        )
    }

    /// Starts accepting peers and delivering their requests to `inbox`.
    /// Serving stops, and the endpoint closes, when the returned
    /// [`Server`] drops.
    ///
    /// # Errors
    ///
    /// When the TLS configuration cannot be built.
    pub fn serve(self, inbox: Inbox) -> Result<Server, NetError> {
        let quic = self.transport();
        // A build without BFT holds no BFT shard.
        #[cfg(feature = "bft")]
        let committees: Option<Box<dyn Members>> = Some(Box::new(self.committees.clone()));
        #[cfg(not(feature = "bft"))]
        let committees: Option<Box<dyn Members>> = None;
        #[cfg(feature = "bft")]
        let (strangers, transport) = if self.guests.is_some() {
            let mut unknown = tuned()?;
            let _least = unknown
                .receive_window(guests::UNREAD)
                .send_window(guests::UNHEARD);
            (Strangers::Guests, Arc::new(unknown))
        } else {
            (Strangers::TurnedAway, self.transport)
        };
        #[cfg(not(feature = "bft"))]
        let (strangers, transport) = (Strangers::TurnedAway, self.transport);
        let roster = Arc::new(Roster::new(
            self.bootstrap,
            inbox.memberships(),
            committees,
            (self.clients, strangers),
        ));
        let tls = self.identity.server(Arc::clone(&roster))?;
        let mut server =
            quinn::ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(tls)?));
        let _configured = server.transport_config(transport);
        self.socket.set_server_config(Some(server));
        #[cfg(feature = "bft")]
        let letterbox = Arc::new(Letterbox::new(
            (self.desk, Arc::clone(&roster)),
            self.committees.clone(),
            self.guests.clone(),
        ));
        let serving = Serving {
            inbox,
            quic,
            hearing: Arc::default(),
            searching: Arc::default(),
            scoring: Arc::default(),
            holding: Arc::default(),
            judges: Arc::default(),
            routing: Arc::default(),
            running: Arc::default(),
            telling: Arc::default(),
            logging: Arc::default(),
            #[cfg(feature = "bft")]
            committees: self.committees,
            #[cfg(feature = "bft")]
            guests: self.guests,
            #[cfg(feature = "bft")]
            letterbox,
        };
        let task = tokio::spawn(accept(self.socket.clone(), roster, serving.clone()));
        Ok(Server {
            socket: self.socket,
            task,
            serving,
        })
    }
}

/// A running server. Dropping it closes the endpoint, so the replica's
/// own outgoing connections close too.
#[derive(Debug)]
pub struct Server {
    socket: quinn::Endpoint,
    task: tokio::task::JoinHandle<()>,
    serving: Serving,
}

impl Server {
    /// Has `hearing` take the messages other nodes publish to this one.
    /// Until it does, and after the first, they are dropped: a message
    /// published on a channel reaches those who listen then, if any.
    pub fn hear_with(&self, hearing: Arc<dyn Hearing>) {
        let _taken = self.serving.hearing.set(hearing);
    }

    /// Has `scoring` tell clients how well texts go with words. Until it does,
    /// and after the first, no text is read here.
    pub fn score_with(&self, scoring: Arc<dyn Scoring>) {
        let _taken = self.serving.scoring.set(scoring);
    }

    /// Has `searching` answer the searches clients ask of this node.
    /// Until it does, and after the first, a search finds no index here.
    pub fn search_with(&self, searching: Arc<dyn Searching>) {
        let _taken = self.serving.searching.set(searching);
    }

    /// Has `holding` keep the chunks clients hand this node. Until it
    /// does, and after the first, this node answers that it holds no
    /// replica to keep them beside.
    pub fn hold_with(&self, holding: Arc<dyn Holding>) {
        let _taken = self.serving.holding.set(holding);
    }

    /// Has `judges` order the passages of the judged searches clients ask
    /// this node to. Until it does, and after the first, this node
    /// answers that it runs no judge.
    pub fn judge_with(&self, judges: Arc<dyn Judges>) {
        let _taken = self.serving.judges.set(judges);
    }

    /// Has `routing` route the questions clients ask of this node. Until
    /// it does, and after the first, every question goes to search.
    pub fn route_with(&self, routing: Arc<dyn Routing>) {
        let _taken = self.serving.routing.set(routing);
    }

    /// Has `running` run the queries clients send this node, for as long as
    /// its owner keeps it. Until it does, and after the first, this node
    /// answers that it runs none.
    pub fn run_with(&self, running: Weak<dyn Running>) {
        let _taken = self.serving.running.set(running);
    }

    /// Has `telling` say how this node fares when another node asks
    /// ([`Steer::Look`]). Until it does, and after the first, this node only
    /// answers that it does not say.
    pub fn tell_with(&self, telling: Arc<dyn Telling>) {
        let _taken = self.serving.telling.set(telling);
    }

    /// Has `logging` answer what is asked about the logs of this node's apps.
    /// Until it does, and after the first, this node answers nothing.
    pub fn log_with(&self, logging: Arc<dyn Logging>) {
        let _taken = self.serving.logging.set(logging);
    }

    /// A way to reach the nodes that answers what is asked of `me`, the
    /// node this server serves, on its own replicas, without a round
    /// through the network: for a client running inside the node.
    #[must_use]
    pub fn near(&self, me: NodeId) -> Near {
        Near {
            me,
            serving: self.serving.clone(),
        }
    }
}

/// Reaches the node it runs in directly, and the others over QUIC. See
/// [`Server::near`].
#[derive(Debug, Clone)]
pub struct Near {
    me: NodeId,
    serving: Serving,
}

impl Near {
    /// What `node`, reached as `peer`, answers to `letter`, which a client wrote
    /// to it.
    ///
    /// # Errors
    ///
    /// When it does not answer in time.
    #[cfg(feature = "bft")]
    pub async fn pass_on(&self, node: NodeId, peer: &Peer, letter: &[u8]) -> io::Result<Vec<u8>> {
        if node == self.me {
            return Ok(self.serving.letterbox.answer(letter).await);
        }
        self.serving.quic.pass_on(node, peer, letter).await
    }

    /// What this node answers to `request`, as a task of its own, which
    /// ends with the asking: a client that asks this node and others at once
    /// would otherwise send the others nothing until this one is through.
    async fn apart(&self, request: Request) -> io::Result<Reply> {
        let serving = self.serving.clone();
        let mut task = JoinSet::new();
        let _handle =
            task.spawn(async move { answered(request, &serving, Box::pin(pending())).await });
        let unasked = || Err(io::Error::other("nothing was asked"));
        let reply = task.join_next().await;
        reply.map_or_else(unasked, |reply| reply.map_err(io::Error::other))
    }
}

impl Reach for Near {
    async fn reach(&self, node: NodeId, peer: &Peer, request: &Request) -> io::Result<Reply> {
        if node == self.me {
            // Nothing here waits for a network, so a client that asks again
            // and again lets others have the thread now and then.
            tokio::task::coop::consume_budget().await;
            if matches!(request, Request::Shard(_, call) if call.runs_an_app()) {
                return self.apart(request.clone()).await;
            }
            // Boxed: answering may reach other nodes in turn.
            Ok(Box::pin(answered(
                request.clone(),
                &self.serving,
                Box::pin(pending()),
            ))
            .await)
        } else {
            self.serving.quic.reach(node, peer, request).await
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
        self.socket.close(quinn::VarInt::from_u32(0), b"shutdown");
    }
}

/// What serving a request needs: the replicas, and the transport to ask
/// other nodes through.
#[derive(Debug, Clone)]
struct Serving {
    inbox: Inbox,
    quic: Quic,
    /// What takes the messages other nodes publish here, once set.
    hearing: Arc<OnceLock<Arc<dyn Hearing>>>,
    /// What answers searches, once set.
    searching: Arc<OnceLock<Arc<dyn Searching>>>,
    /// What tells how well texts go with words, once set.
    scoring: Arc<OnceLock<Arc<dyn Scoring>>>,
    /// What keeps chunks, once set.
    holding: Arc<OnceLock<Arc<dyn Holding>>>,
    /// What orders the passages of judged searches, once set.
    judges: Arc<OnceLock<Arc<dyn Judges>>>,
    /// What routes questions, once set.
    routing: Arc<OnceLock<Arc<dyn Routing>>>,
    /// What runs queries, once set. It reaches this node through what holds
    /// this, so it is not kept from here.
    running: Arc<OnceLock<Weak<dyn Running>>>,
    /// What says how this node fares, once set.
    telling: Arc<OnceLock<Arc<dyn Telling>>>,
    /// What finds what the node's apps logged, once set.
    logging: Arc<OnceLock<Arc<dyn Logging>>>,
    #[cfg(feature = "bft")]
    committees: Replicas,
    /// How it takes guests, if it does.
    #[cfg(feature = "bft")]
    guests: Option<Arc<Guests>>,
    /// What answers the letters to this node.
    #[cfg(feature = "bft")]
    letterbox: Arc<Letterbox>,
}

/// Accepts connections until the endpoint closes.
async fn accept(endpoint: quinn::Endpoint, roster: Arc<Roster>, serving: Serving) {
    let knocks = Knocks::default();
    while let Some(incoming) = endpoint.accept().await {
        let Some(incoming) = knocks.knock(incoming) else {
            continue;
        };
        drop(tokio::spawn(connection(
            incoming,
            Arc::clone(&roster),
            serving.clone(),
        )));
    }
}

/// Serves one connection: one request per bidirectional stream, each in
/// its own task, and the messages posted on each unidirectional stream,
/// in order.
async fn connection(
    (incoming, knock): (quinn::Incoming, Knock),
    roster: Arc<Roster>,
    serving: Serving,
) {
    let Some(connection) = knock.shake(incoming).await else {
        return;
    };
    let Some(speech) = agreed(&connection) else {
        connection.close(quinn::VarInt::from_u32(3), b"no protocol");
        return;
    };
    let Some(key) = peer_key(&connection).map(|key| Arc::new(key.into_key())) else {
        connection.close(quinn::VarInt::from_u32(1), b"no key");
        return;
    };
    #[cfg(feature = "bft")]
    let guest = match (&serving.guests, roster.identify(&key)) {
        (Some(guests), Some(Caller::Guest)) => {
            let Some(guest) = guests.seat(&connection, Arc::clone(&key)) else {
                return cut_off(&connection);
            };
            Some(guest)
        }
        (Some(_), Some(Caller::Node(_) | Caller::Member(_) | Caller::Client)) => {
            connection.set_receive_window(WINDOW);
            None
        }
        (None, _) | (_, None) => None,
    }
    .map(Arc::new);
    loop {
        let accepted = tokio::select! {
            asked = connection.accept_bi() => asked.map(Accepted::Asked),
            posted = connection.accept_uni() => posted.map(Accepted::Posted),
        };
        let Ok(accepted) = accepted else {
            return;
        };
        // A node that left the membership is cut off on its next request.
        let Some(caller) = roster.identify(&key) else {
            return cut_off(&connection);
        };
        #[cfg(feature = "bft")]
        if caller == Caller::Guest {
            // One without a seat was not a guest before.
            let Some(guest) = &guest else {
                return cut_off(&connection);
            };
            if let Accepted::Asked((send, recv)) = accepted {
                let logging = serving.logging.get().cloned();
                let hosting = Hosting::new(serving.committees.clone(), logging);
                drop(tokio::spawn(Arc::clone(guest).host(
                    (send, recv),
                    speech,
                    hosting,
                )));
            }
            continue;
        }
        match accepted {
            Accepted::Asked((send, recv)) => {
                let asking = (caller, Arc::clone(&key));
                drop(tokio::spawn(stream(
                    asking,
                    speech,
                    (send, recv),
                    serving.clone(),
                )));
            }
            Accepted::Posted(recv) => {
                let posting = Posting {
                    connection: connection.clone(),
                    roster: Arc::clone(&roster),
                    key: Arc::clone(&key),
                    caller,
                };
                drop(tokio::spawn(posted(posting, speech, recv, serving.clone())));
            }
        }
    }
}

/// A stream a peer opened.
enum Accepted {
    /// One it asks on, and reads the answer from.
    Asked((quinn::SendStream, quinn::RecvStream)),
    /// One it posts on, and expects no answer from.
    Posted(quinn::RecvStream),
}

/// Who posts on a stream: the connection, and the key it identifies by.
struct Posting {
    connection: quinn::Connection,
    roster: Arc<Roster>,
    key: Arc<VerifyingKey>,
    /// Whom the key identified last.
    caller: Caller,
}

impl Posting {
    /// Whom its key identifies now, if anyone.
    fn identify(&mut self) -> Option<Caller> {
        self.caller = self.roster.identify_again(self.caller, &self.key)?;
        Some(self.caller)
    }
}

fn cut_off(connection: &quinn::Connection) {
    connection.close(quinn::VarInt::from_u32(2), b"not a member");
}

/// Takes the messages a peer posts on `recv`, one after another, on the
/// channel its first byte names: Raft mail, or messages published on
/// channels.
async fn posted(posting: Posting, speech: Speech, mut recv: quinn::RecvStream, serving: Serving) {
    let mut tag = [0];
    let Ok(()) = recv.read_exact(&mut tag).await else {
        return;
    };
    match Channel::split(speech, &tag) {
        Some((Channel::Raft, [])) => mail(posting, recv, serving).await,
        Some((Channel::Publish, [])) => heard(posting, recv, serving).await,
        #[cfg(feature = "bft")]
        Some((Channel::Bft, [])) => committee_mail(posting, recv, serving).await,
        // Nothing else is posted.
        Some(_) | None => {}
    }
}

/// Delivers the Raft messages a node posts on `recv`, one after another,
/// for as long as it stays a member. Nothing answers them: a message its
/// replica refuses is dropped, as the network may drop one. A message
/// that does not decode, or claims another sender, ends the stream: the
/// rest of it cannot be trusted either.
async fn mail(mut posting: Posting, mut recv: quinn::RecvStream, serving: Serving) {
    let mut said = Said::default();
    while let Ok(Some(message)) = frame::next(&mut recv).await {
        match posting.identify() {
            Some(Caller::Node(sender)) => {
                if let Response::Refused(Refusal::Malformed | Refusal::Forged) = handled(
                    sender,
                    Message::decode_after(&message, &mut said),
                    &serving.inbox,
                ) {
                    return;
                }
            }
            // Only nodes take part in replication.
            Some(Caller::Client | Caller::Guest | Caller::Member(_)) => return,
            None => return cut_off(&posting.connection),
        }
    }
}

/// Delivers the BFT frames a member posts on `recv`, one after another,
/// for as long as it stays a node or member. Nothing answers them: a
/// replica asks again for what it missed. A frame is read once its sender
/// has room for it: until then it waits with the sender, whose stream
/// stops.
#[cfg(feature = "bft")]
async fn committee_mail(mut posting: Posting, mut recv: quinn::RecvStream, serving: Serving) {
    while let Ok(Some(length)) = frame::coming(&mut recv, Share::BYTES).await {
        let sender = match posting.identify() {
            Some(Caller::Node(sender) | Caller::Member(sender)) => sender,
            Some(Caller::Client | Caller::Guest) => return,
            None => return cut_off(&posting.connection),
        };
        let Some(room) = serving.committees.room(sender, length).await else {
            return;
        };
        let Ok(frame) = frame::bytes(&mut recv, length).await else {
            return;
        };
        serving.committees.deliver(sender, &frame, room).await;
    }
}

/// Hands the messages a node publishes on `recv` to whoever hears them
/// here, for as long as it stays a member. One that does not decode ends
/// the stream.
async fn heard(mut posting: Posting, mut recv: quinn::RecvStream, serving: Serving) {
    while let Ok(Some(published)) = frame::next(&mut recv).await {
        let Some(caller) = posting.identify() else {
            return cut_off(&posting.connection);
        };
        let Some((plane, channel, message)) = publish::decode(&published) else {
            return;
        };
        let from = match (caller, plane) {
            (Caller::Node(from), _)
            | (Caller::Member(from), Plane::Committee | Plane::Transactions) => from,
            // Only nodes publish to each other, and members what is said on
            // their shards.
            (Caller::Client | Caller::Guest | Caller::Member(_), _) => return,
        };
        if let Some(hearing) = serving.hearing.get() {
            hearing.hear(from, plane, channel, message);
        }
    }
}

/// Reads one request, handles it and writes the answer. A client may use
/// the client channel only, but for what a controller of a space asks
/// of the meta shard, and a member of a BFT committee the BFT channel as
/// well.
async fn stream(
    (caller, key): (Caller, Arc<VerifyingKey>),
    speech: Speech,
    (mut send, mut recv): (quinn::SendStream, quinn::RecvStream),
    serving: Serving,
) {
    let Ok(bytes) = recv.read_to_end(MAX_MESSAGE).await else {
        return;
    };
    let answer = match (Channel::split(speech, &bytes), caller) {
        // Those are hosted apart.
        (_, Caller::Guest) => Response::Refused(Refusal::Forged).encode(),
        // The node trusts the caller already.
        #[cfg(feature = "bft")]
        (Some((Channel::Introduced, bytes)), _) => {
            let request = guests::introduced(bytes).map(|(_, request)| request);
            client(request.unwrap_or_default(), &serving, send.stopped()).await
        }
        // Whoever passes it on, it is its writer who asks.
        #[cfg(feature = "bft")]
        (Some((Channel::Letter, letter)), _) => serving.letterbox.answer(letter).await,
        (Some((Channel::Raft, message)), Caller::Node(sender)) => {
            raft(sender, message, &serving.inbox)
        }
        (Some((Channel::Meta, call)), Caller::Node(_)) => meta(call, &serving.inbox).await,
        (Some((Channel::Steer, steer)), Caller::Node(_)) => steered(steer, &serving).await,
        (Some((Channel::Copy, shard)), Caller::Node(_)) => copied(shard, &serving.inbox).await,
        (Some((Channel::Client, request)), _) => client(request, &serving, send.stopped()).await,
        (Some((Channel::Logs, question)), Caller::Node(_)) => {
            let logging = serving.logging.get().cloned();
            logged(logging, question, |_| Asker::Node).await
        }
        (Some((Channel::Logs, question)), Caller::Client | Caller::Member(_)) => {
            let client = |word: &[u8]| {
                #[cfg(feature = "bft")]
                let chain = spoken_for(word, &key);
                // Without it, no one speaks for another.
                #[cfg(not(feature = "bft"))]
                let (_word, chain) = (word, None);
                Asker::Client(Arc::clone(&key), chain)
            };
            logged(serving.logging.get().cloned(), question, client).await
        }
        (Some((Channel::Meta, call)), Caller::Client | Caller::Member(_)) => {
            controlled(call, &key, &serving.inbox).await
        }
        (Some((Channel::Raft, _)), Caller::Client | Caller::Member(_)) => {
            Response::Refused(Refusal::Forged).encode()
        }
        (Some((Channel::Copy, _)), Caller::Client | Caller::Member(_)) => Vec::new(),
        // It tells a member of a committee that this node runs, which the
        // member would otherwise not know from having no answer.
        (Some((Channel::Steer, _)), Caller::Client | Caller::Member(_)) => {
            let refused = Steered::Failed("a node asks that of its own cluster only".to_owned());
            refused.encode().unwrap_or_default()
        }
        #[cfg(not(feature = "bft"))]
        (Some((Channel::Introduced | Channel::Letter, _)), _) => {
            Response::Refused(Refusal::Malformed).encode()
        }
        // Published and BFT messages are posted, never asked.
        (Some((Channel::Publish | Channel::Bft, _)) | None, _) => {
            Response::Refused(Refusal::Malformed).encode()
        }
    };
    if send.write_all(&answer).await.is_ok() {
        drop(send.finish());
    }
}

/// Delivers the Raft message `bytes` from `sender` to its replica, and
/// encodes the response.
fn raft(sender: NodeId, bytes: &[u8], inbox: &Inbox) -> Vec<u8> {
    handled(sender, Message::decode(bytes), inbox).encode()
}

/// What becomes of the Raft message `bytes` from `sender`.
fn handled(sender: NodeId, message: Result<Message, DecodeError>, inbox: &Inbox) -> Response {
    match message {
        Ok(message) if message.sender() == sender => inbox.handle(message),
        Ok(_) => Response::Refused(Refusal::Forged),
        Err(_) => Response::Refused(Refusal::Malformed),
    }
}

/// Runs the call on the meta shard `bytes` on this node's replica of it,
/// and encodes the answer. An answer too long to encode is none.
async fn meta(bytes: &[u8], inbox: &Inbox) -> Vec<u8> {
    let answer = match (Call::decode(bytes), inbox.replica(ShardId::META)) {
        (Ok(call), Some(replica)) => oleaph_meta::answer(&replica, &call).await,
        (Ok(_), None) => unheld(),
        (Err(error), _) => Answer::Failed(format!("the call does not decode: {error}")),
    };
    answer.encode().unwrap_or_default()
}

/// Runs the call on the meta shard `bytes` for whoever holds `key`, which
/// is no node's, as [`meta`] does for a node: refused when it is not a
/// client's to make.
async fn controlled(bytes: &[u8], key: &VerifyingKey, inbox: &Inbox) -> Vec<u8> {
    let refused = || Response::Refused(Refusal::Forged).encode();
    let Ok(call) = Call::decode(bytes) else {
        return refused();
    };
    let Some(replica) = inbox.replica(ShardId::META) else {
        return unheld().encode().unwrap_or_default();
    };
    let answer = oleaph_meta::answer_client(&replica, &call, key).await;
    answer.map_or_else(refused, |answer| answer.encode().unwrap_or_default())
}

/// The answer of a node that holds no replica of the meta shard.
fn unheld() -> Answer {
    Answer::Failed("no replica of the meta shard here".to_owned())
}

/// A copy of the shard whose id `bytes` are, for a backup, made off the
/// runtime's threads: empty unless this node leads it.
async fn copied(bytes: &[u8], inbox: &Inbox) -> Vec<u8> {
    let led = bytes
        .try_into()
        .ok()
        .and_then(|id| inbox.replica(ShardId::new(u64::from_le_bytes(id))))
        .filter(|replica| replica.duty() == Duty::Mine);
    let Some(replica) = led else {
        return Vec::new();
    };
    let copy = tokio::task::spawn_blocking(move || Backup::copy(&replica)).await;
    copy.map(Result::unwrap_or_default).unwrap_or_default()
}

/// Starts the shard of `founding` on the node of `inbox`, unless it holds the
/// shard already.
///
/// # Errors
///
/// When the shard has no voters, or the node cannot store it.
pub fn found(inbox: &Inbox, founding: Founding) -> oleaph_raft::Result<()> {
    let (shard, voters, course) = founding.into_parts();
    match inbox.found_shard(shard, voters, course) {
        Err(oleaph_raft::Error::Initialized) => Ok(()),
        made => made,
    }
}

/// Does the [`Steer`] `bytes` asks of the shards this node leads, and
/// encodes what came of it. An answer too long to encode is none.
async fn steered(bytes: &[u8], serving: &Serving) -> Vec<u8> {
    let inbox = &serving.inbox;
    let steered = match Steer::decode(bytes) {
        Ok(Steer::Busy) => Steered::Leading(leading(inbox.replicas())),
        Ok(Steer::Lead(shard, to)) => match inbox.replica(shard) {
            Some(replica) => match replica.hand_over(to).await {
                Ok(()) => Steered::Led,
                Err(error) => Steered::Failed(error.to_string()),
            },
            None => Steered::Failed(format!("this node holds no replica of {shard}")),
        },
        Ok(Steer::Split(shard, at, right)) => match inbox.split(shard, &at, right).await {
            Ok(_) => Steered::Halved,
            Err(error) => Steered::Failed(error.to_string()),
        },
        Ok(Steer::Change(shard, change)) => match inbox.replica(shard) {
            Some(replica) => match change.make(&replica).await {
                Ok(_) => Steered::Changed,
                Err(error) => Steered::Failed(error.to_string()),
            },
            None => Steered::Failed(format!("this node holds no replica of {shard}")),
        },
        Ok(Steer::Found(founding)) => match found(inbox, founding) {
            Ok(()) => Steered::Founded,
            Err(error) => Steered::Failed(error.to_string()),
        },
        Ok(Steer::Look) => serving.telling.get().map_or_else(
            || Steered::Failed("this node does not say how it fares".to_owned()),
            |telling| Steered::Seen(telling.tell()),
        ),
        Err(error) => Steered::Failed(format!("the steer does not decode: {error}")),
    };
    steered.encode().unwrap_or_default()
}

/// Runs the client request `bytes` on this node, and encodes the reply. An
/// answer too long to encode is none, and so is one to what only reads once whoever
/// asked is `gone`: it is worked on no further.
async fn client(bytes: &[u8], serving: &Serving, gone: impl Future + Send + 'static) -> Vec<u8> {
    let reply = match Request::decode(bytes) {
        Ok(request) => {
            let gone: Gone = Box::pin(async move {
                let _gone = gone.await;
            });
            if request.only_reads() {
                let answered = Box::pin(answered(request, serving, Box::pin(pending())));
                while_there(answered, gone)
                    .await
                    .unwrap_or(Reply::NoReplica)
            } else {
                Box::pin(answered(request, serving, gone)).await
            }
        }
        Err(error) => Reply::Failed(format!("the request does not decode: {error}")),
    };
    reply.encode().unwrap_or_default()
}

/// Answers the client `request` from this node's replicas. Queries that it asks to run
/// know once whoever asked is `gone`.
async fn answered(request: Request, serving: &Serving, gone: Gone) -> Reply {
    match request {
        Request::Map => map(serving).await,
        Request::Judge(judging) => match serving.judges.get() {
            Some(judges) => match judges.judge(&judging).await {
                Ok(placed) => Reply::Judged(placed),
                Err(why) => Reply::Failed(why),
            },
            None => Reply::Failed("this node runs no judge".to_owned()),
        },
        Request::Shard(shard, oleaph_client::Call::Search(search)) => {
            searched(shard, search, serving).await
        }
        Request::Shard(shard, oleaph_client::Call::Words(wording)) => {
            worded(shard, wording, serving).await
        }
        Request::Shard(shard, oleaph_client::Call::Share(sharing)) => match space(shard, serving) {
            Some(space) => kept(space, serving, sharing).await,
            None => Reply::NoReplica,
        },
        Request::Share(space, sharing) => offered(space, serving, sharing).await,
        Request::Shard(shard, oleaph_client::Call::Route(question)) => {
            let abstained = Reply::Routed(oleaph_client::Routed::Abstained);
            routing(shard, serving, abstained, move |routing, replica| {
                Reply::Routed(routing.route(replica, &question))
            })
            .await
        }
        Request::Shard(shard, oleaph_client::Call::Procedures) => {
            routing(
                shard,
                serving,
                Reply::Procedures(Vec::new()),
                |routing, replica| Reply::Procedures(routing.procedures(replica)),
            )
            .await
        }
        Request::Shard(shard, oleaph_client::Call::Run(queries)) => {
            let Some(replica) = serving.inbox.replica(shard) else {
                return Reply::NoReplica;
            };
            let running = serving.running.get().and_then(Weak::upgrade);
            ran(&replica, running, (queries, gone)).await
        }
        Request::Shard(shard, call) => match serving.inbox.replica(shard) {
            Some(replica) => {
                if let Some(reach) = call.reads() {
                    replica.served(reach);
                }
                if let oleaph_client::Call::Await { keys, within } = call {
                    awaited(&replica, keys, within).await
                } else {
                    if let oleaph_client::Call::Live(asked) = &call
                        && let Some(within) = asked.within()
                    {
                        let stirred = asked.stirred(&replica);
                        let within = within.min(MOST_AWAIT);
                        let _stirred = tokio::time::timeout(within, stirred).await;
                    }
                    let searching = serving.searching.get();
                    let index = searching.map(|searching| searching.index(shard));
                    oleaph_client::answer_indexed(&replica, index.unwrap_or_default(), call).await
                }
            }
            #[cfg(feature = "bft")]
            None => serving
                .committees
                .answer(shard, call)
                .await
                .unwrap_or(Reply::NoReplica),
            #[cfg(not(feature = "bft"))]
            None => Reply::NoReplica,
        },
        _ => Reply::Failed("a request this node does not know".to_owned()),
    }
}

/// The answer to [`oleaph_client::Call::Search`] on `shard`: the hits
/// of the index this node keeps of it, searched off the runtime's
/// threads, as embedding the query takes a while.
async fn searched(shard: ShardId, search: oleaph_client::Search, serving: &Serving) -> Reply {
    let (Some(replica), Some(searching)) = (
        serving.inbox.replica(shard),
        serving.searching.get().cloned(),
    ) else {
        return Reply::NoReplica;
    };
    let held = Replicated::shard(replica.as_ref());
    match tokio::task::spawn_blocking(move || searching.search(shard, &search)).await {
        Ok(Ok(hits)) => Reply::Found(held, hits),
        Ok(Err(Unsearched::Unindexed)) => Reply::NoReplica,
        Ok(Err(Unsearched::Failed(why))) => Reply::Failed(why),
        Err(error) => Reply::Failed(format!("the search failed: {error}")),
    }
}

/// The answer to [`oleaph_client::Call::Words`] on `shard`, which this node
/// leads, or of whose committee it is.
async fn worded(shard: ShardId, wording: oleaph_client::Wording, serving: &Serving) -> Reply {
    let Some(scoring) = serving.scoring.get() else {
        return Reply::NoReplica;
    };
    if let Some(replica) = serving.inbox.replica(shard) {
        return scored(replica, scoring, wording).await;
    }
    // A member that is behind leaves it to the others, as with any other call.
    #[cfg(feature = "bft")]
    if let Some(replica) = serving.committees.current(shard) {
        return scored(replica, scoring, wording).await;
    }
    Reply::NoReplica
}

/// What `scoring` tells to `wording` of what `replica` holds.
///
/// When only the shard's clock is short of the moment, the replica pledges that
/// nothing more commits by then, and is asked again.
async fn scored<R: Replicated + Followable + 'static>(
    replica: Arc<R>,
    scoring: &Arc<dyn Scoring>,
    wording: oleaph_client::Wording,
) -> Reply {
    // It leads, and has applied every write that ended before.
    if let Err(error) = replica.read(|_| ()).await {
        return error.into();
    }
    let wording = Arc::new(wording);
    let reply = score(&replica, scoring, &wording, Deadline::ZERO).await;
    if !matches!(reply, Reply::Unsettled(Unsettled::Open { .. })) {
        return reply;
    }
    match replica.pledge(wording.moment()).await {
        Ok(pledged) => score(&replica, scoring, &wording, pledged).await,
        Err(error) => error.into(),
    }
}

/// What `scoring` tells to `wording` of what `replica` holds, where nothing more
/// commits by `pledged`. It runs off the runtime's threads, as it may read many
/// texts.
async fn score<R: Followable + 'static>(
    replica: &Arc<R>,
    scoring: &Arc<dyn Scoring>,
    wording: &Arc<oleaph_client::Wording>,
    pledged: Deadline,
) -> Reply {
    let (replica, scoring) = (Arc::clone(replica), Arc::clone(scoring));
    let wording = Arc::clone(wording);
    let score = move || match scoring.score(replica.as_ref(), &wording, pledged) {
        Ok(Told::Fits(fits)) => Reply::Worded(Some(fits)),
        Ok(Told::Unread) => Reply::Worded(None),
        Ok(Told::Elsewhere(held)) => Reply::Misrouted(held),
        Ok(Told::Unsettled { why, held }) => oleaph_client::unsettled(why, held),
        Err(why) => Reply::Failed(why),
    };
    let scored = tokio::task::spawn_blocking(score).await;
    scored.unwrap_or_else(|error| Reply::Failed(format!("the texts were not read: {error}")))
}

/// The answer to [`oleaph_client::Request::Share`] of `sharing`, about a chunk
/// of `space`, as [`kept`] gives it. A node that offers no room for what
/// is of shards it may not hold takes nothing.
async fn offered(space: SpaceId, serving: &Serving, sharing: Sharing) -> Reply {
    let offer = serving.holding.get().map(|holding| holding.offer());
    if matches!(sharing, Sharing::Hold(_)) && offer != Some(Offer::Room) {
        return Reply::NoReplica;
    }
    kept(space, serving, sharing).await
}

/// The answer to `sharing`, about a chunk of `space`, from the chunks and
/// pieces this node keeps, off the runtime's threads, as it reads or writes a
/// file. A node that keeps none answers [`Reply::NoReplica`].
async fn kept(space: SpaceId, serving: &Serving, sharing: Sharing) -> Reply {
    let Some(holding) = serving.holding.get().cloned() else {
        return Reply::NoReplica;
    };
    let answer = move || shared(holding.as_ref(), space, sharing);
    match tokio::task::spawn_blocking(answer).await {
        Ok(Ok(reply)) => reply,
        Ok(Err(error)) => Reply::Failed(format!("the chunk failed: {error}")),
        Err(error) => Reply::Failed(format!("the chunk failed: {error}")),
    }
}

/// The space of `shard`, if this node holds a replica of it.
fn space(shard: ShardId, serving: &Serving) -> Option<SpaceId> {
    if let Some(replica) = serving.inbox.replica(shard) {
        return Some(Replicated::shard(replica.as_ref()).space());
    }
    #[cfg(feature = "bft")]
    if let Some(replica) = serving.committees.get(shard) {
        return Some(Replicated::shard(replica.as_ref()).space());
    }
    None
}

/// The answer to [`oleaph_client::Call::Route`] or
/// [`oleaph_client::Call::Procedures`] on `shard`, which `answer` gives
/// from the apps installed on this node's replica of it, off the
/// runtime's threads, as reading a question or an app's cards takes a
/// while. A node that routes nothing answers `unrouted`.
async fn routing(
    shard: ShardId,
    serving: &Serving,
    unrouted: Reply,
    answer: impl FnOnce(&dyn Routing, &crate::Replica) -> Reply + Send + 'static,
) -> Reply {
    let Some(replica) = serving.inbox.replica(shard) else {
        return Reply::NoReplica;
    };
    let Some(routing) = serving.routing.get().cloned() else {
        return unrouted;
    };
    match tokio::task::spawn_blocking(move || answer(routing.as_ref(), &replica)).await {
        Ok(reply) => reply,
        Err(error) => Reply::Failed(format!("the routing failed: {error}")),
    }
}

/// The answer to [`oleaph_client::Call::Await`] of `keys` on `replica`:
/// what they hold once one holds a value, as writes to them wake it, or
/// once `within` passed. Each look counts from before it reads, so no
/// write between the read and the wait goes unseen.
async fn awaited(replica: &crate::Replica, keys: Vec<Vec<u8>>, within: Duration) -> Reply {
    let now = tokio::time::Instant::now();
    let until = now.checked_add(within.min(MOST_AWAIT)).unwrap_or(now);
    loop {
        let written = replica.written(&keys);
        let reply = oleaph_client::answer(
            replica,
            oleaph_client::Call::Latest(keys.clone(), oleaph_storage::Quota::MOST),
        )
        .await;
        let empty =
            matches!(reply.found(), Reply::Values(_, values) if values.iter().all(Option::is_none));
        if !empty || tokio::time::timeout_at(until, written).await.is_err() {
            return reply;
        }
    }
}

/// The longest a node keeps a caller of [`oleaph_client::Call::Await`]
/// waiting: one that waits longer asks again.
const MOST_AWAIT: Duration = Duration::from_secs(10);

/// The registry, from the meta shard's leader wherever it is, and the
/// nodes this node knows of. A shard here that split is told of by its halves
/// though the meta shard does not record them yet: who asks since the shard
/// no longer holds a key need not wait until it does.
async fn map(serving: &Serving) -> Reply {
    let Some(replica) = serving.inbox.replica(ShardId::META) else {
        return Reply::NoReplica;
    };
    match Meta::new(&replica, &serving.quic).registry().await {
        Ok(registry) => Reply::Map {
            registry: Box::new(registry.knowing(placements(serving))),
            peers: serving.inbox.memberships().nodes(),
        },
        Err(error) => Reply::Failed(error.to_string()),
    }
}

/// Where the shards are that this node keeps a replica of, but for the meta
/// shard.
fn placements(serving: &Serving) -> Vec<Placement> {
    let replicas = serving.inbox.replicas().into_iter();
    replicas
        .filter(|replica| replica.shard_id() != ShardId::META && replica.is_initialized())
        .map(|replica| Placement::of(&*replica))
        .collect()
}
