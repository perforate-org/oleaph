use std::collections::{BTreeSet, VecDeque};
use std::time::Duration;

use futures_util::FutureExt as _;
use oleaph_consensus::NodeId;
use oleaph_crypto::{Algorithm, Delegation, Said, SigningKey, Word};
use oleaph_meta::Assurance;
use oleaph_shard::{Shard, ShardId, SpaceId};
use oleaph_storage::{Deadline, SignInApp, TxnId, Whereabouts};
use parking_lot::Mutex;

use super::{Known, PAUSE, Seeks, TRIES, heard};
use crate::remote::{Call, Hearing, Noted, Reply, Request};
use crate::shards::Shards;

/// The shard that is called, and that holds the app's keys unless told otherwise.
const CALLED: ShardId = ShardId::new(1);

/// Another, which holds them then.
const ELSEWHERE: ShardId = ShardId::new(2);

/// What a call comes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Came {
    Refused,
    Served,
}

const fn is_refused(came: &Came) -> bool {
    matches!(came, Came::Refused)
}

/// Two members of each shard, which answer one after another what they are given to.
#[derive(Debug, Default)]
struct Members {
    replies: Mutex<VecDeque<Reply>>,
    /// Where the app's keys are, by what is known, or nowhere.
    seeks: Mutex<VecDeque<ShardId>>,
    sought: Mutex<Vec<Known>>,
    asked: Mutex<Vec<(NodeId, ShardId)>>,
    pauses: Mutex<Vec<Duration>>,
}

impl Members {
    fn new(
        seeks: impl IntoIterator<Item = ShardId>,
        replies: impl IntoIterator<Item = Reply>,
    ) -> Self {
        Self {
            replies: Mutex::new(replies.into_iter().collect()),
            seeks: Mutex::new(seeks.into_iter().collect()),
            ..Self::default()
        }
    }

    /// What a call comes to that came to `first`, and to each of `next` when it is made
    /// again, and how many of those are left.
    fn hear(
        &self,
        first: Option<Came>,
        next: impl IntoIterator<Item = Came>,
    ) -> (Option<Came>, usize) {
        let next: Mutex<VecDeque<Came>> = Mutex::new(next.into_iter().collect());
        let again = || async { next.lock().pop_front() };
        let refused: fn(&Came) -> bool = is_refused;
        let word = word();
        let came = heard(self, (CALLED, &word), (first, refused), again);
        let came = came.now_or_never().unwrap();
        let left = next.lock().len();
        (came, left)
    }
}

impl Shards for Members {
    fn locate(&self, _space: SpaceId, _key: &[u8]) -> Option<ShardId> {
        None
    }

    fn assurance(&self, _space: SpaceId) -> Option<Assurance> {
        Some(Assurance::Bft)
    }

    async fn refresh(&self) -> Vec<Shard> {
        Vec::new()
    }

    async fn call(&self, _shard: ShardId, _call: Call) -> Option<Reply> {
        None
    }

    fn now(&self) -> Deadline {
        Deadline::from_millis(100)
    }

    async fn pause(&self, length: Duration) {
        self.pauses.lock().push(length);
    }

    fn next_txn(&self) -> TxnId {
        TxnId::new(1)
    }

    fn holders(&self, _shard: ShardId) -> Option<BTreeSet<NodeId>> {
        Some([1, 2].map(NodeId::new).into())
    }

    async fn ask_one(&self, node: NodeId, request: Request) -> Option<Reply> {
        let Request::Shard(shard, Call::Hearing(hearing)) = request else {
            panic!("it asks for something else")
        };
        // The shard of the app is asked what that says, the other is told.
        assert_eq!(matches!(hearing, Hearing::Told(_)), shard == CALLED);
        self.asked.lock().push((node, shard));
        self.replies.lock().pop_front()
    }
}

impl Seeks for Members {
    async fn seek(&self, _place: (SpaceId, &[u8]), known: Known) -> Option<ShardId> {
        self.sought.lock().push(known);
        self.seeks.lock().pop_front()
    }
}

/// The word of an app of the default space.
fn word() -> Word {
    let place = Whereabouts::new(SpaceId::DEFAULT, None);
    let app = SignInApp::new(place, "id".parse().unwrap());
    let key = SigningKey::from_seed(Algorithm::Ed25519, [1; 32]).verifying_key();
    Said::new(Vec::new(), [5; 32], Delegation::new(key, 100)).by(app.bytes().unwrap())
}

const TAKEN: Reply = Reply::Noted(Noted::Taken);

#[test]
fn a_call_that_is_not_refused_stays_what_it_came_to() {
    let members = Members::new([CALLED], [TAKEN]);
    let came = members.hear(Some(Came::Served), [Came::Refused]);
    assert_eq!(came, (Some(Came::Served), 1));
    assert_eq!(members.hear(None, [Came::Served]), (None, 1));
    assert_eq!(*members.sought.lock(), []);
}

#[test]
fn a_refused_call_is_made_again_once_the_shard_was_told() {
    let members = Members::new([CALLED], [TAKEN]);
    let came = members.hear(Some(Came::Refused), [Came::Served, Came::Refused]);
    assert_eq!(came, (Some(Came::Served), 1));
    assert_eq!(members.asked.lock().len(), 1);
    assert_eq!(*members.pauses.lock(), [PAUSE]);
}

#[test]
fn a_call_that_is_refused_whatever_the_shard_hears_is_made_three_times_more() {
    let members = Members::new([CALLED; TRIES], [TAKEN; TRIES]);
    let came = members.hear(Some(Came::Refused), [Came::Refused; TRIES]);
    assert_eq!(came, (Some(Came::Refused), TRIES - 3));
    assert_eq!(*members.pauses.lock(), [PAUSE, PAUSE * 2, PAUSE * 4]);
}

#[test]
fn another_member_is_told_after_one_that_did_not_take_it() {
    let members = Members::new([CALLED; TRIES], [Reply::NoReplica, TAKEN]);
    let came = members.hear(Some(Came::Refused), [Came::Served]);
    assert_eq!(came, (Some(Came::Served), 0));
    let asked = members.asked.lock().clone();
    let [(one, CALLED), (other, CALLED)] = asked[..] else {
        panic!("it told {asked:?}")
    };
    assert_ne!(one, other);

    let silent = Members::new([CALLED; TRIES + 1], []);
    let came = silent.hear(Some(Came::Refused), [Came::Served]);
    assert_eq!(came, (Some(Came::Refused), 1));
    assert_eq!(silent.asked.lock().len(), TRIES);
}

#[test]
fn an_app_whose_keys_moved_is_found_afresh() {
    let moved = Reply::Misrouted(Shard::whole(SpaceId::DEFAULT, ELSEWHERE));
    let members = Members::new([ELSEWHERE, CALLED], [moved, TAKEN]);
    let came = members.hear(Some(Came::Refused), [Came::Served]);
    assert_eq!(came, (Some(Came::Served), 0));
    assert_eq!(*members.sought.lock(), [Known::Well, Known::Wrong]);
    let asked: Vec<_> = members.asked.lock().iter().map(|(_, at)| *at).collect();
    assert_eq!(asked, [ELSEWHERE, CALLED]);
}

#[test]
fn a_word_of_no_app_that_is_found_is_told_to_no_one() {
    let members = Members::new([], [TAKEN]);
    let came = members.hear(Some(Came::Refused), [Came::Served]);
    assert_eq!(came, (Some(Came::Refused), 1));
    assert_eq!(*members.sought.lock(), [Known::Well]);
    assert_eq!(*members.asked.lock(), []);
}
