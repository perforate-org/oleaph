//! A simulated network between replicas: messages are delayed, lost,
//! duplicated, or stopped by partitions, all decided by one seeded
//! [`Rng`].
//!
//! A duplicate is the same bytes delivered once more, later than any
//! message sent with it: a retransmission or a stale packet that a
//! protocol must not take for a new request.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use oleaph_codec::DecodeError;
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_raft::{
    Connection, Failure, Inbox, Message, NodeId, Peer, Refusal, Response, Transport,
};
use openraft_rt_sim::SimRuntime;
use parking_lot::Mutex;

use crate::Sim;
use crate::rng::Rng;

/// How unreliable the network is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Faults {
    /// Shortest one-way delay.
    pub min_delay: Duration,
    /// Longest one-way delay.
    pub max_delay: Duration,
    /// Messages lost per thousand, each way.
    pub loss_per_mille: u64,
    /// Requests delivered a second time per thousand, between one and
    /// eight longest delays after the first; the second reply is lost.
    pub duplicate_per_mille: u64,
    /// The one-way delay between a client and every node, each way of
    /// each call: none by default, as if the client ran beside the nodes.
    pub client_delay: Duration,
}

impl Default for Faults {
    fn default() -> Self {
        Self {
            min_delay: Duration::from_millis(1),
            max_delay: Duration::from_millis(20),
            loss_per_mille: 20,
            duplicate_per_mille: 10,
            client_delay: Duration::ZERO,
        }
    }
}

/// The network every replica of a simulated cluster talks through. Clones
/// share it.
#[derive(Debug, Clone)]
pub struct Network {
    shared: Arc<Mutex<Shared>>,
}

#[derive(Debug)]
struct Shared {
    rng: Rng,
    /// Draws duplicates apart from `rng`, so that turning them off or on
    /// leaves every other fault of a seed as it was.
    echo_rng: Rng,
    faults: Faults,
    /// The replicas that are up, by id.
    inboxes: BTreeMap<NodeId, Inbox<Sim, Endpoint>>,
    /// Links that are cut, from sender to receiver.
    cut: BTreeSet<(NodeId, NodeId)>,
    /// The first message that did not decode: a bug, never a fault.
    garbled: Option<Garbled>,
    /// How many snapshot chunks were kept before the last of their
    /// snapshot: how many transfers took more than one request.
    chunks_kept: u64,
    /// How many duplicates reached their target.
    echoes: u64,
}

/// A message that did not decode on the other side of a [`Wire`]. The
/// simulator never damages messages, so this is an encoding bug, and the
/// cluster stops making progress instead of retrying for minutes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a message from {from} to {to} did not decode: {error}")]
pub struct Garbled {
    from: NodeId,
    to: NodeId,
    error: DecodeError,
}

/// What happens to one message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fate {
    Lost,
    Delivered(Duration),
}

/// Whether a message [`Network::ferry`] carried got there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Passage {
    Arrived,
    Lost,
}

impl Network {
    /// A network whose faults are drawn from `seed`.
    #[must_use]
    pub fn new(seed: u64, faults: Faults) -> Self {
        Self {
            shared: Arc::new(Mutex::new(Shared {
                rng: Rng::new(seed),
                echo_rng: Rng::new(seed ^ ECHO_SEED),
                faults,
                inboxes: BTreeMap::new(),
                cut: BTreeSet::new(),
                garbled: None,
                chunks_kept: 0,
                echoes: 0,
            })),
        }
    }

    /// Makes the network as unreliable as `faults` says from now on.
    pub fn set_faults(&self, faults: Faults) {
        self.shared.lock().faults = faults;
    }

    /// Carries a client's call to a node, or the node's answer back:
    /// waits out [`Faults::client_delay`].
    pub(crate) async fn hop(&self) {
        let delay = self.shared.lock().faults.client_delay;
        if !delay.is_zero() {
            SimRuntime::sleep(delay).await;
        }
    }

    /// Connects a replica that is up.
    pub fn connect(&self, id: NodeId, inbox: Inbox<Sim, Endpoint>) {
        drop(self.shared.lock().inboxes.insert(id, inbox));
    }

    /// Disconnects a replica that went down.
    pub fn disconnect(&self, id: NodeId) {
        drop(self.shared.lock().inboxes.remove(&id));
    }

