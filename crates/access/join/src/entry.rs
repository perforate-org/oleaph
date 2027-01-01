//! How a program joins a cluster by the nodes that it was told of.

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};

use oleaph_client::{Client, Reach, Signer};
use oleaph_consensus::{NodeId, Peer};
use oleaph_crypto::KeyPurpose;
use oleaph_net::{Endpoint, Quic, Wall};

use crate::secret::SecretFile;
use crate::{Anchors, Error, origin};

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
pub(crate) fn client<R: Reach>(
    (transport, caller): (R, Signer),
    entry: BTreeMap<NodeId, Peer>,
    anchors: &Anchors,
) -> Result<Client<R, Wall>, Error> {
    let client = Client::new(transport, Wall::default(), entry, origin()?);
    Ok(anchors.give(client.signing(caller)))
}

/// Where a client binds to reach `peer`: any port, on any address of the
/// peer's family.
pub(crate) fn local(peer: Option<SocketAddr>) -> SocketAddr {
    let any = match peer {
        Some(SocketAddr::V6(_)) => Ipv6Addr::UNSPECIFIED.into(),
        Some(SocketAddr::V4(_)) | None => Ipv4Addr::UNSPECIFIED.into(),
    };
    SocketAddr::new(any, 0)
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use super::local;

    #[test]
    fn a_client_binds_in_the_family_of_its_peer() {
        let v6: SocketAddr = "[::1]:7000".parse().unwrap();
        let v4: SocketAddr = "127.0.0.1:7000".parse().unwrap();
        assert_eq!(local(Some(v6)), "[::]:0".parse().unwrap(), "v6");
        assert_eq!(local(Some(v4)), "0.0.0.0:0".parse().unwrap(), "v4");
        assert_eq!(local(None), "0.0.0.0:0".parse().unwrap(), "none");
    }
}
