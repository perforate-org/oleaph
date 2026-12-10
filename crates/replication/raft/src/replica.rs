//! A replica: one Raft node with its log store and state machine.

mod amnesia;
pub(crate) mod cft;
pub(crate) mod log_store;
pub(crate) mod txn;

use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use oleaph_consensus::{Duty, Members, Reads, Replicated, Role, Route};
use oleaph_metrics::{Exposition, Histogram, Histograms, Label, Values};
use oleaph_shard::{Applied, Halves, Shard, ShardId, ShardState, ShardStateOn, Split};
use oleaph_storage::{
    AnyMedium, Command, KvStateOn, Outcome, PagedError, Restrata, Spans, Version, WriteBatch,
};
use openraft::error::{ClientWriteError, Fatal, InitializeError, LinearizableReadError, RaftError};
use openraft::network::NetSnapshot;
use openraft::raft::ClientWriteResponse;
use openraft::type_config::TypeConfigExt as _;
use openraft::type_config::async_runtime::WatchReceiver as _;
use openraft::{LinearizerOption, Raft, RaftNetworkFactory, ServerState};

use crate::config::{Config, MembershipEdit};
use crate::error::{Error, Result};
use crate::layout::Home;
use crate::network::chunk::{Assembly, Outgoing, Received, SnapshotChunk, SnapshotManifest};
use crate::network::rpc::{Refusal, Request, Response};
use crate::proposal::Proposal;
use crate::snapshot::SnapshotData;
use crate::state_machine::StateMachine;
use crate::types::{Flush, LogId, Membership, NodeId, Peer, Progress, Recall, Vote};

use self::amnesia::{Amnesia, Ballot};
use self::log_store::LogStore;
use self::txn::{Holder, Txn, misrouted, version};
use oleaph_crypto::{KeyPurpose, NodeSecret, SigningKey};
use oleaph_wal::disk;

/// Who a replica is: its id in the cluster and the secret its keys come
/// from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    id: NodeId,
    secret: NodeSecret,
    /// Where it listens, once it does.
    addr: Option<SocketAddr>,
}

impl Member {
    /// The member `id`, holding `secret`.
    #[must_use]
    pub const fn new(id: NodeId, secret: NodeSecret) -> Self {
        Self {
            id,
            secret,
            addr: None,
        }
    }

    /// The member, listening on `addr`: the others reach it at
    /// [`Member::peer`] of it.
    #[must_use]
    pub const fn at(mut self, addr: SocketAddr) -> Self {
        self.addr = Some(addr);
        self
    }

    /// How others reach it, once it listens.
    #[must_use]
    pub fn reached(&self) -> Option<Peer> {
        self.addr.map(|addr| self.peer(addr))
    }

    /// Its id.
    #[must_use]
    pub const fn id(&self) -> NodeId {
        self.id
    }

    /// Its secret.
    #[must_use]
    pub const fn secret(&self) -> &NodeSecret {
        &self.secret
    }

    /// How others reach it when it listens on `addr`.
    #[must_use]
    pub fn peer(&self, addr: SocketAddr) -> Peer {
        Peer::new(addr, self.secret.public_key(KeyPurpose::Transport))
    }
}

/// One node's replica of one shard: a [`LogStore`] and a
/// [`StateMachine`], in the shard's directory of a
/// [`Store`](crate::Store).
///
/// A write returns once a quorum holds it durably: under
/// [`Flush::EachAppend`], every replica syncs its log before it
/// acknowledges entries, and the leader syncs its own before it counts
/// itself. Under [`Flush::Every`] a quorum only holds it in memory until
/// the next sync, and a replica that crashes meanwhile comes back
/// [`Recall::Forgetful`].
#[derive(Debug)]
pub struct Replica<C: Config> {
    id: NodeId,
    shard: ShardId,
    raft: Raft<C, StateMachine>,
    state: StateMachine,
    /// The log, which openraft holds too: for its syncs, its flush and
    /// what it recalls.
    log: LogStore,
    /// Whether it may have forgotten entries it acknowledged, and so
    /// withholds its vote.
    amnesia: Amnesia,
    /// How a read makes sure this replica still leads (see `read`).
    lease: LinearizerOption,
    /// How long each proposal took from this replica, as the leader, to
    /// being committed and applied. Proposals that failed are not counted.
    commits: Histogram,
    /// The snapshot the leader is sending, as far as it has come.
    incoming: parking_lot::Mutex<Assembly>,
}

/// Where a replica stands, from its own point of view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    role: Role,
    term: u64,
    leader: Option<NodeId>,
    last_log: Option<u64>,
    applied: Option<u64>,
    snapshot: Option<u64>,
    purged: Option<u64>,
}

