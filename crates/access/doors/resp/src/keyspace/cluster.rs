//! The gateways of a cluster as Redis Cluster clients see them: each node
//! that serves Redis clients is a node of a Redis Cluster, and the slots
//! of each shard belong to the node that leads it.
//!
//! A gateway sends a client that names a key whose shard another gateway
//! leads there with `MOVED`, so that the client talks to the leader
//! itself and nothing is forwarded. Slots whose shard has no known leader
//! with a gateway are the gateway's own: it forwards their commands, as
//! it does outside a cluster.

use std::collections::BTreeMap;
use std::fmt;
use std::net::SocketAddr;
use std::sync::Arc;

use oleaph_storage::group::{Slot, Slots};
use parking_lot::RwLock;

use crate::command::Asked;
use crate::refusal::Refusal;
use crate::reply::Reply;

/// How far a node's cluster bus port lies past its client port, as in
/// Redis: the bus is not served, but clients read it.
const BUS_OFFSET: u32 = 10_000;

/// Where clients reach a gateway: its address, and the name that they are to
/// use instead if it has one, as its certificate may be of that alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    addr: SocketAddr,
    host: Option<String>,
}

impl From<SocketAddr> for Endpoint {
    fn from(addr: SocketAddr) -> Self {
        Self { addr, host: None }
    }
}

impl fmt::Display for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.host {
            Some(host) => write!(f, "{host}:{}", self.addr.port()),
            None => self.addr.fmt(f),
        }
    }
}

impl Endpoint {
    /// `addr`, which clients are to reach by the name `host`.
    #[must_use]
    pub const fn named(addr: SocketAddr, host: String) -> Self {
        Self {
            addr,
            host: Some(host),
        }
    }

    /// Its host, as clients are to reach it.
    fn host(&self) -> String {
        let ip = || self.addr.ip().to_string();
        self.host.clone().unwrap_or_else(ip)
    }
}

/// The gateways of a cluster, as one of them, `me`, last saw them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cluster {
    me: u64,
    /// Where each gateway serves Redis clients, by its node's id.
    gateways: BTreeMap<u64, Endpoint>,
    /// The slots of each shard and the node that leads it, by first slot.
    owners: BTreeMap<Slot, (Slot, u64)>,
}

impl Cluster {
    /// The cluster as node `me`, which serves Redis clients `at` there,
    /// sees it before it learns of any other gateway or shard: every slot
    /// is its own.
    #[must_use]
    pub fn new(me: u64, at: impl Into<Endpoint>) -> Self {
        Self {
            me,
            gateways: BTreeMap::from([(me, at.into())]),
            owners: BTreeMap::new(),
        }
    }

    /// The cluster, with node `node` serving Redis clients `at` there.
    #[must_use]
    pub fn gateway(mut self, node: u64, at: impl Into<Endpoint>) -> Self {
        let _before = self.gateways.insert(node, at.into());
        self
    }

    /// The cluster, with `slots` led by `node`. Their gateway's own slots
    /// when `node` serves no Redis clients.
    #[must_use]
    pub fn led(mut self, slots: Slots, node: u64) -> Self {
        let node = if self.gateways.contains_key(&node) {
            node
        } else {
            self.me
        };
        let _before = self.owners.insert(slots.first(), (slots.last(), node));
        self
    }

    /// Where a client should send a command on `slot`: `None` when this
    /// gateway takes it.
    pub(crate) fn moved(&self, slot: Slot) -> Option<Refusal> {
        let owner = self.owner(slot);
        if owner == self.me {
            return None;
        }
        let at = self.gateways.get(&owner)?.clone();
        Some(Refusal::Moved { slot, at })
    }

    /// The node `slot` belongs to.
    fn owner(&self, slot: Slot) -> u64 {
        self.owners
            .range(..=slot)
            .next_back()
            .filter(|(_, (last, _))| slot <= *last)
            .map_or(self.me, |(_, (_, node))| *node)
    }

    /// Every slot, in runs that one node owns each, in slot order.
    fn runs(&self) -> Vec<(Slot, Slot, u64)> {
        let mut runs = Vec::new();
        let mut next = Some(Slot::FIRST);
        for (&first, &(last, node)) in &self.owners {
            let Some(from) = next else { break };
            if let Some(gap) = before(first).filter(|_| from < first) {
                runs.push((from, gap, self.me));
            }
            if last >= from {
                runs.push((from.max(first), last, node));
                next = after(last);
            }
        }
        if let Some(from) = next {
            runs.push((from, Slot::LAST, self.me));
        }
        joined(runs)
    }

    /// What `CLUSTER asked` answers.
    pub(crate) fn answer(&self, asked: &Asked) -> Reply {
        match asked {
            Asked::Slots => self.slots(),
            Asked::Shards => self.shards(),
            Asked::Nodes => Reply::Bulk(self.nodes().into_bytes()),
            Asked::Info => Reply::text(&self.info()),
            Asked::MyId => Reply::text(&id(self.me)),
            Asked::KeySlot(name) => Reply::Integer(Slot::of(name).get().into()),
        }
    }

