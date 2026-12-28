//! How the other nodes fare, which this one asks each again and again.
//!
//! A node that does not answer is told apart from one that was never asked,
//! and what it said last is kept with when it did: that is what an operator
//! has to go by once a node is down.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::join_all;
use oleaph_consensus::NodeId;
use oleaph_net::{Quic, Steer, Steered};
use oleaph_storage::Deadline;
use parking_lot::Mutex;
use serde::Serialize;
use tokio::task::JoinSet;

use crate::chores::balance::fare::{Fare, Witness, now};

/// How often the others are asked.
const EVERY: Duration = Duration::from_secs(10);

/// How long one may take to answer.
const PATIENCE: Duration = Duration::from_secs(3);

/// The other nodes of the shards that this node holds replicas of. It asks
/// them until this is dropped.
#[derive(Debug)]
pub(super) struct Others {
    witness: Arc<Witness>,
    heard: Heeded,
    /// The one that asks.
    _task: JoinSet<()>,
}

/// What came of asking each node.
type Heeded = Arc<Mutex<BTreeMap<NodeId, Heard>>>;

/// What came of asking a node.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
struct Heard {
    standing: Standing,
    /// When it answered last.
    last: Option<u64>,
    /// How it said it fares then: nothing, if it says so to its own cluster
    /// only and this node is of another.
    fare: Option<Fare>,
}

/// Whether a node answers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Standing {
    /// It was not asked yet.
    #[default]
    Unasked,
    Answering,
    /// It did not answer in time when it was asked last.
    Silent,
}

impl Heard {
    /// This, after the node gave `answer` at `at`, or none.
    fn after(self, answer: Option<Steered>, at: Deadline) -> Self {
        let Some(answer) = answer else {
            return Self {
                standing: Standing::Silent,
                ..self
            };
        };
        let fare = match answer {
            Steered::Seen(told) => serde_json::from_slice(&told).ok(),
            Steered::Leading(_) | Steered::Led | Steered::Halved | Steered::Failed(_) | _ => None,
        };
        Self {
            standing: Standing::Answering,
            last: Some(at.millis()),
            fare,
        }
    }
}

/// Another node, as the console tells of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct Other {
    id: String,
    addr: String,
    #[serde(flatten)]
    heard: Heard,
}

impl Others {
    /// Asks those that `witness` knows, through `quic`.
    pub(super) fn start(witness: Arc<Witness>, quic: Quic) -> Self {
        let heard = Heeded::default();
        let mut task = JoinSet::new();
        let _started = task.spawn(ask(Arc::clone(&witness), quic, Arc::clone(&heard)));
        Self {
            witness,
            heard,
            _task: task,
        }
    }

    /// Each of them, and what came of asking it.
    pub(super) fn all(&self) -> Vec<Other> {
        let heard = self.heard.lock();
        let known = self.witness.others().into_iter();
        known
            .map(|(id, peer)| Other {
                id: id.get().to_string(),
                addr: peer.addr().to_string(),
                heard: heard.get(&id).cloned().unwrap_or_default(),
            })
            .collect()
    }
}

/// Asks the nodes `witness` knows for good, and keeps what comes of it in
/// `heard`.
async fn ask(witness: Arc<Witness>, quic: Quic, heard: Heeded) {
    let mut rounds = tokio::time::interval(EVERY);
    loop {
        let _now = rounds.tick().await;
        let known = witness.others();
        let asked = known.iter().map(|(id, peer)| {
            let (quic, heard) = (&quic, &heard);
            async move {
                let looked = quic.steer(*id, peer, &Steer::Look);
                let looked = tokio::time::timeout(PATIENCE, looked).await;
                hear(heard, *id, looked.ok().and_then(Result::ok));
            }
        });
        let _asked = join_all(asked).await;
        heard.lock().retain(|id, _| known.contains_key(id));
    }
}

/// Keeps in `heard` what came of asking the node `id`.
fn hear(heard: &Heeded, id: NodeId, answer: Option<Steered>) {
    let mut heard = heard.lock();
    let before = heard.remove(&id).unwrap_or_default();
    let _none = heard.insert(id, before.after(answer, now()));
}

#[cfg(test)]
mod tests {
    use oleaph_net::Steered;
    use oleaph_storage::Deadline;
    use serde_json::json;

    use super::{Heard, Other};

    const AT: Deadline = Deadline::from_millis(1_798_000_000_000);

    //= docs/browser.md#what-it-shows
    //# is shown as "No response", with what it said last and when
    #[test]
    fn what_a_node_said_last_is_kept_once_it_is_silent() {
        let told = |heard: &Heard| {
            serde_json::to_value(Other {
                id: "2".to_owned(),
                addr: "10.0.0.2:7000".to_owned(),
                heard: heard.clone(),
            })
            .unwrap()
        };
        let unasked = Heard::default();
        let addr = "10.0.0.2:7000";
        assert_eq!(
            told(&unasked),
            json!({ "id": "2", "addr": addr, "standing": "unasked", "last": null, "fare": null })
        );
        let fare = json!({
            "version": "0.0.1", "started": 7, "room": { "free": 1, "total": 2 }, "reserve": 20, "shards": [],
        });
        let seen = Steered::Seen(fare.to_string().into_bytes());
        let answering = unasked.after(Some(seen), AT);
        let expected = json!({
            "id": "2", "addr": addr, "standing": "answering", "last": AT.millis(), "fare": fare,
        });
        assert_eq!(told(&answering), expected);
        let silent = told(&answering.clone().after(None, AT));
        assert_eq!(silent["standing"], "silent");
        assert_eq!(silent["last"], AT.millis());
        assert_eq!(silent["fare"], fare, "as it was last");
        // One of another cluster answers, and says no more.
        let barred = answering.after(Some(Steered::Failed("no".to_owned())), AT);
        let barred = told(&barred);
        assert_eq!(barred["standing"], "answering");
        assert_eq!(barred["fare"], json!(null));
    }
}