impl Status {
    /// The role.
    #[must_use]
    pub const fn role(&self) -> Role {
        self.role
    }

    /// The current term.
    #[must_use]
    pub const fn term(&self) -> u64 {
        self.term
    }

    /// The leader this replica knows of.
    #[must_use]
    pub const fn leader(&self) -> Option<NodeId> {
        self.leader
    }

    /// The index of the last entry in the log.
    #[must_use]
    pub const fn last_log(&self) -> Option<u64> {
        self.last_log
    }

    /// The index of the last entry applied to the state machine.
    #[must_use]
    pub const fn applied(&self) -> Option<u64> {
        self.applied
    }

    /// The index of the last entry the stored snapshot holds.
    #[must_use]
    pub const fn snapshot(&self) -> Option<u64> {
        self.snapshot
    }

    /// The index of the last entry purged from the log.
    #[must_use]
    pub const fn purged(&self) -> Option<u64> {
        self.purged
    }
}

impl<C: Config> Replica<C> {
    /// Opens `member`'s replica of `shard` at `home`, recovering its log
    /// and state, and starts it. Other replicas are reached through
    /// `network`.
    pub(crate) async fn open<N>(
        member: &Member,
        shard: ShardId,
        home: Home,
        config: Arc<openraft::Config>,
        network: N,
    ) -> Result<Self>
    where
        N: RaftNetworkFactory<C>,
        N::Network: NetSnapshot<C, SnapshotData = SnapshotData>,
    {
        let log = LogStore::open(
            &home.log(),
            member.secret.signing_key(KeyPurpose::WalSigning),
        )?;
        let state = StateMachine::open(home, shard)?;
        // A forgetful replica waits this many longest election timeouts
        // for a leader before it takes part in elections again.
        let wait = Duration::from_millis(config.election_timeout_max.saturating_mul(3));
        let lease = lease(&config);
        let config = Amnesia::config(log.recall(), &config);
        let raft = Raft::new(member.id, config, network, log.clone(), state.clone())
            .await
            .map_err(stopped)?;
        flush_every_so_often::<C>(&log);
        let amnesia = Amnesia::open(member.id, &log, &raft, wait);
        Ok(Self {
            id: member.id,
            shard,
            raft,
            state,
            log,
            amnesia,
            lease,
            commits: Histogram::default(),
            incoming: parking_lot::Mutex::default(),
        })
    }

    /// Makes `voters` the first membership of a new cluster. Call it on one
    /// replica, once.
    pub(crate) async fn initialize(
        &self,
        voters: impl IntoIterator<Item = (NodeId, Peer)>,
    ) -> Result<()> {
        let members: BTreeMap<NodeId, Peer> = voters.into_iter().collect();
        self.raft
            .initialize(members)
            .await
            .map_err(|error| match error {
                RaftError::APIError(InitializeError::NotAllowed(_)) => Error::Initialized,
                RaftError::APIError(other) => Error::Raft(Box::new(other)),
                RaftError::Fatal(fatal) => stopped(fatal),
            })
    }

    /// Replicates `batch` and applies it. Returns once a quorum holds it
    /// durably and this replica applied it.
    ///
    /// # Errors
    ///
    /// [`Error::NotLeader`] when this replica cannot take writes, and
    /// [`Error::Discarded`] when it lost leadership after logging the
    /// write: then nobody knows whether the write commits.
    ///
    /// [`Error::Misrouted`] when a key is not in the shard: it split
    /// meanwhile. Nothing is written.
    pub async fn write(&self, batch: WriteBatch) -> Result<u64> {
        let proposal = Proposal::new(Command::Kv(batch), C::now())?;
        let response = self.replicate(proposal).await?;
        let _version: Version = version(response.data)?;
        Ok(response.log_id.index)
    }

    /// Splits the shard at `at`: once the split applies, the keys from `at`
    /// on belong to the new shard `right`, replicated by the same members.
    /// Returns the two halves.
    ///
    /// The split is for the shard as this replica last applied it; if the
    /// shard split since, or `at` is not strictly inside its span, nothing
    /// changes.
    ///
    /// # Errors
    ///
    /// [`Error::Misrouted`] when the split does not apply, and otherwise
    /// as [`Replica::write`].
    pub(crate) async fn split(&self, at: &[u8], right: ShardId) -> Result<Halves> {
        let epoch = self.shard().epoch();
        let proposal = Proposal::split(Split::new(at, right, epoch))?;
        let response = self.replicate(proposal).await?;
        match response.data {
            Applied::Split(halves) => Ok(halves),
            Applied::Misrouted(shard) => Err(misrouted(shard)),
            Applied::Locked => Err(Error::Locked),
            Applied::Data(_) | _ => Err(Error::Raft("a split applied as a command".into())),
        }
    }