    /// `CLUSTER SLOTS`: each run of slots, and the gateway that owns it.
    fn slots(&self) -> Reply {
        let runs = self.runs().into_iter().filter_map(|(first, last, node)| {
            let at = self.gateways.get(&node)?;
            let mut gateway = vec![
                Reply::text(&at.host()),
                Reply::Integer(at.addr.port().into()),
                Reply::text(&id(node)),
            ];
            if at.host.is_some() {
                let ip = Reply::text(&at.addr.ip().to_string());
                gateway.push(Reply::Array(vec![Reply::text("ip"), ip]));
            }
            Some(Reply::Array(vec![
                Reply::Integer(first.get().into()),
                Reply::Integer(last.get().into()),
                Reply::Array(gateway),
            ]))
        });
        Reply::Array(runs.collect())
    }

    /// `CLUSTER SHARDS`: each gateway as a shard of its own, with the
    /// slots it owns.
    fn shards(&self) -> Reply {
        let runs = self.runs();
        let shards = self.gateways.iter().map(|(&node, at)| {
            let slots = runs
                .iter()
                .filter(|(_, _, owner)| *owner == node)
                .flat_map(|(first, last, _)| [first, last])
                .map(|slot| Reply::Integer(slot.get().into()));
            let mut member = vec![
                (Reply::text("id"), Reply::text(&id(node))),
                (Reply::text("port"), Reply::Integer(at.addr.port().into())),
                (Reply::text("ip"), Reply::text(&at.addr.ip().to_string())),
                (Reply::text("endpoint"), Reply::text(&at.host())),
                (Reply::text("role"), Reply::text("master")),
                (Reply::text("replication-offset"), Reply::Integer(0)),
                (Reply::text("health"), Reply::text("online")),
            ];
            if let Some(host) = &at.host {
                member.push((Reply::text("hostname"), Reply::text(host)));
            }
            Reply::Map(vec![
                (Reply::text("slots"), Reply::Array(slots.collect())),
                (Reply::text("nodes"), Reply::Array(vec![Reply::Map(member)])),
            ])
        });
        Reply::Array(shards.collect())
    }

    /// `CLUSTER NODES`: a line for each gateway, as Redis writes it.
    fn nodes(&self) -> String {
        let runs = self.runs();
        let mut lines = String::new();
        for (&node, Endpoint { addr, host }) in &self.gateways {
            let flags = if node == self.me {
                "myself,master"
            } else {
                "master"
            };
            let bus = u32::from(addr.port()).saturating_add(BUS_OFFSET);
            let named = host.iter().map(|host| format!(",{host}"));
            let named: String = named.collect();
            let mut line = format!(
                "{} {}:{}@{bus}{named} {flags} - 0 0 1 connected",
                id(node),
                addr.ip(),
                addr.port()
            );
            for (first, last, _) in runs.iter().filter(|(_, _, owner)| *owner == node) {
                line.push(' ');
                line.push_str(&shown(*first, *last));
            }
            line.push('\n');
            lines.push_str(&line);
        }
        lines
    }

    /// `CLUSTER INFO`.
    fn info(&self) -> String {
        let runs = self.runs();
        let size = self
            .gateways
            .keys()
            .filter(|node| runs.iter().any(|(_, _, owner)| owner == *node))
            .count();
        let slots = Slot::COUNT;
        format!(
            "cluster_enabled:1\r\ncluster_state:ok\r\ncluster_slots_assigned:{slots}\r\n\
             cluster_slots_ok:{slots}\r\ncluster_slots_pfail:0\r\ncluster_slots_fail:0\r\n\
             cluster_known_nodes:{}\r\ncluster_size:{size}\r\ncluster_current_epoch:1\r\n\
             cluster_my_epoch:1\r\n",
            self.gateways.len()
        )
    }
}

/// The id Redis Cluster clients know node `node` by: forty hexadecimal
/// digits, as Redis gives its nodes.
fn id(node: u64) -> String {
    format!("{node:040x}")
}

/// `runs`, with each run that follows one of the same node's joined to
/// it.
fn joined(runs: Vec<(Slot, Slot, u64)>) -> Vec<(Slot, Slot, u64)> {
    let mut joined: Vec<(Slot, Slot, u64)> = Vec::with_capacity(runs.len());
    for (first, last, node) in runs {
        match joined.last_mut() {
            Some((_, end, owner)) if (*owner, after(*end)) == (node, Some(first)) => *end = last,
            _ => joined.push((first, last, node)),
        }
    }
    joined
}

/// The run of slots `first` to `last`, as `CLUSTER NODES` writes it.
fn shown(first: Slot, last: Slot) -> String {
    if first == last {
        first.to_string()
    } else {
        format!("{first}-{last}")
    }
}

/// The slot after `slot`, if any.
fn after(slot: Slot) -> Option<Slot> {
    Slot::new(slot.get().checked_add(1)?)
}

/// The slot before `slot`, if any.
fn before(slot: Slot) -> Option<Slot> {
    Slot::new(slot.get().checked_sub(1)?)
}

/// The cluster as a gateway sees it now, which it learns anew as
/// leaders and shards change.
#[derive(Debug)]
pub struct Topology {
    now: RwLock<Arc<Cluster>>,
}

impl Topology {
    /// The cluster as `first` shows it, until [`Topology::set`].
    #[must_use]
    pub fn new(first: Cluster) -> Self {
        Self {
            now: RwLock::new(Arc::new(first)),
        }
    }

    /// The cluster as `cluster` shows it, from now on.
    pub fn set(&self, cluster: Cluster) {
        *self.now.write() = Arc::new(cluster);
    }

    /// The cluster as last set.
    #[must_use]
    pub fn get(&self) -> Arc<Cluster> {
        Arc::clone(&self.now.read())
    }
}

#[cfg(test)]
mod tests;