    /// Cuts `node` off from every other replica.
    pub fn isolate(&self, node: NodeId, others: impl IntoIterator<Item = NodeId>) {
        let mut shared = self.shared.lock();
        for other in others {
            let _: bool = shared.cut.insert((node, other));
            let _: bool = shared.cut.insert((other, node));
        }
    }

    /// Restores every link.
    pub fn heal(&self) {
        self.shared.lock().cut.clear();
    }

    /// The first message that did not decode, if one did not.
    #[must_use]
    pub fn garbled(&self) -> Option<Garbled> {
        self.shared.lock().garbled
    }

    /// How many snapshot chunks receivers kept before the last of their
    /// snapshot.
    #[must_use]
    pub fn chunks_kept(&self) -> u64 {
        self.shared.lock().chunks_kept
    }

    /// How many duplicates reached their target: a test that relies on
    /// them checks that some did.
    #[must_use]
    pub fn echoes(&self) -> u64 {
        self.shared.lock().echoes
    }

    /// Maybe delivers a message from `from` to `to` once more: draws
    /// whether it is duplicated, and if so runs `deliver` later than any
    /// message sent with it, unless the link is cut by then.
    pub(crate) fn echo<F, Fut>(&self, from: NodeId, to: NodeId, deliver: F)
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let lag = {
            let mut shared = self.shared.lock();
            let faults = shared.faults;
            if !shared.echo_rng.chance(faults.duplicate_per_mille) {
                return;
            }
            let longest = nanos(faults.max_delay);
            shared
                .echo_rng
                .between(longest, longest.saturating_mul(ECHO_LAG))
        };
        let network = self.clone();
        drop(SimRuntime::spawn(async move {
            SimRuntime::sleep(Duration::from_nanos(lag)).await;
            if network.is_cut(from, to) {
                return;
            }
            {
                let mut shared = network.shared.lock();
                shared.echoes = shared.echoes.saturating_add(1);
            }
            deliver().await;
        }));
    }

    /// Counts `response` if it keeps a snapshot chunk, and passes it on.
    fn note(&self, response: Response) -> Response {
        if matches!(response, Response::Received) {
            let mut shared = self.shared.lock();
            shared.chunks_kept = shared.chunks_kept.saturating_add(1);
        }
        response
    }

    fn garble(&self, from: NodeId, to: NodeId, error: DecodeError) {
        let mut shared = self.shared.lock();
        let _: &mut Garbled = shared.garbled.get_or_insert(Garbled { from, to, error });
    }

    /// The fate of the next message, either way.
    fn fate(&self) -> Fate {
        let mut shared = self.shared.lock();
        let faults = shared.faults;
        let delay = shared
            .rng
            .between(nanos(faults.min_delay), nanos(faults.max_delay));
        if shared.rng.chance(faults.loss_per_mille) {
            Fate::Lost
        } else {
            Fate::Delivered(Duration::from_nanos(delay))
        }
    }

    /// Whether the link from `from` to `to` is cut.
    pub(crate) fn is_cut(&self, from: NodeId, to: NodeId) -> bool {
        self.shared.lock().cut.contains(&(from, to))
    }

    /// Carries one message from `from` to `to`, one way: waits out its
    /// delay, and tells whether it arrived, neither lost nor cut off.
    pub(crate) async fn ferry(&self, from: NodeId, to: NodeId) -> Passage {
        let Fate::Delivered(delay) = self.fate() else {
            return Passage::Lost;
        };
        SimRuntime::sleep(delay).await;
        if self.is_cut(from, to) {
            Passage::Lost
        } else {
            Passage::Arrived
        }
    }

    /// The inbox of `to` when `from` can reach it now.
    fn reachable(&self, from: NodeId, to: NodeId) -> Option<Inbox<Sim, Endpoint>> {
        if self.is_cut(from, to) {
            return None;
        }
        self.shared.lock().inboxes.get(&to).cloned()
    }

    /// Carries one message from `from` to `to` and back: waits out the
    /// delay, checks the link and the target, runs `deliver`, waits out
    /// the delay of the reply and checks the link back.
    async fn carry<T, F, Fut>(&self, from: NodeId, to: NodeId, deliver: F) -> Result<T, Failure>
    where
        F: FnOnce(Inbox<Sim, Endpoint>) -> Fut,
        Fut: Future<Output = T>,
    {
        let Fate::Delivered(delay) = self.fate() else {
            return Err(lost("message lost"));
        };
        SimRuntime::sleep(delay).await;
        let inbox = self
            .reachable(from, to)
            .ok_or_else(|| lost("target is down or cut off"))?;
        let reply = deliver(inbox).await;
        let Fate::Delivered(back) = self.fate() else {
            return Err(lost("reply lost"));
        };
        SimRuntime::sleep(back).await;
        if self.is_cut(to, from) {
            return Err(lost("reply cut off"));
        }
        Ok(reply)
    }
}