    /// The id of the shard it replicates.
    #[must_use]
    pub const fn shard_id(&self) -> ShardId {
        self.shard
    }

    /// Whether the replica holds a state yet: one it was seeded with, a
    /// snapshot it received, or entries it applied. A replica that a
    /// message opened holds none until the leader sends it a snapshot, and
    /// until then [`Replicated::shard`] does not describe its shard.
    #[must_use]
    pub fn is_initialized(&self) -> bool {
        self.state.is_initialized()
    }

    /// Adds `id`, reached as `peer`, as a learner: the leader starts sending
    /// it the log, or its snapshot when the log is purged, but it does not
    /// vote. Returns once the membership with the learner committed;
    /// [`Replica::progress`] then tells when it caught up.
    ///
    /// # Errors
    ///
    /// [`Error::NotLeader`] when this replica cannot change the membership.
    pub async fn add_learner(&self, id: NodeId, peer: Peer) -> Result<u64> {
        written(self.raft.add_learner(id, peer, false).await).map(|response| response.log_id.index)
    }

    /// How far `id` is from holding everything the leader committed.
    #[must_use]
    pub fn progress(&self, id: NodeId) -> Progress {
        let metrics = self.raft.metrics();
        let metrics = metrics.borrow_watched();
        let membership = metrics.membership_config.membership();
        if membership.voter_ids().any(|voter| voter == id) {
            return Progress::Voter;
        }
        if membership.get_node(&id).is_none() {
            return Progress::Stranger;
        }
        let Some(replication) = metrics.replication.as_ref() else {
            return Progress::Unknown;
        };
        let index = |log_id: Option<LogId>| log_id.map_or(0, |log_id| log_id.index);
        let matched = index(replication.get(&id).copied().flatten());
        let committed = index(metrics.cluster_committed);
        if matched >= committed {
            Progress::CaughtUp
        } else {
            Progress::Behind { matched, committed }
        }
    }

    /// Makes the learner `id` a voter, once it caught up: a voter that is
    /// behind would hold back every commit until it caught up.
    ///
    /// # Errors
    ///
    /// [`Error::NotCaughtUp`] when `id` is not a learner that caught up, and
    /// [`Error::NotLeader`] when this replica cannot change the membership.
    pub async fn promote(&self, id: NodeId) -> Result<u64> {
        match self.progress(id) {
            Progress::CaughtUp => {}
            Progress::Unknown => return Err(self.not_leader()),
            progress @ (Progress::Stranger | Progress::Voter | Progress::Behind { .. }) => {
                return Err(Error::NotCaughtUp { node: id, progress });
            }
        }
        let edit = MembershipEdit::AddVoterIds(BTreeSet::from([id]));
        written(self.raft.change_membership(edit, false).await)
            .map(|response| response.log_id.index)
    }

    /// Removes `id` from the cluster, voter or learner. Once the change
    /// commits, `id` gets no more entries and its votes no longer count; it
    /// should be shut down.
    ///
    /// # Errors
    ///
    /// [`Error::NotLeader`] when this replica cannot change the membership,
    /// and [`Error::Raft`] when `id` is the last voter.
    pub async fn remove(&self, id: NodeId) -> Result<u64> {
        let ids = BTreeSet::from([id]);
        let edit = match self.progress(id) {
            Progress::Voter => MembershipEdit::RemoveVoters(ids),
            Progress::Unknown => return Err(self.not_leader()),
            Progress::Stranger | Progress::Behind { .. } | Progress::CaughtUp => {
                MembershipEdit::RemoveNodes(ids)
            }
        };
        written(self.raft.change_membership(edit, false).await)
            .map(|response| response.log_id.index)
    }

    /// The membership this replica knows of, committed or not: who may
    /// send to it.
    #[must_use]
    pub fn membership(&self) -> Membership {
        self.raft
            .metrics()
            .borrow_watched()
            .membership_config
            .membership()
            .clone()
    }

    /// The members of the shard as this replica's log names them, unless
    /// a change of voters is under way.
    #[must_use]
    pub fn settled_members(&self) -> Option<Members> {
        let settled = self.membership().get_joint_config().len() == 1;
        settled.then(|| Replicated::members(self))
    }

    /// The log entry the membership of [`Replica::membership`] comes from,
    /// if any: a later change has a later entry.
    #[must_use]
    pub fn membership_log(&self) -> Option<LogId> {
        self.raft
            .metrics()
            .borrow_watched()
            .membership_config
            .log_id()
            .to_owned()
    }

