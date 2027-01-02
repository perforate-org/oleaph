//! What a replica does with the messages the apps of its shard and of others
//! send one another, and with what they say of whoever signs in.

use std::collections::BTreeSet;
use std::future::Future;
use std::task::{Context, Poll};

use futures_util::task::noop_waker_ref;
use oleaph_consensus::Error;
use oleaph_crypto::{Delegation, Said, Word};
use oleaph_shard::{Shard, ShardId, ShardState, SpaceId};
use oleaph_storage::{
    Call, Command, Deadline, Given, KvState, OutcallId, SignInApp, Version, Whereabouts, WriteBatch,
};

use super::super::{Cluster, EXPIRY};
use crate::committee::Weight;
use crate::dag::Hears as _;
use crate::fixture::{caller, ingress, kept, vouchers};
use crate::order::{Order, SignedBatch, SignedIngress};
use crate::replica::fixture::{
    apply, controlling, install, proving, seated, shop, side, signed_for, vouched,
};
use crate::replica::{
    Carried, Claim, Due, Handler, Keys, Ledger, Letter, Setting, Settled, Turn, leaf,
};

/// Where the other shard starts: past what the app notes.
const HALF: &[u8] = b"app/shop/t";

/// The call that has the app send a message as `arg` says, which declares
/// `prefixes`.
fn tell(prefixes: &[&str], arg: &str) -> Command {
    let prefixes = prefixes.iter().map(|prefix| prefix.as_bytes().to_vec());
    let args = vec![arg.as_bytes().to_vec()];
    Command::Call(Call::app(
        shop(),
        b"tell".to_vec(),
        prefixes.collect(),
        args,
    ))
}

/// The replicas of the shard before [`HALF`], whose app sent a message as
/// each of `args` says.
fn sending(args: &[&str]) -> Cluster {
    let half = |_| {
        let state = ShardState::new(side(HALF, 1), KvState::default());
        Ledger::new(state).on(controlling(proving()))
    };
    let tells = args.iter().map(|arg| tell(&["count", "said"], arg));
    running((half, &side(HALF, 1)), tells)
}

/// The replicas of `shard`, which ran `commands` on its `ledger` once they had
/// the app.
fn running(
    (ledger, shard): (fn(Ledger) -> Ledger, &Shard),
    commands: impl Iterator<Item = Command>,
) -> Cluster {
    let cluster = Cluster::shaped((ledger, |config| config));
    for (nonce, command) in (1..).zip(std::iter::once(install()).chain(commands)) {
        let bytes = command.encode().unwrap().payload().to_vec();
        let signed = SignedIngress::sign(&caller(), &kept(shard), ingress(EXPIRY, nonce, bytes));
        let ran = cluster.finish(cluster.replica(1).offer(signed)).unwrap();
        assert!(matches!(ran, Settled::Applied(_)), "{ran:?}");
        cluster.carry();
    }
    for _ in 0..4 {
        cluster.beat();
    }
    cluster
}

/// The other shard, with the app installed, which believes the committee of
/// the first.
fn other() -> Ledger {
    let there = ShardState::new(side(HALF, 2), KvState::default());
    let sender = Setting::Peer(ShardId::new(1), SpaceId::DEFAULT, vouchers());
    let mut there = Ledger::new(there).on(controlling(proving()).with(sender));
    let installing = signed_for(&side(HALF, 2), &install(), 1);
    let _installed = apply(&mut there, Order::Command(installing).encode());
    there
}

#[test]
fn members_prove_what_their_apps_send_away_and_hand_them_the_replies() {
    let cluster = sending(&["shop 5 x"]);
    let goes_first = |among: &Cluster, node: u64| {
        let letters = among.replica(node).letters();
        letters.first().unwrap().turn() == Turn::Now
    };
    let firsts = (1..=4).filter(|node| goes_first(&cluster, *node));
    assert_eq!(firsts.count(), 1);
    for _ in 0..4 {
        cluster.beat();
    }
    // Once the one whose turn it is falls silent, it is another's.
    let first = (1..=4).find(|node| goes_first(&cluster, *node)).unwrap();
    cluster.cut(&[first]);
    let others: Vec<u64> = (1..=4).filter(|node| *node != first).collect();
    for nonce in 3..9 {
        let bytes = Command::Kv(WriteBatch::new().put("a", "1"))
            .encode()
            .unwrap();
        let bytes = bytes.payload().to_vec();
        let signed = SignedIngress::sign(
            &caller(),
            &kept(&side(HALF, 1)),
            ingress(EXPIRY, nonce, bytes),
        );
        let _ran = cluster.finish(cluster.replica(others[0]).offer(signed));
    }
    let now = others.iter().filter(|node| goes_first(&cluster, **node));
    assert_eq!(now.count(), 1);
    cluster.cut(&[]);
    let replica = cluster.replica(others[0]);
    let letter = replica.letters().remove(0);
    let unknown = OutcallId::new(Version::new(9), 0);
    assert_eq!(replica.sent([unknown].into()), None, "nobody sent it");
    let (vouched_for, sent) = replica.sent([letter.id(), unknown].into()).unwrap();
    assert_eq!(vouched_for, [letter.id()].into(), "of those it shows");
    let astray = poll_once(replica.carry(sent.clone())).unwrap_err();
    assert!(matches!(astray, Error::Misrouted { .. }), "{astray:?}");

    let mut there = other();
    let taken = apply(&mut there, Order::Carry(sent).encode());
    assert_eq!(taken, Settled::Carried);
    let claim = Claim::Taken([letter.message()].into());
    let reply = vouched(&there, 2, there.prove(&claim).unwrap());

    assert_eq!(cluster.read(1, "app/shop/count"), None, "it waits");
    cluster
        .finish(replica.hand([letter.message()].into(), reply.clone()))
        .unwrap();
    cluster.carry();
    for node in 1..=4 {
        let counted = cluster.read(node, "app/shop/count");
        assert_eq!(counted.as_deref(), Some(&b"."[..]), "{node}");
        assert!(cluster.replica(node).letters().is_empty(), "{node}");
    }
    // What proves nothing goes in no block.
    let height = replica.height();
    let again = poll_once(replica.hand([letter.message()].into(), reply));
    assert!(again.unwrap_err().to_string().contains("awaits"));
    assert!(poll_once(replica.carry(vec![9])).is_err());
    assert_eq!(replica.height(), height);
}

