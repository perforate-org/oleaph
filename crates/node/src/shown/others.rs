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
pub struct Others {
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
    /// How far its clock was ahead of this node's then, in milliseconds:
    /// less than none, if it was behind.
    #[serde(skip)]
    ahead: i64,
}

/// What came of asking a node last.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Reached {
    Unasked,
    /// It answered, and its clock was so many milliseconds ahead of this
    /// node's: less than none, if it was behind.
    Answering(i64),
    Silent,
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
    /// This, after the node gave `answer` at `at`, or none, to what it was
    /// `asked`.
    fn after(self, answer: Option<Steered>, (asked, at): (Deadline, Deadline)) -> Self {
        let Some(answer) = answer else {
            return Self {
                standing: Standing::Silent,
                ..self
            };
        };
        let fare: Option<Fare> = match answer {
            Steered::Seen(told) => serde_json::from_slice(&told).ok(),
            Steered::Leading(_) | Steered::Led | Steered::Halved | Steered::Failed(_) | _ => None,
        };
        Self {
            standing: Standing::Answering,
            last: Some(at.millis()),
            ahead: fare
                .as_ref()
                .and_then(Fare::now)
                .map_or(0, |told| ahead(told, (asked.millis(), at.millis()))),
            fare,
        }
    }
}

/// How far a clock that `told` a moment between two of this node's, when it was
/// `asked` and `heard`, is ahead of this node's for certain, in milliseconds.
fn ahead(told: u64, (asked, heard): (u64, u64)) -> i64 {
    let past = i64::try_from(told.saturating_sub(heard)).unwrap_or(i64::MAX);
    let short = i64::try_from(asked.saturating_sub(told)).unwrap_or(i64::MAX);
    past.saturating_sub(short)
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
    #[must_use]
    pub fn start(witness: Arc<Witness>, quic: Quic) -> Self {
        let heard = Heeded::default();
        let mut task = JoinSet::new();
        let _started = task.spawn(ask(Arc::clone(&witness), quic, Arc::clone(&heard)));
        Self {
            witness,
            heard,
            _task: task,
        }
    }

    /// What came of asking each of them last.
    pub(super) fn reached(&self) -> BTreeMap<NodeId, Reached> {
        let reached = |(id, heard): (&NodeId, &Heard)| {
            let reached = match heard.standing {
                Standing::Unasked => Reached::Unasked,
                Standing::Answering => Reached::Answering(heard.ahead),
                Standing::Silent => Reached::Silent,
            };
            (*id, reached)
        };
        self.heard.lock().iter().map(reached).collect()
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
                let asked = now();
                let looked = quic.steer(*id, peer, &Steer::Look);
                let looked = tokio::time::timeout(PATIENCE, looked).await;
                hear(heard, *id, (looked.ok().and_then(Result::ok), asked));
            }
        });
        let _asked = join_all(asked).await;
        heard.lock().retain(|id, _| known.contains_key(id));
    }
}

/// Keeps in `heard` what came of asking the node `id`: its answer, if it gave
/// one, and when it was asked.
fn hear(heard: &Heeded, id: NodeId, (answer, asked): (Option<Steered>, Deadline)) {
    let mut heard = heard.lock();
    let before = heard.remove(&id).unwrap_or_default();
    let _none = heard.insert(id, before.after(answer, (asked, now())));
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use oleaph_consensus::NodeId;
    use oleaph_crypto::NodeSecret;
    use oleaph_net::{Endpoint, Replicas, Steered, Store};
    use oleaph_raft::{Member, Settings};
    use oleaph_storage::Deadline;
    use serde_json::json;
    use tokio::task::JoinSet;

    use super::{Heard, Heeded, Other, Others, Reached, ahead, hear};
    use crate::args::upkeep::Reserve;
    use crate::chores::balance::fare::Witness;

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
            "version": "0.0.1", "started": 7, "now": AT.millis() + 9, "room": { "free": 1, "total": 2 }, "reserve": 20, "shards": [],
        });
        let seen = Steered::Seen(fare.to_string().into_bytes());
        let answering = unasked.after(Some(seen), (AT, AT));
        let expected = json!({
            "id": "2", "addr": addr, "standing": "answering", "last": AT.millis(), "fare": fare,
        });
        assert_eq!(told(&answering), expected);
        assert_eq!(answering.ahead, 9);
        let silent = told(&answering.clone().after(None, (AT, AT)));
        assert_eq!(silent["standing"], "silent");
        assert_eq!(silent["last"], AT.millis());
        assert_eq!(silent["fare"], fare, "as it was last");
        // One of another cluster answers, and says no more.
        let barred = answering.after(Some(Steered::Failed("no".to_owned())), (AT, AT));
        let barred = told(&barred);
        assert_eq!(barred["standing"], "answering");
        assert_eq!(barred["fare"], json!(null));
    }

    #[tokio::test]
    async fn each_that_was_asked_is_told_of_by_what_came_of_it() {
        let member = Member::new(NodeId::new(1), NodeSecret::from_seed([1; 32]));
        let loopback = "127.0.0.1:0".parse().unwrap();
        let endpoint = Endpoint::bind(loopback, member.secret(), BTreeMap::new()).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let located = member.at(endpoint.local_addr().unwrap());
        let quic = endpoint.transport();
        let store = Store::open(located, dir.path(), Settings::default(), quic).unwrap();
        let me = (NodeId::new(1), dir.path(), Reserve::DEFAULT);
        let others = Others {
            witness: Witness::new(me, store.inbox(), Replicas::default()).into(),
            heard: Heeded::default(),
            _task: JoinSet::new(),
        };
        assert!(others.reached().is_empty());
        let [answers, silent, unasked] = [2, 3, 4].map(NodeId::new);
        let barred = Steered::Failed("no".to_owned());
        hear(&others.heard, answers, (Some(barred), AT));
        hear(&others.heard, silent, (None, AT));
        let _none = others.heard.lock().insert(unasked, Heard::default());
        let expected = [
            (answers, Reached::Answering(0)),
            (silent, Reached::Silent),
            (unasked, Reached::Unasked),
        ];
        assert_eq!(others.reached(), expected.into());
    }

    #[test]
    fn a_clock_is_ahead_only_as_far_as_the_way_there_and_back_cannot_tell() {
        let around = (1_000, 1_200);
        for (told, expected) in [(1_000, 0), (1_100, 0), (1_200, 0), (1_203, 3), (995, -5)] {
            assert_eq!(ahead(told, around), expected, "{told}");
        }
    }
}