    fn not_leader(&self) -> Error {
        Error::NotLeader {
            leader: self.status().leader(),
        }
    }

    /// A copy in memory of the shard's state as this replica applied it,
    /// wherever the replica keeps its keys.
    ///
    /// # Errors
    ///
    /// [`Error::Medium`] when the keys cannot be read.
    pub fn copied(&self) -> Result<ShardState> {
        self.state.read(|state| {
            let kv = state.kv().to_memory().map_err(Error::Medium)?;
            Ok(ShardState::new(state.shard().clone(), kv))
        })
    }

    /// Runs `read` against the shard's state as this replica applied it,
    /// which may lag the cluster.
    pub fn read_local<R>(&self, read: impl FnOnce(&ShardStateOn<AnyMedium>) -> R) -> R {
        self.state.read(read)
    }

    /// Replicates `proposal` through Raft and waits until it applied here,
    /// counting how long it took in [`Replica::commits`].
    async fn replicate(&self, proposal: Proposal) -> Result<ClientWriteResponse<C>> {
        let started = Instant::now();
        let response = written(self.raft.client_write(proposal).await)?;
        self.commits.record(started.elapsed());
        Ok(response)
    }

    /// Adds what this replica is doing to `out`, labelled by its shard:
    /// whether it leads, its term, its log positions, the shard's size,
    /// which walks its keys, how often its log syncs, and how long syncs of
    /// its log and its commits took.
    pub(crate) fn expose(&self, out: &mut Exposition) {
        let shard = [Label::new("shard", &self.shard.get())];
        let status = self.status();
        let gauges = [
            u64::from(status.role == Role::Leader),
            status.term,
            status.last_log.unwrap_or_default(),
            status.applied.unwrap_or_default(),
        ];
        let size = self.state.read(|state| size(state.kv()).ok());
        expose_shard(out, &shard, gauges, size);
        let flush = match self.log.flush() {
            Flush::Every(period) | Flush::Leader(period) => {
                u64::try_from(period.as_millis()).unwrap_or(u64::MAX)
            }
            Flush::EachAppend => 0,
        };
        out.value(&FLUSH, &shard, flush);
        out.histogram(&SYNCS, &shard, &self.log.syncs());
        out.histogram(&COMMITS, &shard, &self.commits);
    }

    /// Where this replica stands.
    #[must_use]
    pub fn status(&self) -> Status {
        let metrics = self.raft.metrics();
        let metrics = metrics.borrow_watched();
        let role = match metrics.state {
            ServerState::Learner => Role::Learner,
            ServerState::Follower => Role::Follower,
            ServerState::Candidate => Role::Candidate,
            ServerState::Leader => Role::Leader,
            ServerState::Shutdown => Role::Stopped,
        };
        Status {
            role,
            term: metrics.current_term,
            leader: metrics.current_leader,
            last_log: metrics.last_log_index,
            applied: self.state.applied().map(|log_id| log_id.index),
            snapshot: metrics.snapshot.map(|log_id| log_id.index),
            purged: metrics.purged.map(|log_id| log_id.index),
        }
    }

    /// The id of this replica.
    #[must_use]
    pub const fn id(&self) -> NodeId {
        self.id
    }

    /// Stops the replica as `stop` says.
    pub(crate) async fn shutdown(&self, stop: Stop) -> Result<()> {
        self.raft
            .shutdown()
            .await
            .map_err(|error| Error::Stopped(error.to_string().into()))?;
        match stop {
            Stop::Cleanly => self.log.stop(),
            Stop::AsACrash => Ok(()),
        }
    }

    /// Syncs the entries this replica appends as `flush` says from now on.
    ///
    /// # Errors
    ///
    /// When the log fails.
    pub fn set_flush(&self, flush: Flush) -> Result<()> {
        let before = self.log.flush();
        self.log.set_flush(flush.syncing())?;
        if before == Flush::EachAppend {
            flush_every_so_often::<C>(&self.log);
        }
        Ok(())
    }

    /// Moves this replica's keys a step towards keeping the keys of the
    /// spans `paged` in pages and the rest in memory, as the operator's
    /// moves of its namespace's keys say: call it again while it says
    /// [`Restrata::Going`]. Entries apply between steps; where the keys
    /// are kept changes neither what the replica holds nor how it reads.
    ///
    /// # Errors
    ///
    /// When the replica's pages cannot be made, or its keys cannot be
    /// read or kept.
    pub fn restrata(&self, paged: &Spans) -> Result<Restrata> {
        self.state.restrata(paged)
    }

    /// Whether this replica's log holds every entry it acknowledged.
    #[must_use]
    pub fn recall(&self) -> Recall {
        self.log.recall()
    }