/// What `answer`, which waits for nothing, comes to.
fn poll_once<T>(answer: impl Future<Output = T>) -> T {
    let mut context = Context::from_waker(noop_waker_ref());
    match std::pin::pin!(answer).poll(&mut context) {
        Poll::Ready(answered) => answered,
        Poll::Pending => panic!("it waits"),
    }
}

#[test]
fn a_proof_brings_as_many_messages_as_a_block_has_room_for() {
    let sent = |args: &[&str]| {
        let cluster = sending(args);
        let replica = cluster.replica(1);
        let all: BTreeSet<OutcallId> = replica.letters().iter().map(Letter::id).collect();
        assert_eq!(all.len(), args.len());
        let (shown, _) = replica.sent(all).unwrap();
        shown.len()
    };
    assert_eq!(sent(&["shop 5 x", "shop 6 y"]), 2, "together");
    let long = format!("shop {} x", "5".repeat(SignedBatch::ROOM));
    assert_eq!(sent(&[&long, &long]), 1, "alone, however long");
}

#[test]
fn members_tell_which_messages_they_took_and_which_handlers_they_are_to_run() {
    let cluster = sending(&[]);
    let replica = cluster.replica(1);
    let mut there = other();
    for (nonce, arg) in [(2, "shop 5 a"), (3, "shop 5 count x")] {
        let telling = signed_for(&side(HALF, 2), &tell(&["x"], arg), nonce);
        let told = apply(&mut there, Order::Command(telling).encode());
        assert!(matches!(told, Settled::Applied(_)), "{told:?}");
    }
    let letters = seated(1, |sitting| there.letters(sitting));
    let ids: BTreeSet<OutcallId> = letters.iter().map(Letter::id).collect();
    let [near, far] = [0, 1].map(|index: usize| letters[index].message());
    let both = [near, far].into();
    assert_eq!(replica.took(&both), [].into(), "not yet");
    let proof = vouched(&there, 2, there.prove(&Claim::Sent(ids.clone())).unwrap());
    let carried = Carried::Sent(ids, proof).encode().unwrap();
    cluster.finish(replica.carry(carried)).unwrap();
    assert_eq!(replica.took(&both), [near].into(), "the other runs apart");
    let due: Vec<Due> = replica.handlers().iter().map(Handler::due).collect();
    assert_eq!(due, [Due::Message(far)]);
}

/// The word of the app on `space` that the key of the tests' client speaks for
/// the person `who` to the space of the tests.
fn word(space: SpaceId, who: u8) -> Word {
    let issuer = SignInApp::new(Whereabouts::new(space, None), shop());
    let to = Whereabouts::new(SpaceId::DEFAULT, None);
    let lasts = Delegation::new(caller().verifying_key(), 1_000_000);
    Said::new(to.bytes().unwrap(), [who; 32], lasts).by(issuer.bytes().unwrap())
}

#[test]
fn members_prove_what_their_apps_said_of_whoever_signs_in() {
    let given = word(SpaceId::DEFAULT, 1);
    let key = leaf(&given, SpaceId::DEFAULT).unwrap();
    let name = key.strip_prefix(shop().area().as_slice()).unwrap();
    let args = vec![name.to_vec(), Given::Stands.leaf().to_vec()];
    let keeps = Call::app(shop(), b"keeps".to_vec(), Vec::new(), args);
    let whole = |ledger: Ledger| ledger.on(controlling(proving()));
    let keeps = std::iter::once(Command::Call(keeps));
    let cluster = running((whole, &ShardState::default().shard().clone()), keeps);
    let replica = cluster.replica(1);
    let said = |word: &Word| poll_once(replica.said(word, Deadline::ZERO)).unwrap();

    let proof = said(&given).expect("its app gave it");
    let vouched = proof.open(&vouchers(), Weight::Quorum).unwrap();
    let stands = Keys::Read(vec![(key.clone(), Given::Stands.leaf().to_vec())]);
    assert_eq!(vouched.newest(&[key].into()), Ok(stands));
    assert_eq!(said(&word(SpaceId::DEFAULT, 2)), None, "no app gave it");
    assert_eq!(said(&word(SpaceId::new(9), 1)), None, "another's app");
    assert!(replica.stands(&given).is_err(), "no one brought its proof");

    let elsewhere = sending(&[]);
    let astray = poll_once(elsewhere.replica(1).said(&given, Deadline::ZERO));
    assert!(matches!(astray, Err(Error::Misrouted { .. })), "{astray:?}");
}
