//! A node that is a search engine of its own: one machine, its indexes
//! and their documents over HTTP, and nothing of a cluster to say.

use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;

use oleaph_raft::{NodeId, Waiting};
use oleaph_shard::Ceiling;

use super::{Callers, Ceilings, Heat, Settings, Start, UsageError, addr, model, read};

/// Where it answers unless told.
const LISTEN: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(Ipv4Addr::LOCALHOST), 7700);

/// The one node of its cluster.
const ALONE: NodeId = NodeId::new(1);

/// What `oleaph search` runs: a node that founds a cluster of its own, unless
/// its directory holds one, and that no other node reaches.
pub(super) fn search(mut args: impl Iterator<Item = String>) -> Result<Settings, UsageError> {
    let (mut dir, mut listen) = (None, LISTEN);
    let (mut embedder, mut reranker) = (None, None);
    while let Some(arg) = args.next() {
        let mut value = |option: &'static str| args.next().ok_or(UsageError::Missing(option));
        match arg.as_str() {
            "--dir" => dir = Some(PathBuf::from(value("--dir")?)),
            "--listen" => listen = read("--listen", &value("--listen")?, addr)?,
            "--embedder" => embedder = Some(read("--embedder", &value("--embedder")?, model)?),
            "--reranker" => reranker = Some(read("--reranker", &value("--reranker")?, model)?),
            _ => return Err(UsageError::Option(arg)),
        }
    }
    if !listen.ip().is_loopback() {
        return Err(UsageError::Exposed(listen));
    }
    Ok(Settings {
        id: ALONE,
        dir: dir.ok_or(UsageError::Missing("--dir"))?,
        listen: SocketAddr::new(LISTEN.ip(), 0),
        peers: Vec::new(),
        callers: Callers::default(),
        charters: Vec::new(),
        trusted: Vec::new(),
        // Shards score what they find each by its own statistics, and no
        // other node would lead one, so an index stays on one.
        ceilings: Ceilings::new(Ceiling::PAGED, Ceiling::PAGED).heated(Heat::NEVER),
        metrics: None,
        redis: None,
        http: None,
        postgres: None,
        s3: None,
        keeper: None,
        embedder,
        reranker,
        judge: None,
        waiting: Waiting::Asleep,
        archive: None,
        start: Start::Found,
        searches: Some(listen),
    })
}