    /// Handles `request` from another replica of the shard.
    ///
    /// # Errors
    ///
    /// [`Diverged`] when the request names, where this replica holds
    /// entries committed, other entries: a quorum that crashed while
    /// syncing only every so often lost entries this replica applied,
    /// and went on without them. Raft cannot take this replica back; it
    /// has to start over, empty.
    pub(crate) async fn handle(
        &self,
        request: Request<C>,
    ) -> std::result::Result<Response<C>, Diverged> {
        let response = match request {
            Request::AppendEntries(request) => {
                let named = request
                    .prev_log_id
                    .iter()
                    .chain(request.entries.iter().map(|entry| &entry.log_id));
                let leader = request.vote;
                self.lineage(leader, named)?;
                let appended = self.raft.append_entries(request).await;
                if let Ok(Ok(Some(matched))) = &appended
                    && self
                        .amnesia
                        .heard(&self.log, &self.raft, leader, *matched)
                        .is_err()
                {
                    return Ok(Response::Refused(Refusal::Stopped));
                }
                appended.map(Response::AppendEntries)
            }
            Request::Vote(request) => match self.amnesia.ballot() {
                Ballot::Cast => self.raft.vote(request).await.map(Response::Vote),
                Ballot::Withheld => return Ok(Response::Vote(self.withheld())),
            },
            Request::PreVote(request) => match self.amnesia.ballot() {
                Ballot::Cast => self.raft.pre_vote(request).await.map(Response::PreVote),
                Ballot::Withheld => return Ok(Response::PreVote(self.withheld())),
            },
            Request::InstallSnapshot { vote, chunk } => return self.receive(vote, chunk).await,
            Request::Manifest { vote, manifest } => return self.manifest(vote, manifest).await,
            // Mail is for a replica of `oleaph_cft`, which this is not.
            Request::Mail { .. } => return Ok(Response::Refused(Refusal::Malformed)),
        };
        Ok(response.unwrap_or(Response::Refused(Refusal::Stopped)))
    }

    /// Whether the entries `named` agree with the ones this replica holds
    /// committed. Raft takes every entry up to the committed one as
    /// matching, so another entry there would go unnoticed.
    ///
    /// Only a leader of `vote` at least as high as this replica's own
    /// counts: Raft refuses an older one, whose log may well differ.
    fn lineage<'named>(
        &self,
        vote: Vote,
        mut named: impl Iterator<Item = &'named LogId>,
    ) -> std::result::Result<(), Diverged> {
        let older = self.log.vote().is_some_and(|held| {
            !matches!(
                vote.partial_cmp(&held),
                Some(std::cmp::Ordering::Greater | std::cmp::Ordering::Equal)
            )
        });
        let local = self.raft.metrics().borrow_watched().local_committed;
        let Some(committed) = local.max(self.state.applied()) else {
            return Ok(());
        };
        if older {
            return Ok(());
        }
        let diverged = named.any(|log_id| {
            diverges(*log_id, self.log.log_id(log_id.index), committed) == Lineage::Diverged
        });
        if diverged { Err(Diverged) } else { Ok(()) }
    }

    /// Starts over the replica's home, empty but for its vote and flush,
    /// as one that forgot what it acknowledged. Call it once it stopped.
    pub(crate) fn start_over(&self, home: &Home, key: SigningKey) -> Result<()> {
        home.replace(|new| {
            // It keeps its keys where it kept them, starting with none.
            if home.pages().is_dir() {
                disk::create_dir_all(&new.pages())?;
            }
            self.log.forgotten(&new.log(), key)
        })
    }

    /// The answer to a candidate while this replica withholds its vote:
    /// not granted, with the vote and the log it holds.
    fn withheld(&self) -> openraft::raft::VoteResponse<C> {
        let vote = self.raft.metrics().borrow_watched().vote;
        openraft::raft::VoteResponse::new(vote, self.log.last(), false)
    }

    /// Starts taking the snapshot `manifest` names, from the leader of
    /// `vote`, with the chunks of this replica's own snapshot that it
    /// names, and answers with the chunks still to come, or installs the
    /// snapshot when none are.
    async fn manifest(
        &self,
        vote: Vote,
        manifest: SnapshotManifest,
    ) -> std::result::Result<Response<C>, Diverged> {
        if let Some(higher) = self.higher_vote(vote) {
            return Ok(higher);
        }
        let held = self
            .state
            .snapshot()
            .and_then(|held| Outgoing::of(&held).ok());
        let received = self
            .incoming
            .lock()
            .begin(vote, manifest, held, |meta| self.state.sink(meta));
        self.take(vote, received).await
    }

    /// Takes `chunk` of the snapshot the leader of `vote` sends, and
    /// installs the snapshot once its last chunk is in.
    async fn receive(
        &self,
        vote: Vote,
        chunk: SnapshotChunk,
    ) -> std::result::Result<Response<C>, Diverged> {
        if let Some(higher) = self.higher_vote(vote) {
            return Ok(higher);
        }
        let received = self.incoming.lock().add(vote, chunk);
        self.take(vote, received).await
    }

    /// The answer to a leader of a lower vote than this replica holds:
    /// that vote, so the sender stops.
    fn higher_vote(&self, vote: Vote) -> Option<Response<C>> {
        let held = self.raft.metrics().borrow_watched().vote;
        (held > vote)
            .then(|| Response::InstallSnapshot(openraft::raft::SnapshotResponse::new(held)))
    }

    /// Answers what a manifest or a chunk from the leader of `vote` did,
    /// installing the snapshot once it is whole.
    async fn take(
        &self,
        vote: Vote,
        received: Received,
    ) -> std::result::Result<Response<C>, Diverged> {
        Ok(match received {
            Received::Stray => Response::Refused(Refusal::OutOfOrder),
            Received::Damaged => Response::Refused(Refusal::Malformed),
            Received::Lacks(lacks) => Response::Lacks(lacks),
            Received::Part => Response::Received,
            Received::Whole(snapshot) => {
                self.lineage(vote, snapshot.meta.last_log_id.iter())?;
                let installed = self.raft.install_full_snapshot(vote, snapshot).await;
                // New pages that were not installed, the snapshot no newer
                // than the state, go, unless others are filled meanwhile.
                let incoming = self.incoming.lock();
                if !incoming.fills_pages() && self.state.drop_incoming().is_err() {
                    return Ok(Response::Refused(Refusal::Stopped));
                }
                drop(incoming);
                installed.map_or(
                    Response::Refused(Refusal::Stopped),
                    Response::InstallSnapshot,
                )
            }
        })
    }
}

