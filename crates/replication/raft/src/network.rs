//! The boundary between a replica and whatever carries its messages.
//!
//! A [`Transport`] opens a [`Connection`] to a peer, and a connection
//! turns one [`Message`] into one [`Response`]. [`Network`] adapts any
//! transport to the network `OpenRaft` drives for one shard, so the QUIC
//! transport and the deterministic simulator plug into a store the same
//! way and differ only in how bytes travel.

use std::fmt;
use std::future::Future;
use std::io;
use std::pin::pin;
use std::time::Duration;

use futures_util::future::{Either, select};

use openraft::error::{NetworkError, RPCError, ReplicationClosed, StreamingError, Unreachable};
use openraft::network::{RPCOption, RaftNetworkFactory, v2::RaftNetworkV2};
use openraft::raft::{
    AppendEntriesRequest, AppendResult, SnapshotResponse, VoteRequest, VoteResponse,
};

use crate::config::Config;
use crate::snapshot::{Snapshot, SnapshotData};
use crate::types::{NodeId, Peer, Vote};
use chunk::Outgoing;
use oleaph_shard::ShardId;
use rpc::{Message, Refusal, Request, Response};

pub(crate) mod chunk;
pub(crate) mod rpc;

/// How fast a replica is taken to install a snapshot it has received:
/// check, decode, write and sync it, in bytes a second. The deadline of a
/// request that may end in the install grows by the time the whole
/// snapshot takes at this pace, so that a large shard is not refused for
/// the work after its transfer.
const INSTALL_PACE: u64 = 32 << 20;

/// How long to wait for an answer that may install a snapshot of `total`
/// bytes when a request may take `deadline`.
const fn install_deadline(total: u64, deadline: Duration) -> Duration {
    let install = total.saturating_mul(1000).div_ceil(INSTALL_PACE);
    deadline.saturating_add(Duration::from_millis(install))
}

/// Why a request got no answer.
#[derive(Debug)]
#[non_exhaustive]
pub enum Failure {
    /// The peer could not be reached, or the connection broke: try again
    /// later.
    Unreachable(io::Error),
    /// No answer came within the deadline.
    Timeout,
}

/// Opens connections to peers. Clones open connections from the same
/// endpoint.
pub trait Transport<C: Config>: Clone + Send + Sync + 'static {
    /// A connection to one peer.
    type Connection: Connection<C>;

    /// A connection to `target`, reached and authenticated as `peer`
    /// describes. It may connect lazily, on its first request.
    fn connect(&self, target: NodeId, peer: &Peer) -> Self::Connection;
}

/// Carries messages to one peer and brings back its answers.
pub trait Connection<C: Config>: Send + Sync + 'static {
    /// Sends `message` and waits at most `deadline` for the response.
    fn call(
        &mut self,
        message: Message<C>,
        deadline: Duration,
    ) -> impl Future<Output = Result<Response<C>, Failure>> + Send;
}

/// The network one shard's replica sends through: `transport`, adapted to
/// `OpenRaft`, with every request addressed to the shard.
#[derive(Debug, Clone)]
pub(crate) struct Network<T> {
    transport: T,
    shard: ShardId,
}

impl<T> Network<T> {
    /// Sends `shard`'s requests through `transport`.
    pub(crate) const fn new(transport: T, shard: ShardId) -> Self {
        Self { transport, shard }
    }
}

/// The link to one peer's replica of a shard.
#[derive(Debug)]
pub struct Link<K> {
    target: NodeId,
    shard: ShardId,
    connection: K,
}

impl<C: Config, T: Transport<C>> RaftNetworkFactory<C> for Network<T> {
    type Network = Link<T::Connection>;

    async fn new_client(&mut self, target: NodeId, node: &Peer) -> Self::Network {
        Link {
            target,
            shard: self.shard,
            connection: self.transport.connect(target, node),
        }
    }
}

