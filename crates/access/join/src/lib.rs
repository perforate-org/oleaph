//! How a client joins an OleaphDB cluster.
//!
//! A client is known by its [secret], which it keeps in a directory of
//! its own. It asks the nodes it was told of first where the shards are,
//! and starts from [charters](charter) to know whom to believe about a
//! Byzantine fault tolerant namespace ([`Anchors`]). An [`Entry`] is all
//! three, and [`Entry::join`] makes the [`Client`] of it.
//!
//! ```no_run
//! # async fn example() -> Result<(), Box<dyn std::error::Error>> {
//! use oleaph_join::{Entry, peer, resolve};
//!
//! let node = peer("1=127.0.0.1:7001,ed25519:00").ok_or("no such node")?;
//! let entry = Entry::new("client", vec![node], Vec::new());
//! let (_endpoint, client) = entry.join().await?;
//! let _namespace = resolve(&client, &"default".parse()?).await?;
//! # Ok(())
//! # }
//! ```

mod anchors;
pub mod charter;
pub mod secret;

use std::collections::BTreeMap;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};

use oleaph_client::{Client, Reach, Signer, Time, Unresolved};
use oleaph_consensus::{NodeId, Peer};
use oleaph_crypto::KeyPurpose;
use oleaph_meta::NamespaceName;
use oleaph_net::{Endpoint, NetError, Quic, Wall};
use oleaph_shard::NamespaceId;

pub use anchors::Anchors;
use charter::CharterError;

/// Why a client did not join a cluster, or found no namespace in it.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The client's directory, or a charter, could not be read or written.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// The endpoint could not start.
    #[error(transparent)]
    Net(#[from] NetError),
    /// No node told the client where the shards are.
    #[error("no node answered")]
    Unreached,
    /// The cluster has no namespace of that name.
    #[error("there is no namespace {0}")]
    NoNamespace(NamespaceName),
    /// A BFT shard's charter is wrong.
    #[error("{}: {error}", path.display())]
    Charter {
        /// The charter's file.
        path: PathBuf,
        /// What is wrong with it.
        error: CharterError,
    },
    /// A charter given to a client leads it nowhere: its shard keeps
    /// neither the global registry nor a namespace.
    #[error("{}: a client needs a charter with a `namespace` or a `registry` line", .0.display())]
    Aimless(PathBuf),
    /// Only a region meta tells of the BFT namespace: nothing vouches for
    /// who keeps it.
    #[error("{0} is a byzantine fault tolerant namespace: name its charter with --charter")]
    Unanchored(NamespaceName),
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
    /// of BFT namespaces, or of the global registry it finds namespaces in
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
    /// charter cannot be read, or no node tells where the shards are.
    pub async fn join(&self) -> Result<(Endpoint, Client<Quic, Wall>), Error> {
        let (secret, _) = secret::load_or_create(&self.dir)?;
        let first = self.peers.first().map(|(_, peer)| peer.addr());
        let endpoint = Endpoint::bind(local(first), &secret, BTreeMap::new())?;
        let entry = self.peers.iter().cloned().collect();
        // Writes to a Byzantine fault tolerant shard are signed with the
        // caller key, so that no node can change them or write as this
        // client.
        let caller = Signer::key(secret.signing_key(KeyPurpose::Caller));
        let anchors = Anchors::read(&self.dir, &self.charters)?;
        let client = Client::new(endpoint.transport(), Wall::default(), entry, origin()?);
        let client = anchors.give(client.signing(caller));
        // A client that starts from a charter needs no node to map the
        // shards.
        if !client.learn().await && anchors.is_empty() {
            return Err(Error::Unreached);
        }
        anchors.follow(&client).await?;
        Ok((endpoint, client))
    }
}

/// The namespace named `name`, as [`Client::resolve`] finds it.
///
/// # Errors
///
/// When the cluster has no namespace of that name, or `client` has no
/// charter of a BFT one.
pub async fn resolve(
    client: &Client<impl Reach, impl Time>,
    name: &NamespaceName,
) -> Result<NamespaceId, Error> {
    client.resolve(name).await.map_err(|error| match error {
        Unresolved::Unanchored => Error::Unanchored(name.clone()),
        Unresolved::Unanswered => Error::Unreached,
        Unresolved::Unnamed | _ => Error::NoNamespace(name.clone()),
    })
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
    Some((node_id(id)?, peer))
}

/// The node id `text` spells: an integer.
#[must_use]
pub fn node_id(text: &str) -> Option<NodeId> {
    text.parse().ok().map(NodeId::new)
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

    use super::{local, node_id, origin, peer};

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
        assert_eq!(Some(id), node_id("3"), "id");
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
