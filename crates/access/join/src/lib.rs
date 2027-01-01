//! How a client joins an Oleaph DB cluster.
//!
//! A client is known by its [secret], which it keeps in a directory of
//! its own. It asks the nodes it was told of first where the shards are,
//! and starts from [charters](oleaph_charter) to know whom to believe about a
//! Byzantine fault tolerant space ([`Anchors`]). An [`Entry`] is all
//! three, and [`Entry::join`] makes the [`Client`] of it. Where there are no
//! sockets to open, as in WebAssembly, there is none: a client there starts from
//! [`Anchors`] alone.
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
#[cfg(not(target_arch = "wasm32"))]
mod entry;
mod identity;
pub mod secret;
#[cfg(not(target_arch = "wasm32"))]
mod url;
#[cfg(not(target_arch = "wasm32"))]
mod visit;

use std::io;
use std::path::PathBuf;

use oleaph_client::{Client, Reach, Time, Unheard, Unresolved};
use oleaph_consensus::{NodeId, Peer};
use oleaph_meta::SpaceName;
#[cfg(not(target_arch = "wasm32"))]
use oleaph_net::NetError;
use oleaph_shard::SpaceId;

pub use anchors::Anchors;
#[cfg(not(target_arch = "wasm32"))]
pub use entry::Entry;
pub use identity::Identity;
#[cfg(not(target_arch = "wasm32"))]
pub use url::{BadUrl, ClusterUrl, HostPort, NoHostPort};
#[cfg(not(target_arch = "wasm32"))]
pub use visit::Visit;

/// Why a client did not join a cluster, or found no space in it.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The client's directory could not be read or written.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// The endpoint could not start.
    #[cfg(not(target_arch = "wasm32"))]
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

#[cfg(test)]
mod tests {
    use oleaph_consensus::NodeId;

    use super::{origin, peer};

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