/// One replica's end of the network: it opens a [`Wire`] to each peer.
#[derive(Debug, Clone)]
pub struct Endpoint {
    from: NodeId,
    network: Network,
}

impl Endpoint {
    /// The end of `from` on `network`.
    #[must_use]
    pub const fn new(from: NodeId, network: Network) -> Self {
        Self { from, network }
    }
}

/// The wire from one replica to another. Messages cross it encoded, as
/// they cross a real network.
#[derive(Debug, Clone)]
pub struct Wire {
    from: NodeId,
    to: NodeId,
    network: Network,
}

impl Transport for Endpoint {
    type Connection = Wire;

    fn connect(&self, target: NodeId, _peer: &Peer) -> Wire {
        Wire {
            from: self.from,
            to: target,
            network: self.network.clone(),
        }
    }
}

impl Connection for Wire {
    async fn call(&mut self, message: Message, deadline: Duration) -> Result<Response, Failure> {
        let bytes = message.encode().map_err(Failure::Unreachable)?;
        let (from, to, network) = (self.from, self.to, self.network.clone());
        let (again, echoed) = (bytes.clone(), network.clone());
        self.network.echo(from, to, move || async move {
            let (Some(inbox), Ok(decoded)) = (echoed.reachable(from, to), Message::decode(&again))
            else {
                return;
            };
            let _lost: Response = inbox.handle(decoded);
        });
        let carried = self.network.carry(from, to, |inbox| async move {
            let response = match Message::decode(&bytes) {
                Ok(decoded) => network.note(inbox.handle(decoded)),
                Err(error) => {
                    network.garble(from, to, error);
                    Response::Refused(Refusal::Malformed)
                }
            };
            response.encode()
        });
        let reply = SimRuntime::timeout(deadline, carried)
            .await
            .map_err(|_| Failure::Timeout)??;
        Response::decode(&reply).map_err(|error| {
            self.network.garble(to, from, error);
            Failure::Unreachable(io::Error::other(error))
        })
    }
}

/// How many longest delays a duplicate may come after its first copy.
const ECHO_LAG: u64 = 8;

/// Mixed into a seed for the duplicates' own draws.
const ECHO_SEED: u64 = 0x6563_686f_6563_686f;

fn nanos(duration: Duration) -> u64 {
    u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX)
}

fn lost(why: &str) -> Failure {
    Failure::Unreachable(io::Error::other(why.to_owned()))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use oleaph_raft::NodeId;
    use oleaph_raft::rt::AsyncRuntime as _;
    use openraft_rt_sim::SimRuntime;

    use super::{ECHO_LAG, Faults, Network};

    #[test]
    fn a_few_messages_arrive_twice() {
        let faults = Faults::default();
        let network = Network::new(1, faults);
        let [one, two] = [1, 2].map(NodeId::new);
        SimRuntime::with_seed(1).block_on(async {
            (0..10_000).for_each(|_| network.echo(one, two, || async {}));
            let lag = faults
                .max_delay
                .saturating_mul(u32::try_from(ECHO_LAG).unwrap());
            SimRuntime::sleep(lag.saturating_add(Duration::from_secs(1))).await;
        });
        // Ten in a thousand, give or take.
        let echoes = network.echoes();
        assert!((50..200).contains(&echoes), "{echoes} echoes");
    }

    #[test]
    fn healing_restores_every_cut_link() {
        let network = Network::new(1, Faults::default());
        let [one, two, three] = [1, 2, 3].map(NodeId::new);
        network.isolate(one, [two, three]);
        assert!(network.is_cut(one, two), "out");
        assert!(network.is_cut(three, one), "in");
        assert!(!network.is_cut(two, three), "others");
        network.heal();
        for (from, to) in [(one, two), (two, one), (one, three), (three, one)] {
            assert!(!network.is_cut(from, to), "{from} to {to}");
        }
    }
}
