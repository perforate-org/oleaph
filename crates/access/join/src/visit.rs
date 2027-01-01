//! How a program joins a cluster that a URL names.

use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use oleaph_client::{Client, Reach, Signer, Unheard};
use oleaph_consensus::{NodeId, Peer};
use oleaph_crypto::{KeyPurpose, NodeSecret, Principal, VerifyingKey};
use oleaph_net::{Endpoint, Quic, Wall};
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout};

use crate::secret::{SecretFile, SecretText};
use crate::{Anchors, ClusterUrl, Error, client, local};

/// How long it asks again while no node answers: one that just started does
/// not at once.
const PATIENCE: Duration = Duration::from_secs(5);

/// How long until it asks again.
const PAUSE: Duration = Duration::from_millis(250);

/// Until a client learns the numbers of the nodes, the one it asks goes by
/// this, which no node of a cluster has.
const UNNUMBERED: NodeId = NodeId::new(u64::MAX);

/// Who a client is: where its secret is kept.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum Identity {
    /// In a directory of its own, made when there is none. It also keeps there
    /// how far it followed the committees of its charters.
    Dir(PathBuf),
    /// Nowhere here: whoever runs the client gives it.
    Text(SecretText),
}

impl Identity {
    /// The public key a node lets it in by.
    ///
    /// # Errors
    ///
    /// When the secret can be neither read nor made.
    pub fn key(&self) -> io::Result<VerifyingKey> {
        Ok(self.secret()?.public_key(KeyPurpose::Transport))
    }

    fn secret(&self) -> io::Result<NodeSecret> {
        match self {
            Self::Dir(dir) => Ok(SecretFile::of_node(dir).load_or_create()?.0),
            Self::Text(text) => Ok(text.secret()),
        }
    }

    fn dir(&self) -> Option<&Path> {
        match self {
            Self::Dir(dir) => Some(dir),
            Self::Text(_) => None,
        }
    }
}

/// How a program enters a cluster: who it is, where the cluster is, and whom
/// it believes.
#[derive(Debug, Clone)]
pub struct Visit {
    identity: Identity,
    url: Option<ClusterUrl>,
    charters: Vec<PathBuf>,
}

impl Visit {
    /// Enters the cluster at `url` as `identity`, believing the committees of
    /// the charters in the files `charters`. A charter says where its members
    /// are, so with one there may be no URL.
    #[must_use]
    pub const fn new(identity: Identity, url: Option<ClusterUrl>, charters: Vec<PathBuf>) -> Self {
        Self {
            identity,
            url,
            charters,
        }
    }

    /// Joins the cluster: the endpoint the client reaches it through, which
    /// must outlive it, and the client, which knows where the shards are.
    ///
    /// # Errors
    ///
    /// When the secret or a charter cannot be read, the endpoint cannot start,
    /// no host of the URL has an address, or no node tells where the shards
    /// are.
    pub async fn join(&self) -> Result<(Endpoint, Client<Quic, Wall>), Error> {
        self.join_through(|quic| quic).await
    }

    /// Joins as [`Self::join`] does, with a client that asks nodes through what
    /// `through` makes of the endpoint's transport.
    ///
    /// # Errors
    ///
    /// As [`Self::join`].
    pub async fn join_through<R: Reach>(
        &self,
        through: impl Fn(Quic) -> R + Send + Sync,
    ) -> Result<(Endpoint, Client<R, Wall>), Error> {
        let secret = self.identity.secret()?;
        let anchors = Anchors::read(self.identity.dir(), &self.charters, &[])?;
        let sites = match self.sites().await {
            Err(_) if !anchors.is_empty() => Vec::new(),
            sites => sites?,
        };
        if sites.is_empty() && anchors.is_empty() {
            return Err(Error::Nowhere);
        }
        let first = sites.first().map(|(_, addr)| *addr);
        let endpoint = Endpoint::bind(local(first), &secret, [].into())?;
        let caller = Signer::key(secret.signing_key(KeyPurpose::Caller));
        let transport = endpoint.transport().introduced(&caller);
        let entering = |entry: Option<Peer>| {
            let entry = entry.map(|peer| (UNNUMBERED, peer)).into_iter().collect();
            client(
                (through(transport.clone()), caller.clone()),
                entry,
                &anchors,
            )
        };
        let met = Met {
            transport: &transport,
            sites: &sites,
        };
        let client = if anchors.is_empty() {
            met.patiently(entering).await?
        } else {
            // One that starts from a charter needs no node to map the shards.
            match met.once(entering).await {
                Err(Error::Unreached(_)) => entering(None)?,
                client => client?,
            }
        };
        anchors.follow(&client).await?;
        Ok((endpoint, client))
    }