/// A response that answers another request than the one sent.
#[derive(Debug)]
struct Mismatched {
    target: NodeId,
}

impl fmt::Display for Mismatched {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} answered another request", self.target)
    }
}

impl std::error::Error for Mismatched {}

/// A request the peer refused.
#[derive(Debug)]
struct Refused {
    target: NodeId,
    refusal: Refusal,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} refused the request: {}", self.target, self.refusal)
    }
}

impl std::error::Error for Refused {}

impl<K> Link<K> {
    /// Sends `request` and picks the expected answer out of the response.
    async fn exchange<C, R>(
        &mut self,
        request: Request<C>,
        deadline: Duration,
        expect: impl FnOnce(Response<C>) -> Option<R>,
    ) -> Result<R, RPCError<C>>
    where
        C: Config,
        K: Connection<C>,
    {
        let response = self
            .connection
            .call(Message::new(self.shard, request), deadline)
            .await
            .map_err(|failure| match failure {
                Failure::Unreachable(error) => RPCError::Unreachable(Unreachable::from_string(
                    format!("{} is unreachable: {error}", self.target),
                )),
                Failure::Timeout => RPCError::Unreachable(Unreachable::from_string(format!(
                    "{} did not answer within {deadline:?}",
                    self.target
                ))),
            })?;
        let target = self.target;
        match response {
            Response::Refused(refusal) => Err(RPCError::Unreachable(Unreachable::new(&Refused {
                target,
                refusal,
            }))),
            answer @ (Response::AppendEntries(_)
            | Response::Vote(_)
            | Response::PreVote(_)
            | Response::InstallSnapshot(_)
            | Response::Received
            | Response::Lacks(_)) => expect(answer)
                .ok_or_else(|| RPCError::Network(NetworkError::new(&Mismatched { target }))),
        }
    }

    /// Sends `snapshot`'s manifest, then each chunk the receiver lacks in
    /// order, waiting at most `deadline` for each answer, and returns the
    /// answer that installed it, or the first that names a higher vote.
    async fn send_snapshot<C>(
        &mut self,
        vote: Vote,
        snapshot: &Snapshot,
        deadline: Duration,
    ) -> Result<SnapshotResponse<C>, RPCError<C>>
    where
        C: Config,
        K: Connection<C>,
    {
        let target = self.target;
        let mismatched = || RPCError::Network(NetworkError::new(&Mismatched { target }));
        let outgoing =
            Outgoing::of(snapshot).map_err(|error| RPCError::Network(NetworkError::new(&error)))?;
        let installing = install_deadline(outgoing.manifest().total(), deadline);
        let manifest = Request::Manifest {
            vote,
            manifest: outgoing.manifest().clone(),
        };
        let lacks = match self.exchange(manifest, installing, Answer::of).await? {
            Answer::Done(installed) => return Ok(installed),
            Answer::Lacks(lacks) => lacks,
            Answer::Kept => return Err(mismatched()),
        };
        let mut left = lacks.len();
        for index in lacks {
            left = left.saturating_sub(1);
            let chunk = outgoing
                .chunk(index)
                .map_err(|error| RPCError::Network(NetworkError::new(&error)))?
                .ok_or_else(mismatched)?;
            let wait = if left == 0 { installing } else { deadline };
            let request = Request::InstallSnapshot { vote, chunk };
            match self.exchange(request, wait, Answer::of).await? {
                Answer::Done(installed) => return Ok(installed),
                // A last chunk only received ends the loop below with no
                // answer, as a mismatch.
                Answer::Kept => {}
                Answer::Lacks(_) => return Err(mismatched()),
            }
        }
        Err(mismatched())
    }
}

impl<C: Config, K: Connection<C>> RaftNetworkV2<C> for Link<K> {
    type SnapshotData = SnapshotData;

