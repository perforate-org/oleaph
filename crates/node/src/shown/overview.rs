//! What a node sees of itself and of its cluster, for its console in the
//! browser ([`oleaph_console`]).
//!
//! All of it is what the node holds: how it fares ([`Fare`]), what the
//! others said last of how they do, and what its replica of the meta shard
//! applied. Nothing waits for another node, so that an operator sees a
//! cluster whose shards have no leader too, as it was last.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;

use oleaph_consensus::{NodeId, Peer};
use oleaph_console::{Folder, Measures, Watched};
use oleaph_crypto::Principal;
use oleaph_fetch::Authorities;
use oleaph_net::Quic;
use oleaph_shard::SpaceId;
use serde::Serialize;
use tokio::net::TcpListener;
use tokio::runtime::Handle;
use tokio::task::JoinSet;

use super::apps::{self, Apps};
use super::cluster::Cluster;
use super::github::{Errand, Ran, Sources};
use super::graph::{Found, Graphs, Labels, Question};
use super::linking::{Link, Linked, Linker};
use super::others::{Other, Others};
use super::steering::{Steer, Way, steered};
use crate::args::looking::Wanted;
use crate::chores::balance::fare::{Fare, Witness, now};
use crate::chores::install::makers::Makers;
use crate::client::watch::Paged;
use crate::client::watch::logs::gathered;

/// The console a node serves. It stops when dropped.
#[derive(Debug)]
pub struct Desk {
    /// The one that serves it.
    _task: JoinSet<()>,
    addr: SocketAddr,
}

impl Desk {
    /// Starts serving what `view` sees over the connections to `listener`,
    /// to the operators kept in the node's directory `dir`.
    ///
    /// # Errors
    ///
    /// When the listener has no address, or the directory cannot be written.
    pub fn start(listener: TcpListener, dir: &Path, view: View) -> std::io::Result<Self> {
        let addr = listener.local_addr()?;
        let folder = Folder::of(dir);
        folder.listens_at(addr)?;
        let mut task = JoinSet::new();
        let _started = task.spawn(oleaph_console::serve(listener, folder, view));
        Ok(Self { _task: task, addr })
    }

    /// Where it listens.
    #[must_use]
    pub const fn addr(&self) -> SocketAddr {
        self.addr
    }
}

/// What a node looks at to see itself and its cluster.
#[derive(Debug)]
pub struct View {
    node: Me,
    /// The node itself, as others reach it.
    here: (NodeId, Peer),
    witness: Arc<Witness>,
    others: Arc<Others>,
    linker: Linker,
    quic: Quic,
    makers: Makers,
    graphs: Graphs,
}

impl View {
    /// That of node `id` with the directory `dir`, which is reached as `peer`
    /// and by `doors`, whose replicas `witness` sees, and which hears from the
    /// `others`. It asks them for logs through `quic`. The CI services that
    /// `authorities` vouch for tell it of repositories. The `makers` read its apps, and the
    /// `graphs` are what it asks for its operators.
    #[must_use]
    pub(crate) fn new(
        (id, peer, dir): (NodeId, &Peer, &Path),
        doors: Doors,
        (witness, others): (Arc<Witness>, Arc<Others>),
        (quic, authorities): (Quic, Authorities),
        (makers, graphs): (Makers, Graphs),
    ) -> Self {
        Self {
            node: Me {
                id: id.get().to_string(),
                peer: format!("{},{}", peer.addr(), peer.key()),
                doors,
            },
            linker: Linker::new(quic.clone(), authorities, Sources::at(dir)),
            here: (id, peer.clone()),
            others,
            quic,
            witness,
            makers,
            graphs,
        }
    }
}

impl Watched for View {
    type Overview = Overview;

    fn overview(&self) -> Overview {
        Overview {
            as_of: now().millis(),
            node: self.node.clone(),
            fare: self.witness.look(),
            others: self.others.all(),
            cluster: self.witness.registry().as_ref().map(Cluster::of),
        }
    }

    fn measures(&self) -> Measures {
        self.witness.measures()
    }

    type Apps = Apps;

    fn apps(&self, space: u64) -> Option<Apps> {
        let space = SpaceId::new(space.try_into().ok()?);
        let held = apps::held(&self.witness.of_space(space), &self.makers);
        held.or_else(|| apps::seen(&*self.witness.meta()?, space, &self.makers))
    }

    type Labels = Labels;

    async fn labels(&self, by: &Principal, space: u64) -> Result<Labels, String> {
        let space = u32::try_from(space).map_err(|error| error.to_string())?;
        self.graphs.labels(by, SpaceId::new(space)).await
    }

    type Question = Question;
    type Found = Found;

    async fn query(&self, by: &Principal, question: Question) -> Result<Found, String> {
        self.graphs.answer(by, question).await
    }

    type Link = Link;
    type Linked = Linked;

    async fn link(&self, link: Link) -> Result<Linked, String> {
        self.linker.link(self.witness.meta(), link).await
    }

    type Steer = Steer;
    type Steered = Option<Way>;

    async fn steer(&self, steer: Steer) -> Result<Option<Way>, String> {
        steered(self.witness.meta(), &self.quic, steer).await
    }

    type Logs = Paged;

    fn logs(&self, space: u64, options: Vec<(String, String)>) -> Option<Paged> {
        let space = SpaceId::new(u32::try_from(space).ok()?);
        let (apps, options): (Vec<_>, Vec<_>) =
            options.into_iter().partition(|(name, _)| name == "app");
        let source = match apps.last() {
            Some((_, app)) => Some(app.parse().ok()?),
            None => None,
        };
        let wanted = Wanted::named(&options)?;
        let mut nodes = self.witness.others();
        nodes.extend([self.here.clone()]);
        let gathering = gathered(self.quic.clone(), nodes, (space, source), &wanted);
        let gathered = Handle::current().block_on(gathering);
        Some(Paged::from(&gathered))
    }

    type Errand = Errand;
    type Ran = Ran;

    async fn github(&self, by: &Principal, errand: Errand) -> Result<Ran, String> {
        self.linker.github(by, errand).await
    }
}

/// What a node sees, as its console tells it.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Overview {
    /// When it looked.
    as_of: u64,
    node: Me,
    /// How the node itself fares.
    #[serde(flatten)]
    fare: Fare,
    others: Vec<Other>,
    /// What its replica of the meta shard knows: nothing if it holds none.
    cluster: Option<Cluster>,
}

/// The node itself.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Me {
    id: String,
    /// Where other nodes and clients reach it, and the key they know it by.
    peer: String,
    doors: Doors,
}

/// A protocol besides its own that a node takes requests of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum Protocol {
    /// Calls of apps, GQL, SQL and searches.
    Http,
    /// The same, over TLS.
    Https,
    /// Those of Redis clients.
    Redis,
    /// Those of `PostgreSQL`'s.
    Postgres,
    /// Those to an object storage.
    S3,
}

/// Where a node takes the requests of each protocol that it does.
pub type Doors = BTreeMap<Protocol, SocketAddr>;