/// A replica's log disagrees with its leader's where it holds entries
/// committed: see [`Replica::handle`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Diverged;

/// Whether two logs agree at an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lineage {
    /// They do, or one cannot tell.
    Shared,
    /// They hold different entries where one holds it committed.
    Diverged,
}

/// Whether a leader that names `named` agrees with a log that holds
/// `committed` committed, and `held` at the index of `named`, if it
/// holds the entry there or purged through it. After `committed` the
/// leader's log wins, as Raft says.
fn diverges(named: LogId, held: Option<LogId>, committed: LogId) -> Lineage {
    // Purged: a later leader than the committed entry's wrote another
    // entry at an index not after it.
    let diverged = named.index <= committed.index
        && held.map_or_else(|| named > committed, |held| held != named);
    if diverged {
        Lineage::Diverged
    } else {
        Lineage::Shared
    }
}

/// How a replica stops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stop {
    /// Its log is synced and marked as stopped cleanly.
    Cleanly,
    /// As a crash would: its log is left as it is.
    AsACrash,
}

/// Syncs `log` as its flush says, on a timer of the runtime of `C`, while
/// the log is open and syncs only every so often. A timer that finds its
/// log syncing each append again ends, and [`Replica::set_flush`] starts
/// another when it goes back to syncing every so often.
fn flush_every_so_often<C: Config>(log: &LogStore) {
    let Flush::Every(first) = log.flush() else {
        return;
    };
    let flusher = log.flusher();
    drop(C::spawn(async move {
        // Never a busy loop, whatever the period.
        let least = Duration::from_millis(1);
        let mut wait = first.max(least);
        loop {
            C::sleep(wait).await;
            match flusher.flush() {
                Ok(Some(next)) => wait = next.max(least),
                Ok(None) | Err(_) => break,
            }
        }
    }));
}

/// What applying a write did, or why it failed.
fn written<C: Config>(
    result: Result<ClientWriteResponse<C>, RaftError<C, ClientWriteError<C>>>,
) -> Result<ClientWriteResponse<C>> {
    match result {
        Ok(response) => Ok(response),
        Err(RaftError::APIError(ClientWriteError::ForwardToLeader(forward))) => {
            Err(Error::NotLeader {
                leader: forward.leader_id,
            })
        }
        Err(RaftError::APIError(ClientWriteError::LogEntryDiscarded(forward))) => {
            Err(Error::Discarded {
                leader: forward.leader_id,
            })
        }
        Err(RaftError::APIError(other)) => Err(Error::Raft(Box::new(other))),
        Err(RaftError::Fatal(fatal)) => Err(stopped(fatal)),
    }
}