    /// Where the nodes of the URL are, all by the family of addresses that the
    /// first is at: a client binds to one. A host without an address is passed
    /// over if another has one.
    async fn sites(&self) -> io::Result<Vec<(Principal, SocketAddr)>> {
        let mut sites: Vec<(Principal, SocketAddr)> = Vec::new();
        let mut unknown = None;
        for node in self.url.iter().flat_map(ClusterUrl::nodes) {
            match node.addresses().await {
                Ok(found) => sites.extend(found.into_iter().map(|addr| (node.principal(), addr))),
                Err(error) => unknown = unknown.or(Some(error)),
            }
        }
        let Some((_, first)) = sites.first().copied() else {
            return unknown.map_or(Ok(sites), Err);
        };
        sites.retain(|(_, addr)| addr.is_ipv4() == first.is_ipv4());
        Ok(sites)
    }
}

/// The nodes a client may meet first.
struct Met<'a> {
    transport: &'a Quic,
    sites: &'a [(Principal, SocketAddr)],
}

impl Met<'_> {
    /// A client, `entering` by the first node that tells where the shards are,
    /// asking them all again for a while when none answers.
    async fn patiently<R: Reach>(
        &self,
        entering: impl Fn(Option<Peer>) -> Result<Client<R, Wall>, Error> + Sync,
    ) -> Result<Client<R, Wall>, Error> {
        let asking = async {
            loop {
                match self.once(&entering).await {
                    Err(Error::Unreached(Unheard::Silent)) => sleep(PAUSE).await,
                    met => return met,
                }
            }
        };
        let met = timeout(PATIENCE, asking).await;
        met.unwrap_or_else(|_| Err(Unheard::Silent.into()))
    }

    /// Asks all at once, and enters by the first that answers.
    async fn once<R: Reach>(
        &self,
        entering: impl Fn(Option<Peer>) -> Result<Client<R, Wall>, Error> + Sync,
    ) -> Result<Client<R, Wall>, Error> {
        let mut asked = self.asked();
        let mut unheard = Unheard::Silent;
        while let Some(shown) = asked.join_next().await {
            let (addr, shown) = shown.map_err(io::Error::other)?;
            let missed = match shown {
                Ok(peer) => {
                    let client = entering(Some(peer))?;
                    match client.try_learn().await {
                        Ok(()) => return Ok(client),
                        Err(missed) => missed,
                    }
                }
                Err(error) => Unheard::telling(addr, &error),
            };
            if unheard == Unheard::Silent {
                unheard = missed;
            }
        }
        Err(unheard.into())
    }

    /// Who is at each site, as each says so.
    fn asked(&self) -> JoinSet<(SocketAddr, io::Result<Peer>)> {
        let seeking = |(principal, addr): &(Principal, SocketAddr)| {
            let (transport, principal, addr) = (self.transport.clone(), *principal, *addr);
            async move { (addr, transport.seek(addr, principal).await) }
        };
        self.sites.iter().map(seeking).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::{Identity, SecretText};

    #[test]
    fn only_a_client_with_a_directory_remembers_what_it_followed() {
        let dir = std::path::PathBuf::from("client");
        assert_eq!(Identity::Dir(dir.clone()).dir(), Some(&*dir));
        assert_eq!(Identity::Text(SecretText::draw().unwrap()).dir(), None);
    }
}