    async fn append_entries(
        &mut self,
        rpc: AppendEntriesRequest<C>,
        option: RPCOption,
    ) -> Result<AppendResult<C>, RPCError<C>> {
        self.exchange(Request::AppendEntries(rpc), option.hard_ttl(), |response| {
            if let Response::AppendEntries(result) = response {
                Some(result)
            } else {
                None
            }
        })
        .await
    }

    async fn vote(
        &mut self,
        rpc: VoteRequest<C>,
        option: RPCOption,
    ) -> Result<VoteResponse<C>, RPCError<C>> {
        self.exchange(Request::Vote(rpc), option.hard_ttl(), |response| {
            if let Response::Vote(vote) = response {
                Some(vote)
            } else {
                None
            }
        })
        .await
    }

    async fn pre_vote(
        &mut self,
        rpc: VoteRequest<C>,
        option: RPCOption,
    ) -> Result<VoteResponse<C>, RPCError<C>> {
        self.exchange(Request::PreVote(rpc), option.hard_ttl(), |response| {
            if let Response::PreVote(vote) = response {
                Some(vote)
            } else {
                None
            }
        })
        .await
    }

    /// Sends `snapshot` by its chunks, each request within `option`'s
    /// deadline, and stops when `cancel` resolves.
    async fn full_snapshot(
        &mut self,
        vote: Vote,
        snapshot: Snapshot,
        cancel: impl Future<Output = ReplicationClosed> + Send + 'static,
        option: RPCOption,
    ) -> Result<SnapshotResponse<C>, StreamingError<C>> {
        let sending = pin!(self.send_snapshot(vote, &snapshot, option.hard_ttl()));
        match select(pin!(cancel), sending).await {
            Either::Left((closed, _)) => Err(StreamingError::Closed(closed)),
            Either::Right((sent, _)) => sent.map_err(|error| match error {
                RPCError::Unreachable(unreachable) => StreamingError::Unreachable(unreachable),
                RPCError::Network(network) => StreamingError::Network(network),
                other @ (RPCError::Timeout(_) | RPCError::RemoteError(_)) => {
                    StreamingError::Network(NetworkError::new(&other))
                }
            }),
        }
    }
}

/// What the receiver said to a manifest or a chunk.
enum Answer<C: openraft::RaftTypeConfig> {
    /// It lacks these chunks: send them.
    Lacks(Vec<u32>),
    /// It kept the chunk: send the next.
    Kept,
    /// It installed the snapshot, or holds a higher vote: stop.
    Done(SnapshotResponse<C>),
}