fn stopped<C: Config>(fatal: Fatal<C>) -> Error {
    Error::Stopped(Box::new(fatal))
}

impl<C: Config> Holder for Replica<C> {
    fn state<T>(&self, read: impl FnOnce(&ShardStateOn<AnyMedium>) -> T) -> T {
        self.state.read(read)
    }

    async fn commit(&self, command: Command) -> Result<Applied> {
        let response = self.replicate(Proposal::new(command, C::now())?).await?;
        Ok(response.data)
    }
}

impl<C: Config> Replicated for Replica<C> {
    type Medium = AnyMedium;
    type Txn<'replica> = Txn<'replica, Self>;

    fn node(&self) -> NodeId {
        self.id
    }

    /// The shard as this replica last applied it.
    fn shard(&self) -> Shard {
        self.state.read(|state| state.shard().clone())
    }

    const READS: Reads = Reads::Linearizable;

    /// Here when this replica leads, else the leader it knows of.
    fn route(&self) -> Route {
        let status = self.status();
        match (status.role(), status.leader()) {
            (Role::Leader, _) => Route::Here,
            (_, Some(leader)) => Route::Leader(leader),
            (_, None) => Route::Unknown,
        }
    }

    /// Mine while this replica leads.
    fn duty(&self) -> Duty {
        if self.status().role() == Role::Leader {
            Duty::Mine
        } else {
            Duty::Others
        }
    }

    fn members(&self) -> Members {
        let membership = self.membership();
        let voters = membership.voter_ids().collect();
        let peers = membership
            .nodes()
            .map(|(id, peer)| (*id, peer.clone()))
            .collect();
        let position = self.membership_log().map_or(0, |log_id| log_id.index);
        Members::new(voters, peers, position)
    }

    /// Starts a transaction that reads the newest version this cluster
    /// committed: the leader confirms it still leads, as for
    /// [`Replicated::read`], and the transaction reads that version from this
    /// replica's state.
    ///
    /// ```text
    /// let mut txn = replica.begin().await?;
    /// let balance = txn.get(b"alice")?;
    /// txn.put("alice", debit(balance));
    /// txn.commit().await?;   // Err(Aborted) when alice changed meanwhile
    /// ```
    ///
    /// # Errors
    ///
    /// [`Error::NotLeader`] when this replica is not the leader.
    async fn begin(&self) -> oleaph_consensus::Result<Self::Txn<'_>> {
        let read_at = self.read(KvStateOn::version).await?;
        Ok(Txn::new(self, self.shard(), read_at))
    }

    /// Runs `read` against a state that reflects every write that returned
    /// before this call: the leader makes sure it still leads, and waits
    /// until it applied everything committed by then. The state holds the
    /// keys of the shard's span only.
    ///
    /// The leader leads while its lease holds (`lease`): then it reads
    /// with no message to the others. Once the lease runs out it asks a
    /// quorum at once, and reads when they answer.
    ///
    /// # Errors
    ///
    /// [`Error::NotLeader`] when this replica is not the leader.
    async fn read<R: Send>(
        &self,
        read: impl FnOnce(&KvStateOn<AnyMedium>) -> R + Send,
    ) -> oleaph_consensus::Result<R> {
        let linearizer = self
            .raft
            .get_local_read_linearizer(self.lease.clone())
            .await
            .map_err(|error| match error {
                RaftError::APIError(LinearizableReadError::ForwardToLeader(forward)) => {
                    Error::NotLeader {
                        leader: forward.leader_id,
                    }
                }
                RaftError::APIError(other) => Error::Raft(Box::new(other)),
                RaftError::Fatal(fatal) => stopped(fatal),
            })?;
        let _ready = linearizer.await_ready(&self.raft).await.map_err(stopped)?;
        Ok(self.state.read(|state| read(state.kv())))
    }

    async fn propose(&self, command: Command) -> oleaph_consensus::Result<Outcome> {
        let response = self.replicate(Proposal::new(command, C::now())?).await?;
        match response.data {
            Applied::Data(outcome) => Ok(outcome),
            Applied::Misrouted(shard) => Err(misrouted(shard).into()),
            Applied::Split(_) | _ => Err(Error::Raft("a command applied as a split".into()).into()),
        }
    }
}

