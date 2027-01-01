//! How a client joins an Oleaph DB cluster.
//!
//! A client is known by its [secret], which it keeps in a directory of
//! its own. It asks the nodes it was told of first where the shards are,
//! and starts from [charters](oleaph_charter) to know whom to believe about a
//! Byzantine fault tolerant space ([`Anchors`]). An [`Entry`] is all
//! three, and [`Entry::join`] makes the [`Client`] of it.
//!
//! ```no_run
//! # async fn example() -> Result<(), Box<dyn std::error::Error>> {
//! use oleaph_join::{Entry, peer, resolve};
//!
//! let node = peer("1=127.0.0.1:7001,ed25519:00").ok_or("no such node")?;
//! let entry = Entry::new("client", vec![node], Vec::new());
//! let (_endpoint, client) = entry.join().await?;
//! let _space = resolve(&client, &"default".parse()?).await?;
//! # Ok(())
//! # }
//! ```

mod anchors;
pub mod secret;
mod url;
mod visit;

use std::collections::BTreeMap;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};

use oleaph_client::{Client, Reach, Signer, Time, Unheard, Unresolved};
use oleaph_consensus::{NodeId, Peer};
use oleaph_crypto::KeyPurpose;
use oleaph_meta::SpaceName;
use oleaph_net::{Endpoint, NetError, Quic, Wall};
use oleaph_shard::SpaceId;

use crate::secret::SecretFile;

pub use anchors::Anchors;
pub use url::{BadUrl, ClusterUrl, HostPort, NoHostPort};
pub use visit::{Identity, Visit};

/// Why a client did not join a cluster, or found no space in it.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The client's directory could not be read or written.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// The endpoint could not start.
    #[error(transparent)]
    Net(#[from] NetError),
    /// No node told the client where the shards are.
    #[error(transparent)]
    Unreached(#[from] Unheard),
    /// The cluster has no space of that name.
    #[error("there is no space {0}")]
    NoSpace(SpaceName),
    /// A charter could not be read, or is wrong.
    #[error(transparent)]
    Charter(#[from] oleaph_charter::Error),
    /// A charter given to a client leads it nowhere: its shard keeps
    /// neither the global registry, nor the directory of the spaces that
    /// share shards, nor a space.
    #[error("{}: a client needs a charter with a `space`, `registry`, `steward` or `shared` line", .0.display())]
    Aimless(PathBuf),
    /// Neither a node to ask nor a charter: the client would wait for nobody.
    #[error(
        "neither a node nor a charter was given: a client asks one of them where the shards are"
    )]
    Nowhere,
    /// Only a region meta tells of the BFT space: nothing vouches for
    /// who keeps it.
    #[error("{0} is a byzantine fault tolerant space: name its charter with --charter")]
    Unanchored(SpaceName),
}

/// How a client enters a cluster: who it is, whom it first asks, and whom
/// it believes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    dir: PathBuf,
    peers: Vec<(NodeId, Peer)>,
    charters: Vec<PathBuf>,
}

impl Entry {
    /// Enters as the client whose secret is in `dir`, which is made when
    /// there is none, asking `peers` first where the shards are, and
    /// believing the committees of the charters in the files `charters`:
    /// of BFT spaces, or of the global registry it finds spaces in
    /// by name.
    #[must_use]
    pub fn new(
        dir: impl Into<PathBuf>,
        peers: Vec<(NodeId, Peer)>,
        charters: Vec<PathBuf>,
    ) -> Self {
        Self {
            dir: dir.into(),
            peers,
            charters,
        }
    }

    /// Where the client keeps its secret, and how far it followed the
    /// shards of its charters.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The nodes it asks first where the shards are.
    #[must_use]
    pub fn peers(&self) -> &[(NodeId, Peer)] {
        &self.peers
    }

    /// The charters it starts from.
    #[must_use]
    pub fn charters(&self) -> &[PathBuf] {
        &self.charters
    }

    /// Joins the cluster: the endpoint the client reaches it through,
    /// which must outlive it, and the client, which knows where the shards
    /// are.
    ///
    /// # Errors
    ///
    /// When the secret cannot be read or the endpoint cannot start, a
    /// charter cannot be read, there is neither a charter nor a peer, or no
    /// node tells where the shards are.
    pub async fn join(&self) -> Result<(Endpoint, Client<Quic, Wall>), Error> {
        let (secret, _) = SecretFile::of_node(&self.dir).load_or_create()?;
        let first = self.peers.first().map(|(_, peer)| peer.addr());
        let endpoint = Endpoint::bind(local(first), &secret, BTreeMap::new())?;
        // Writes to a Byzantine fault tolerant shard are signed with the
        // caller key, so that no node can change them or write as this
        // client.
        let caller = Signer::key(secret.signing_key(KeyPurpose::Caller));
        let client = self.speaking_as(&endpoint, caller).await?;
        Ok((endpoint, client))
    }