impl<C: Config> Answer<C> {
    /// The answer `response` gives to a manifest or a chunk, if it is one.
    fn of(response: Response<C>) -> Option<Self> {
        match response {
            Response::InstallSnapshot(installed) => Some(Self::Done(installed)),
            Response::Received => Some(Self::Kept),
            Response::Lacks(lacks) => Some(Self::Lacks(lacks)),
            Response::Refused(_)
            | Response::AppendEntries(_)
            | Response::Vote(_)
            | Response::PreVote(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::time::Duration;

    use openraft::AsyncRuntime as _;
    use openraft::error::RPCError;
    use openraft::network::{RPCOption, RaftNetworkFactory as _, v2::RaftNetworkV2 as _};
    use openraft::raft::{SnapshotResponse, VoteRequest};
    use openraft_rt_sim::SimRuntime;

    use oleaph_shard::ShardId;

    use std::future::Future;
    use std::pin::Pin;
    use std::sync::Arc;

    use openraft::error::{ReplicationClosed, StreamingError};
    use parking_lot::Mutex;

    use oleaph_shard::ShardState;
    use oleaph_storage::{Command, Version, WriteBatch};

    use super::chunk::SnapshotChunk;
    use super::rpc::{Message, Refusal, Request, Response};
    use super::{Connection, Failure, Network, Transport};
    use crate::snapshot::{Snapshot, SnapshotBytes};
    use crate::types::testing::peer;
    use crate::types::{NodeId, Peer, SnapshotMeta, Vote};

    crate::declare_config!(Test, SimRuntime);

    /// Answers every request with a fixed outcome.
    #[derive(Debug, Clone, Copy)]
    enum Canned {
        Refuse,
        Mismatch,
        Fail,
        Slow,
    }

    impl Transport<Test> for Canned {
        type Connection = Self;

        fn connect(&self, _target: NodeId, _peer: &Peer) -> Self {
            *self
        }
    }

    impl Connection<Test> for Canned {
        async fn call(
            &mut self,
            _message: Message<Test>,
            _deadline: Duration,
        ) -> Result<Response<Test>, Failure> {
            match self {
                Self::Refuse => Ok(Response::Refused(Refusal::Forged)),
                Self::Mismatch => Ok(Response::InstallSnapshot(SnapshotResponse::new(Vote::new(
                    1,
                    NodeId::new(1),
                )))),
                Self::Fail => Err(Failure::Unreachable(io::Error::other("down"))),
                Self::Slow => Err(Failure::Timeout),
            }
        }
    }

    #[test]
    fn failures_and_wrong_answers_become_errors() {
        SimRuntime::with_seed(0).block_on(async {
            for (canned, unreachable) in [
                (Canned::Refuse, true),
                (Canned::Mismatch, false),
                (Canned::Fail, true),
                (Canned::Slow, true),
            ] {
                let mut network = Network::new(canned, ShardId::FIRST);
                let mut link = network.new_client(NodeId::new(2), &peer(2)).await;
                let request = VoteRequest::new(Vote::new(1, NodeId::new(1)), None);
                let option = RPCOption::new(Duration::from_secs(1));
                let error = link.vote(request, option).await.unwrap_err();
                assert_eq!(
                    matches!(error, RPCError::Unreachable(_)),
                    unreachable,
                    "{canned:?}: {error}"
                );
                assert!(
                    error.to_string().contains("n2"),
                    "{canned:?} names the peer: {error}"
                );
            }
        });
    }

    /// What the receiver of a snapshot was sent: its manifest, or the
    /// chunk of an index.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Sent {
        Manifest,
        Chunk(u32),
    }

    /// Takes a snapshot's manifest and chunks, noting each one with its
    /// deadline, and answers as `answer` says for the nth request.
    #[derive(Clone)]
    struct Taker {
        seen: Arc<Mutex<Vec<(Sent, Duration)>>>,
        answer: fn(usize, Sent) -> Response<Test>,
    }

    impl Transport<Test> for Taker {
        type Connection = Self;

        fn connect(&self, _target: NodeId, _peer: &Peer) -> Self {
            self.clone()
        }
    }

    impl Connection<Test> for Taker {
        async fn call(
            &mut self,
            message: Message<Test>,
            deadline: Duration,
        ) -> Result<Response<Test>, Failure> {
            let sent = match message.into_request() {
                Request::Manifest { .. } => Sent::Manifest,
                Request::InstallSnapshot { chunk, .. } => Sent::Chunk(index(&chunk)),
                Request::AppendEntries(_)
                | Request::Vote(_)
                | Request::PreVote(_)
                | Request::Mail { .. } => {
                    return Ok(Response::Refused(Refusal::Malformed));
                }
            };
            let mut seen = self.seen.lock();
            seen.push((sent, deadline));
            Ok((self.answer)(seen.len(), sent))
        }
    }

    /// The index `chunk` carries, read back from its encoding.
    fn index(chunk: &SnapshotChunk) -> u32 {
        let mut encoded = Vec::new();
        chunk.put(&mut encoded).unwrap();
        let mut reader = oleaph_codec::Reader::new(&encoded);
        let _meta = <SnapshotMeta as crate::codec::Meta>::read(&mut reader).unwrap();
        reader.read().unwrap()
    }

    /// The chunks the snapshot [`send`] sends lack, but the head's.
    const KEPT: u32 = 1;

    /// Lacks every chunk but [`KEPT`], keeps all but the last and installs
    /// the snapshot at the last.
    fn installed(_nth: usize, sent: Sent) -> Response<Test> {
        match sent {
            Sent::Manifest => {
                Response::Lacks((0..chunks()).filter(|&index| index != KEPT).collect())
            }
            Sent::Chunk(index) if index.saturating_add(1) == chunks() => {
                Response::InstallSnapshot(SnapshotResponse::new(leader()))
            }
            Sent::Chunk(_) => Response::Received,
        }
    }

    fn deposed(_nth: usize, _sent: Sent) -> Response<Test> {
        Response::InstallSnapshot(SnapshotResponse::new(Vote::new_committed(
            9,
            NodeId::new(3),
        )))
    }

    fn lost(nth: usize, sent: Sent) -> Response<Test> {
        if nth == 2 {
            Response::Refused(Refusal::OutOfOrder)
        } else {
            installed(nth, sent)
        }
    }

    fn never_installed(nth: usize, sent: Sent) -> Response<Test> {
        match sent {
            Sent::Manifest => installed(nth, sent),
            Sent::Chunk(_) => Response::Received,
        }
    }

    fn lacks_past_the_end(_nth: usize, _sent: Sent) -> Response<Test> {
        Response::Lacks(vec![chunks()])
    }

    /// What came of sending a snapshot, and what the receiver saw of each
    /// request, with its deadline.
    type Outcome = (
        Result<SnapshotResponse<Test>, StreamingError<Test>>,
        Vec<(Sent, Duration)>,
    );

    /// When the replication that sends a snapshot is closed.
    #[derive(Debug, Clone, Copy)]
    enum Cancel {
        Never,
        AtOnce,
    }

    fn leader() -> Vote {
        Vote::new_committed(2, NodeId::new(1))
    }

    /// The snapshot [`send`] sends: 8000 keys of a KiB, in a few chunks.
    fn snapshot() -> Snapshot {
        let mut state = ShardState::default();
        let mut batch = WriteBatch::new();
        for key in 0_u32..8000 {
            batch = batch.put(key.to_be_bytes(), [7; 1024]);
        }
        let _committed = state.apply(Version::new(1), Command::Kv(batch));
        let meta = SnapshotMeta::default();
        let snapshot = SnapshotBytes::encode(&meta, &state).unwrap().into();
        Snapshot { meta, snapshot }
    }

    /// How many chunks [`snapshot`] has.
    fn chunks() -> u32 {
        let snapshot = snapshot();
        u32::try_from(snapshot.snapshot.chunks().unwrap().len()).unwrap()
    }

    /// Sends [`snapshot`] to a [`Taker`] answering with `answer`, and
    /// returns the outcome and what the taker saw.
    fn send(answer: fn(usize, Sent) -> Response<Test>, cancel: Cancel) -> Outcome {
        SimRuntime::with_seed(0).block_on(async move {
            let taker = Taker {
                seen: Arc::default(),
                answer,
            };
            let mut network = Network::new(taker.clone(), ShardId::FIRST);
            let mut link = network.new_client(NodeId::new(2), &peer(2)).await;
            let option = RPCOption::new(Duration::from_millis(200));
            let wait: Pin<Box<dyn Future<Output = ()> + Send>> = match cancel {
                Cancel::Never => Box::pin(std::future::pending()),
                Cancel::AtOnce => Box::pin(std::future::ready(())),
            };
            let closing = async move {
                wait.await;
                ReplicationClosed::new("cancelled")
            };
            let outcome = link
                .full_snapshot(leader(), snapshot(), closing, option)
                .await;
            let seen = taker.seen.lock().clone();
            (outcome, seen)
        })
    }

    #[test]
    fn a_snapshot_goes_by_the_chunks_lacked_and_the_last_waits_for_the_install() {
        let (outcome, seen) = send(installed, Cancel::Never);
        assert_eq!(outcome.unwrap().vote, leader(), "installed");
        let count = chunks();
        assert!(count > 3, "{count} chunks");
        let ttl = Duration::from_millis(200);
        let total: u64 = snapshot()
            .snapshot
            .chunks()
            .unwrap()
            .iter()
            .map(|chunk| u64::try_from(chunk.len()).unwrap())
            .sum();
        let installing = super::install_deadline(total, ttl);
        assert!(installing > ttl, "the install takes longer");
        let mut expected = vec![(Sent::Manifest, installing)];
        for index in (0..count).filter(|&index| index != KEPT) {
            let wait = if index.saturating_add(1) == count {
                installing
            } else {
                ttl
            };
            expected.push((Sent::Chunk(index), wait));
        }
        assert_eq!(seen, expected, "the manifest, then each chunk lacked");
    }

    #[test]
    fn sending_stops_at_a_higher_vote() {
        let (outcome, seen) = send(deposed, Cancel::Never);
        assert_eq!(outcome.unwrap().vote.leader_id.term, 9, "higher vote");
        assert_eq!(seen.len(), 1, "stopped at the manifest");
    }

    #[test]
    fn sending_stops_at_a_refusal() {
        let (outcome, seen) = send(lost, Cancel::Never);
        assert!(
            matches!(outcome, Err(StreamingError::Unreachable(_))),
            "{outcome:?}"
        );
        assert_eq!(seen.len(), 2, "stopped at the refusal");
    }

    #[test]
    fn a_last_chunk_received_but_not_installed_is_a_mismatch() {
        let (outcome, seen) = send(never_installed, Cancel::Never);
        assert!(
            matches!(outcome, Err(StreamingError::Network(_))),
            "{outcome:?}"
        );
        assert_eq!(
            seen.len(),
            usize::try_from(chunks()).unwrap(),
            "every chunk lacked"
        );
    }

    #[test]
    fn a_chunk_the_snapshot_does_not_have_is_a_mismatch() {
        let (outcome, seen) = send(lacks_past_the_end, Cancel::Never);
        assert!(
            matches!(outcome, Err(StreamingError::Network(_))),
            "{outcome:?}"
        );
        assert_eq!(seen.len(), 1, "the manifest alone");
    }

    #[test]
    fn sending_stops_when_cancelled() {
        let (outcome, seen) = send(installed, Cancel::AtOnce);
        assert!(
            matches!(outcome, Err(StreamingError::Closed(_))),
            "{outcome:?}"
        );
        assert!(seen.is_empty(), "nothing sent");
    }

    #[test]
    fn a_snapshot_whose_chunks_are_all_held_installs_at_its_manifest() {
        let (outcome, seen) = send(deposed_at_none, Cancel::Never);
        assert_eq!(outcome.unwrap().vote, leader(), "installed");
        assert_eq!(seen.len(), 1, "the manifest alone");
    }

    fn deposed_at_none(_nth: usize, _sent: Sent) -> Response<Test> {
        Response::InstallSnapshot(SnapshotResponse::new(leader()))
    }

    #[test]
    fn a_snapshot_that_does_not_decode_is_not_sent() {
        SimRuntime::with_seed(0).block_on(async {
            let taker = Taker {
                seen: Arc::default(),
                answer: installed,
            };
            let mut network = Network::new(taker.clone(), ShardId::FIRST);
            let mut link = network.new_client(NodeId::new(2), &peer(2)).await;
            let garbage = Snapshot {
                meta: SnapshotMeta::default(),
                snapshot: SnapshotBytes::from_vec(vec![7; 10]).into(),
            };
            let option = RPCOption::new(Duration::from_millis(200));
            let outcome = link
                .full_snapshot(leader(), garbage, std::future::pending(), option)
                .await;
            assert!(
                matches!(outcome, Err(StreamingError::Network(_))),
                "{outcome:?}"
            );
            assert!(taker.seen.lock().is_empty(), "nothing sent");
        });
    }
}
