use std::time::Duration;

use oleaph_consensus::NodeId;
use oleaph_crypto::{Algorithm, SigningKey};
use oleaph_storage::{Command, Outcome, Version, WriteBatch};

use super::{Client, Node, Nodes, Stopped, Time as _, agreed, committee, ledger, ready, write};
use crate::client::carry::Carries;
use crate::client::tenant::Lodges;
use crate::remote::{Call, Reply, Request};
use crate::shards::Shards as _;
use crate::signed::easing::SHORT;

fn signing(nodes: &[(u8, Node)]) -> Client<Nodes, Stopped> {
    let key = SigningKey::from_seed(Algorithm::MlDsa65, [9; 32]);
    committee(nodes).signing(crate::Signer::key(key))
}

/// The members that `client` handed a signed write, in order.
fn handed(client: &Client<Nodes, Stopped>) -> Vec<u64> {
    client
        .reach
        .asked
        .lock()
        .iter()
        .filter(|(_, request)| matches!(request, Request::Shard(_, Call::Submit(_))))
        .map(|(id, _)| id.get())
        .collect()
}

#[test]
fn a_signed_write_settles_once_f_plus_one_agree() {
    let committed = Outcome::Committed(Version::new(5));
    let client = signing(&[
        (1, Node::Settles(committed.clone())),
        (2, Node::Settles(committed.clone())),
        (3, Node::Settles(committed.clone())),
        (4, Node::Settles(committed.clone())),
    ]);
    assert_eq!(
        agreed(&client, write()),
        Some(Reply::Applied(committed)),
        "applied"
    );
    assert_eq!(
        client.reach.calls(),
        [1, 2, 1],
        "handed to one and watched by the other, then watched by the one"
    );
    let asked = client.reach.asked.lock().clone();
    let submits: Vec<&Vec<u8>> = asked
        .iter()
        .filter_map(|(_, request)| {
            if let Request::Shard(_, Call::Submit(order)) = request {
                Some(order)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(submits.len(), 1, "one hands it in");
    let Ok(oleaph_bft::Order::Command(signed)) = oleaph_bft::Order::decode(submits[0]) else {
        panic!("not a signed ingress");
    };
    let keys = oleaph_crypto::Trust::keys_only();
    let whom = client.target(ledger().id()).unwrap();
    assert!(
        signed
            .verify(&whom, oleaph_bft::Time::new(0), &keys)
            .is_ok(),
        "signed for the shard written"
    );
}

#[test]
fn a_client_in_a_node_signs_what_it_writes_to_the_shards_that_node_does_not_keep() {
    let settled = |at| Node::Settles(Outcome::Committed(Version::new(at)));
    let members = [
        // It makes up what became of the write.
        (1, settled(9)),
        (2, settled(5)),
        (3, settled(5)),
        (4, settled(5)),
    ];
    let beside = |me| {
        let key = SigningKey::from_seed(Algorithm::MlDsa65, [9; 32]);
        committee(&members)
            .beside(NodeId::new(me))
            .signing_abroad(crate::Signer::key(key))
    };
    let abroad = beside(5);
    // The write has its time, as on a clock that moves.
    *abroad.time.longest.lock() = Some(Duration::from_secs(1));
    assert_eq!(
        agreed(&abroad, write()),
        Some(Reply::Applied(Outcome::Committed(Version::new(5)))),
        "as f + 1 agree"
    );
    assert_eq!(handed(&abroad), [1], "signed");
    let home = beside(1);
    let _reply = agreed(&home, write());
    assert!(handed(&home).is_empty(), "the node writes it");
    assert_eq!(home.reach.calls(), [1], "that node alone");
}

#[test]
fn only_a_client_that_signs_all_it_writes_carries_an_import_in_its_name() {
    let signer = || crate::Signer::key(SigningKey::from_seed(Algorithm::MlDsa65, [9; 32]));
    let names = |client: &Client<Nodes, Stopped>| {
        let carries = Carries::signer(client).map(crate::Signer::sender);
        assert_eq!(carries, Lodges::writer(client), "opens spaces as the same");
        carries
    };
    let client = || committee(&[]);
    assert_eq!(names(&client()), None, "signs nothing");
    assert_eq!(names(&client().signing_abroad(signer())), None, "its node");
    assert_eq!(names(&client().signing(signer())), Some(signer().sender()));
}

#[test]
fn writes_take_turns_at_the_members_that_carry_them() {
    let committed = Outcome::Committed(Version::new(5));
    let client = signing(&[
        (1, Node::Settles(committed.clone())),
        (2, Node::Settles(committed.clone())),
        (3, Node::Settles(committed.clone())),
        (4, Node::Settles(committed)),
    ]);
    for _ in 0..4 {
        assert!(agreed(&client, write()).is_some(), "applied");
    }
    assert_eq!(
        handed(&client),
        [1, 2, 3, 4],
        "each write goes to one member, the next in turn"
    );
}

#[test]
fn no_write_waits_to_learn_whether_a_member_that_went_away_is_back() {
    let committed = Outcome::Committed(Version::new(5));
    let up = |id| (id, Node::Settles(committed.clone()));
    let client = signing(&[(1, Node::Hangs), up(2), up(3), up(4)]);
    client.absent.missed(NodeId::new(1), client.time.now());
    // A write that waits for the member's answer waits for good.
    *client.time.longest.lock() = Some(crate::signed::STATUS_PAUSE);
    for _ in 0..8 {
        client.time.move_on(Duration::from_secs(3));
        assert!(agreed(&client, write()).is_some(), "applied");
    }
    let hung = client.reach.calls();
    let hung = hung.iter().filter(|id| **id == 1).count();
    assert_eq!(hung, 8, "asked beside each");
    client
        .reach
        .behaviour
        .lock()
        .extend([(NodeId::new(1), up(1).1)]);
    client.time.move_on(Duration::from_secs(1));
    assert!(agreed(&client, write()).is_some(), "applied");
    assert!(
        !client.absent.away(NodeId::new(1), client.time.now()),
        "back once it answers"
    );
}

#[test]
fn a_write_that_takes_long_goes_to_one_member_more_and_the_silent_one_is_passed_over() {
    // They say so once it settled, the one handed the write too.
    let settled = Reply::Status(crate::Status::Applied(Outcome::Committed(Version::new(5))));
    let up = |id| (id, Node::says(settled.clone()));
    let client = signing(&[up(1), up(2), up(3), up(4)]);
    client.time.move_on(Duration::from_secs(3));
    assert!(agreed(&client, write()).is_some(), "how long one takes");
    // What it waits for the member's answer, it waits for good.
    *client.time.longest.lock() = Some(crate::signed::STATUS_PAUSE);
    let stopped = [(NodeId::new(2), Node::Hangs)];
    client.reach.behaviour.lock().extend(stopped);
    client.reach.asked.lock().clear();
    for _ in 0..5 {
        assert!(agreed(&client, write()).is_some(), "applied");
        client.time.move_on(Duration::from_millis(20));
    }
    assert_eq!(
        handed(&client),
        [2, 4, 4, 1, 3, 4],
        "to another beside it, and then to it no more"
    );
}

#[test]
fn a_write_handed_to_a_member_that_is_away_goes_to_one_more_for_nothing() {
    let settled = Reply::Status(crate::Status::Applied(Outcome::Committed(Version::new(5))));
    let up = |id| (id, Node::says(settled.clone()));
    // How often it may hand a write on after one that the second is silent on.
    let left = |away: &[u64]| {
        let client = signing(&[up(1), up(2), up(3), up(4)]);
        client.time.move_on(Duration::from_secs(3));
        assert!(agreed(&client, write()).is_some(), "how long one takes");
        *client.time.longest.lock() = Some(crate::signed::STATUS_PAUSE);
        let stopped = [(NodeId::new(2), Node::Hangs)];
        client.reach.behaviour.lock().extend(stopped);
        for id in away {
            client.absent.passed_by(NodeId::new(*id), client.time.now());
        }
        client.time.move_on(Duration::from_millis(20));
        client.reach.asked.lock().clear();
        assert!(agreed(&client, write()).is_some(), "applied");
        assert_eq!(handed(&client), [2, 4], "to another beside it");
        std::iter::from_fn(|| client.hands.spend(client.time.now()).then_some(())).count()
    };
    let present = left(&[]);
    // Where all are away, one of them is handed it all the same.
    assert_eq!(left(&[1, 2, 3, 4]), present + 1, "as if it was down");
}

#[test]
fn members_that_differ_on_a_write_leave_it_to_the_next() {
    let applied = |version| {
        let outcome = Outcome::Committed(Version::new(version));
        Reply::Status(crate::Status::Applied(outcome))
    };
    let honest = |id| (id, Node::says(applied(5)));
    let client = signing(&[honest(1), (2, Node::says(applied(9))), honest(3), honest(4)]);
    let agree = Some(Reply::Applied(Outcome::Committed(Version::new(5))));
    assert_eq!(agreed(&client, write()), agree, "the liar watches");
    assert_eq!(client.reach.calls(), [1, 2, 3]);
    client.reach.asked.lock().clear();
    assert_eq!(agreed(&client, write()), agree, "the liar carries it");
    assert_eq!(client.reach.calls(), [2, 3, 4]);
    client.reach.asked.lock().clear();
    assert_eq!(agreed(&client, write()), agree, "it is not asked");
    assert_eq!(client.reach.calls(), [3, 4], "nor another");
}

//= docs/bft.md#read-and-write
//# When a member stops, the writes it held go to another
#[test]
fn a_member_that_answers_nothing_for_a_while_is_handed_writes_only_now_and_then() {
    let committed = Outcome::Committed(Version::new(5));
    let client = signing(&[
        (1, Node::Down),
        (2, Node::Settles(committed.clone())),
        (3, Node::Settles(committed.clone())),
        (4, Node::Settles(committed)),
    ]);
    for _ in 0..4 {
        assert!(agreed(&client, write()).is_some(), "applied");
    }
    assert_eq!(handed(&client), [1, 3, 2, 3, 4], "replaced on its turn");
    client.time.move_on(Duration::from_secs(3));
    client.reach.asked.lock().clear();
    for _ in 0..8 {
        assert!(agreed(&client, write()).is_some(), "applied");
    }
    assert_eq!(handed(&client), [3, 4, 2, 3, 4, 2, 3, 4], "passed over");
    let probes = |of: &Client<Nodes, Stopped>| {
        let asked = of.reach.asked.lock();
        asked
            .iter()
            .filter(|(id, _)| *id == NodeId::new(1))
            .map(|(_, request)| matches!(request, Request::Shard(_, Call::Status { .. })))
            .collect::<Vec<_>>()
    };
    assert_eq!(probes(&client), [true], "asked once whether it is back");
    client.time.move_on(Duration::from_secs(1));
    assert!(agreed(&client, write()).is_some(), "applied");
    assert_eq!(probes(&client), [true, true], "and once a second");
}

#[test]
fn writes_that_come_together_are_signed_together() {
    let client = signing(&[
        (1, Node::Applies),
        (2, Node::Applies),
        (3, Node::Applies),
        (4, Node::Applies),
    ]);
    let writes = (0..3).map(|_| client.call(ledger().id(), write()));
    let told = ready(futures_util::future::join_all(writes)).unwrap();
    let applied = |at| Some(Reply::Applied(Outcome::Committed(Version::new(at))));
    assert_eq!(
        told,
        [applied(10), applied(11), applied(12)],
        "each its own"
    );
    let asked = client.reach.asked.lock().clone();
    let orders: Vec<oleaph_bft::Order> = asked
        .iter()
        .filter_map(|(_, request)| match request {
            Request::Shard(_, Call::Submit(order)) => oleaph_bft::Order::decode(order).ok(),
            Request::Map | Request::Shard(..) | Request::Judge(_) | Request::Share(..) => None,
        })
        .collect();
    // The members watching here never learn of what another member took,
    // so the batch goes to one more once a watch ends unsettled.
    assert_eq!(orders.len(), 2, "one member, then the next, take one batch");
    assert_eq!(orders[0], orders[1], "the same batch");
    let oleaph_bft::Order::Batch(batch) = &orders[0] else {
        panic!("a batch: {orders:?}");
    };
    let keys = oleaph_crypto::Trust::keys_only();
    let whom = client.target(ledger().id()).unwrap();
    assert_eq!(
        batch
            .clone()
            .verified(&whom, oleaph_bft::Time::new(0), &keys)
            .map(|ingresses| ingresses.len()),
        Ok(3),
        "signed together for the shard"
    );
    // More than a batch holds go in two.
    let most = oleaph_bft::SignedBatch::MAX;
    let many = (0..most + 2).map(|_| client.call(ledger().id(), write()));
    let all = ready(futures_util::future::join_all(many)).unwrap();
    assert!(all.iter().all(Option::is_some), "all applied: {all:?}");
    assert_eq!(all.last(), Some(&applied(11)), "the second of two");
    // Those that do not fit in a batch together go in more.
    let long = || {
        let value = vec![0; oleaph_bft::SignedBatch::ROOM];
        Call::Propose(Command::Kv(WriteBatch::new().put("k", value)))
    };
    let longs = (0..3).map(|_| client.call(ledger().id(), long()));
    let each = ready(futures_util::future::join_all(longs)).unwrap();
    assert_eq!(each, [applied(10), applied(10), applied(10)], "each alone");
    // One alone goes as a command.
    let alone = ready(client.call(ledger().id(), write())).flatten();
    assert_eq!(alone, applied(10), "applied");
}

#[test]
fn statuses_that_do_not_match_the_batch_are_asked_after() {
    let client = signing(&[
        (1, Node::Short),
        (2, Node::Short),
        (3, Node::Short),
        (4, Node::Short),
    ]);
    let writes = (0..3).map(|_| client.call(ledger().id(), write()));
    let told = ready(futures_util::future::join_all(writes)).unwrap();
    let asked = Some(Reply::Applied(Outcome::Committed(Version::new(20))));
    assert_eq!(
        told,
        [asked.clone(), asked.clone(), asked],
        "each asked after"
    );
}

//= docs/bft.md#read-and-write
//# hands it to `f + 1` members, so that no single one can change it or make up
//# the answer
#[test]
fn a_member_cannot_lie_about_a_write() {
    let committed = Outcome::Committed(Version::new(5));
    let forged = Reply::Status(crate::Status::Applied(Outcome::Committed(Version::new(9))));
    let client = signing(&[
        (1, Node::says(forged)),
        (2, Node::Settles(committed.clone())),
        (3, Node::Settles(committed.clone())),
        (4, Node::Down),
    ]);
    assert_eq!(
        agreed(&client, write()),
        Some(Reply::Applied(committed)),
        "outvoted"
    );
}

#[test]
fn a_write_the_committee_refuses_is_told_as_it_is() {
    let failed = Reply::Failed("no".to_owned());
    let client = signing(&[
        (1, Node::says(failed.clone())),
        (2, Node::says(failed.clone())),
        (3, Node::says(failed.clone())),
        (4, Node::Down),
    ]);
    assert_eq!(agreed(&client, write()), Some(failed), "failed");
}

#[test]
fn a_registry_that_is_asked_to_record_a_change_is_told_to_have_once_it_commits() {
    let entered = |node: Node| {
        let client = signing(&[1, 2, 3, 4].map(|id| (id, node.clone())));
        let anchor = client.anchor(ledger().id()).unwrap();
        let entered = client.enter(ledger().id(), anchor.vouchers(), b"change".to_vec());
        (ready(entered), client.reach.calls().len())
    };
    let committed = Outcome::Committed(Version::new(5));
    assert_eq!(entered(Node::Settles(committed)).0, Some(true));
    let refused = Reply::Failed("no".to_owned());
    let (recorded, asked) = entered(Node::says(refused));
    assert_eq!(recorded, Some(false), "refused");
    assert!(asked > 0, "it was asked");
}

#[test]
fn a_write_that_stays_pending_gives_up() {
    let pending = Node::says(Reply::Status(crate::Status::Pending));
    let client = signing(&[
        (1, pending.clone()),
        (2, pending.clone()),
        (3, pending.clone()),
        (4, pending),
    ]);
    assert_eq!(agreed(&client, write()), None, "never settled");
    assert_eq!(
        u128::from(*client.time.pauses.lock()),
        crate::signed::STATUS_POLLS + u128::from(SHORT),
        "a pause after each watch that ended at once"
    );
}

#[test]
fn a_client_in_a_node_waits_no_longer_for_a_write_it_signs_than_for_another() {
    let pending = Node::says(Reply::Status(crate::Status::Pending));
    let members = [1, 2, 3, 4].map(|id| (id, pending.clone()));
    let key = SigningKey::from_seed(Algorithm::MlDsa65, [9; 32]);
    let client = committee(&members)
        .beside(NodeId::new(5))
        .signing_abroad(crate::Signer::key(key));
    assert_eq!(agreed(&client, write()), None, "never settled");
    assert_eq!(client.time.paused(), 0, "not until its ingress expired");
}

#[test]
fn a_write_members_are_slow_to_settle_is_handed_to_no_more_of_them() {
    let committed = Outcome::Committed(Version::new(5));
    let client = signing(&[
        (1, Node::Busy(committed.clone())),
        (2, Node::Busy(committed.clone())),
        (3, Node::Busy(committed.clone())),
        (4, Node::Busy(committed.clone())),
    ]);
    assert_eq!(
        agreed(&client, write()),
        Some(Reply::Applied(committed)),
        "watched until applied"
    );
    let handed = client
        .reach
        .asked
        .lock()
        .iter()
        .filter(|(_, request)| matches!(request, Request::Shard(_, Call::Submit(_))))
        .count();
    assert_eq!(handed, 1, "one carries it, and no one else");
}

#[test]
fn a_write_that_does_not_settle_goes_to_one_more_member_after_ever_longer() {
    let client = signing(&[
        (1, Node::Stalls),
        (2, Node::Applies),
        (3, Node::Applies),
        (4, Node::Applies),
    ]);
    let applied = agreed(&client, write());
    assert!(
        matches!(applied, Some(Reply::Applied(_))),
        "applied once two members it went to settle it: {applied:?}"
    );
    assert_eq!(handed(&client), [1, 2, 3], "one more member at a time");
    assert_eq!(
        *client.time.pauses.lock(),
        u32::from(SHORT) + 4,
        "a pause each round, after the short ones, until the second member more"
    );
}

#[test]
fn a_write_handed_in_unanswered_is_asked_after() {
    let committed = Outcome::Committed(Version::new(5));
    let client = signing(&[
        (1, Node::Mute(committed.clone())),
        (2, Node::Mute(committed.clone())),
        (3, Node::Mute(committed.clone())),
        (4, Node::Mute(committed.clone())),
    ]);
    assert_eq!(
        agreed(&client, write()),
        Some(Reply::Applied(committed)),
        "applied"
    );
    assert_eq!(
        *client.time.pauses.lock(),
        0,
        "watched at once, and told before any pause"
    );
    let watched = client.reach.asked.lock().iter().any(|(_, request)| {
        matches!(
            request,
            Request::Shard(_, Call::Watch { within, .. }) if *within == crate::signed::WATCH
        )
    });
    assert!(watched, "watched, not asked");
}

#[test]
fn a_write_a_member_holds_no_replica_for_goes_to_the_next_at_once() {
    let client = signing(&[
        (1, Node::says(Reply::NoReplica)),
        (2, Node::Applies),
        (3, Node::Applies),
        (4, Node::Applies),
    ]);
    let applied = agreed(&client, write());
    assert!(matches!(applied, Some(Reply::Applied(_))), "{applied:?}");
    assert_eq!(
        handed(&client),
        [1, 3, 2],
        "the next at once, one more later"
    );
    assert_eq!(
        *client.time.pauses.lock(),
        u32::from(SHORT) + 2,
        "no longer than had the first one held a replica"
    );
}

#[test]
fn a_client_whose_writes_do_not_settle_hands_them_on_only_as_its_budget_lets_it() {
    let client = signing(&[
        (1, Node::Stalls),
        (2, Node::Applies),
        (3, Node::Applies),
        (4, Node::Applies),
    ]);
    // A client whose writes have long not settled spent its budget.
    while client.hands.spend(client.time.now()) {}
    let unsettled = agreed(&client, write());
    assert_eq!(unsettled, None, "no member more takes it: {unsettled:?}");
    let handed = client
        .reach
        .asked
        .lock()
        .iter()
        .filter(|(_, request)| matches!(request, Request::Shard(_, Call::Submit(_))))
        .count();
    assert_eq!(handed, 1, "the one it went to first");
    // Writes that settle earn it hands again.
    for _ in 0..10 {
        client.hands.earn();
    }
    let applied = agreed(&client, write());
    assert!(matches!(applied, Some(Reply::Applied(_))), "{applied:?}");
}

#[test]
fn a_write_handed_in_while_the_whole_committee_is_down_settles_once_it_is_back() {
    let client = signing(&[1, 2, 3, 4].map(|id| (id, Node::Boots(20))));
    // The writes before it spent the budget while the members were down.
    while client.hands.spend(client.time.now()) {}
    let applied = agreed(&client, write());
    let committed = Outcome::Committed(Version::new(5));
    assert_eq!(applied, Some(Reply::Applied(committed)), "not given up");
    assert!(
        *client.time.pauses.lock() < 50,
        "soon after they are back, long before it expires: {} rounds",
        *client.time.pauses.lock()
    );
}