    /// A client that reaches the cluster through `endpoint`, as
    /// [`Entry::join`] made it, but signs as `caller` what it writes to
    /// Byzantine fault tolerant shards.
    ///
    /// # Errors
    ///
    /// As [`Entry::join`], but for the secret and the endpoint.
    pub async fn speaking_as(
        &self,
        endpoint: &Endpoint,
        caller: Signer,
    ) -> Result<Client<Quic, Wall>, Error> {
        let entry = self.peers.iter().cloned().collect();
        let anchors = Anchors::read(Some(&self.dir), &self.charters, &[])?;
        if anchors.is_empty() && self.peers.is_empty() {
            return Err(Error::Nowhere);
        }
        let transport = endpoint.transport().introduced(&caller);
        let client = client((transport, caller), entry, &anchors)?;
        // A client that starts from a charter needs no node to map the
        // shards.
        if anchors.is_empty() {
            client.learn_patiently().await?;
        } else {
            let _learned = client.learn().await;
        }
        anchors.follow(&client).await?;
        Ok(client)
    }

    /// What asks nodes through `endpoint`, which this client
    /// [joined](Self::join) with, and shows them its caller key: a Byzantine
    /// fault tolerant space knows it by that one.
    ///
    /// # Errors
    ///
    /// When the secret cannot be read.
    pub fn introduced(&self, endpoint: &Endpoint) -> Result<Quic, Error> {
        let (secret, _) = SecretFile::of_node(&self.dir).load_or_create()?;
        let caller = Signer::key(secret.signing_key(KeyPurpose::Caller));
        Ok(endpoint.transport().introduced(&caller))
    }
}

/// A client that reaches the cluster through `transport` and signs as
/// `caller`, asks the nodes `entry` first, and starts from `anchors`.
fn client<R: Reach>(
    (transport, caller): (R, Signer),
    entry: BTreeMap<NodeId, Peer>,
    anchors: &Anchors,
) -> Result<Client<R, Wall>, Error> {
    let client = Client::new(transport, Wall::default(), entry, origin()?);
    Ok(anchors.give(client.signing(caller)))
}

/// The space named `name`, as [`Client::resolve`] finds it.
///
/// # Errors
///
/// When the cluster has no space of that name, or `client` has no
/// charter of a BFT one.
pub async fn resolve(
    client: &Client<impl Reach, impl Time>,
    name: &SpaceName,
) -> Result<SpaceId, Error> {
    match client.resolve(name).await {
        Ok(space) => Ok(space),
        Err(Unresolved::Unanchored) => Err(Error::Unanchored(name.clone())),
        // One that starts from a charter joined without a word from the
        // nodes: what keeps them from talking shows only now.
        Err(Unresolved::Unanswered) => {
            let why = client.barred().await;
            Err(why.unwrap_or(Unheard::Silent).into())
        }
        Err(Unresolved::Unnamed | _) => Err(Error::NoSpace(name.clone())),
    }
}

/// A number no other client of the cluster picks, but by chance, for it to
/// number its transactions from.
///
/// # Errors
///
/// When the system has no randomness.
pub fn origin() -> io::Result<u64> {
    let mut bytes = [0_u8; 8];
    getrandom::fill(&mut bytes).map_err(io::Error::other)?;
    Ok(u64::from_le_bytes(bytes))
}

/// The node `text` names, and where it is, as `--peer` takes it:
/// `<id>=<addr>,<key>`.
#[must_use]
pub fn peer(text: &str) -> Option<(NodeId, Peer)> {
    let (id, rest) = text.split_once('=')?;
    let (addr, key) = rest.split_once(',')?;
    let peer = Peer::new(addr.parse().ok()?, key.parse().ok()?);
    Some((id.parse().ok()?, peer))
}

/// Where a client binds to reach `peer`: any port, on any address of the
/// peer's family.
fn local(peer: Option<SocketAddr>) -> SocketAddr {
    let any = match peer {
        Some(SocketAddr::V6(_)) => Ipv6Addr::UNSPECIFIED.into(),
        Some(SocketAddr::V4(_)) | None => Ipv4Addr::UNSPECIFIED.into(),
    };
    SocketAddr::new(any, 0)
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use oleaph_consensus::NodeId;

    use super::{local, origin, peer};

    #[test]
    fn a_client_binds_in_the_family_of_its_peer() {
        let v6: SocketAddr = "[::1]:7000".parse().unwrap();
        let v4: SocketAddr = "127.0.0.1:7000".parse().unwrap();
        assert_eq!(local(Some(v6)), "[::]:0".parse().unwrap(), "v6");
        assert_eq!(local(Some(v4)), "0.0.0.0:0".parse().unwrap(), "v4");
        assert_eq!(local(None), "0.0.0.0:0".parse().unwrap(), "none");
    }

    #[test]
    fn origins_differ() {
        assert_ne!(origin().unwrap(), origin().unwrap(), "random");
    }

    #[test]
    fn a_peer_reads_as_its_id_address_and_key() {
        let key = oleaph_crypto::NodeSecret::from_seed([1; 32])
            .public_key(oleaph_crypto::KeyPurpose::Transport);
        let (id, at) = peer(&format!("3=127.0.0.1:7001,{key}")).unwrap();
        assert_eq!(id, NodeId::new(3), "id");
        assert_eq!(at.addr().port(), 7001, "address");
        assert_eq!(at.key(), &key, "key");
        for wrong in [
            format!("x=127.0.0.1:7001,{key}"),
            format!("3=nowhere,{key}"),
            "3=127.0.0.1:7001,x".to_owned(),
            "3=127.0.0.1:7001".to_owned(),
            "3".to_owned(),
        ] {
            assert_eq!(peer(&wrong), None, "{wrong}");
        }
    }
}