const LEADER: Values = Values::gauge(
    "oleaph_shard_leader",
    "1 while this node's replica of the shard leads it, 0 otherwise.",
);
const TERM: Values = Values::gauge(
    "oleaph_raft_term",
    "The Raft term the replica is in; it grows by one an election.",
);
const LAST_LOG: Values = Values::gauge(
    "oleaph_raft_last_log_index",
    "The index of the last entry in the replica's log.",
);
const APPLIED: Values = Values::gauge(
    "oleaph_raft_applied_index",
    "The index of the last entry the replica applied.",
);
const FOOTPRINT: Values = Values::gauge(
    "oleaph_shard_footprint_bytes",
    "The bytes the shard's keys take with every version they keep: about its snapshot's size.",
);
const KEYS: Values = Values::gauge(
    "oleaph_shard_keys",
    "The keys the shard keeps versions of, removed ones included.",
);
const FLUSH: Values = Values::gauge(
    "oleaph_raft_flush_millis",
    "The longest the replica holds appended entries before it syncs them; 0 when it syncs each append.",
);
const SYNCS: Histograms = Histograms::new(
    "oleaph_wal_sync_seconds",
    "How long each fdatasync of the replica's log took.",
);
pub(crate) const COMMITS: Histograms = Histograms::new(
    "oleaph_commit_seconds",
    "How long each proposal this replica made as the leader took to commit and apply.",
);

/// Adds to `out`, labelled `shard`, what every replica tells: `gauges`,
/// whether it leads, its term, the index of the last entry of its log and
/// of the last it applied, and its shard's `size`, its footprint and its
/// keys, if it could tell it.
pub(crate) fn expose_shard(
    out: &mut Exposition,
    shard: &[Label],
    gauges: [u64; 4],
    size: Option<(u64, u64)>,
) {
    let [leads, term, last_log, applied] = gauges;
    out.value(&LEADER, shard, leads);
    out.value(&TERM, shard, term);
    out.value(&LAST_LOG, shard, last_log);
    out.value(&APPLIED, shard, applied);
    // A medium that fails to read leaves the shard's size unknown, and
    // unsaid.
    if let Some((footprint, keys)) = size {
        out.value(&FOOTPRINT, shard, footprint);
        out.value(&KEYS, shard, keys);
    }
}

/// The bytes `kv` takes and the keys it keeps, walking them.
pub(crate) fn size(kv: &KvStateOn<AnyMedium>) -> std::result::Result<(u64, u64), PagedError> {
    let keys = kv
        .keys()
        .try_fold(0_u64, |keys, key| key.map(|_| keys.saturating_add(1)))?;
    Ok((kv.footprint()?.bytes(), keys))
}

/// How a read under `config` makes sure its replica still leads: by a
/// quorum's answer to a message sent less than the shortest election
/// timeout ago, or else by a heartbeat sent at once.
///
/// A follower that answered a leader grants no vote for the longest
/// election timeout after (the leader's lease), and a leader counts that
/// time from when it sent the message, before the follower got it: so no
/// other leader is elected while a read relies on the answer. Reads trust
/// the answer for the shortest timeout only, which leaves the rest for
/// clocks that run at slightly different rates.
fn lease(config: &openraft::Config) -> LinearizerOption {
    let trusted = Duration::from_millis(config.election_timeout_min);
    LinearizerOption::new(Some(trusted), true)
}

#[cfg(test)]
mod tests {
    use super::{Lineage, Member, diverges};
    use crate::types::{LeaderId, LogId, NodeId};

    fn log_id(term: u64, index: u64) -> LogId {
        LogId::new(
            LeaderId {
                term,
                node_id: NodeId::new(1),
            },
            index,
        )
    }

    #[test]
    fn a_member_is_reached_once_it_listens() {
        let secret = oleaph_crypto::NodeSecret::from_seed([7; 32]);
        let member = Member::new(NodeId::new(7), secret);
        assert_eq!(member.reached(), None, "it listens nowhere yet");
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], 7));
        let listening = member.at(addr);
        assert_eq!(listening.reached(), Some(listening.peer(addr)));
    }

    #[test]
    fn a_leader_diverges_only_where_the_log_holds_entries_committed() {
        let committed = log_id(2, 5);
        for (named, held, lineage, case) in [
            (log_id(2, 5), Some(log_id(2, 5)), Lineage::Shared, "same"),
            (log_id(3, 5), Some(log_id(2, 5)), Lineage::Diverged, "other"),
            (log_id(3, 6), Some(log_id(2, 6)), Lineage::Shared, "after"),
            (log_id(1, 4), None, Lineage::Shared, "purged, earlier"),
            (log_id(2, 4), None, Lineage::Shared, "purged, same leader"),
            (log_id(3, 4), None, Lineage::Diverged, "purged, later"),
            (log_id(3, 5), None, Lineage::Diverged, "purged, at it"),
            (log_id(2, 5), None, Lineage::Shared, "purged, it"),
        ] {
            assert_eq!(diverges(named, held, committed), lineage, "{case}");
        }
    }
}
