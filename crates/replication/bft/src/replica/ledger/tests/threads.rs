//! A ledger that applies commands together, in several threads, beside one
//! that applies each as it comes: no one can tell them apart.

use oleaph_levels::Level;
use std::collections::BTreeSet;
use std::num::{NonZeroU64, NonZeroUsize};

use oleaph_crypto::Principal;
use oleaph_shard::{Applied, ShardState};
use oleaph_storage::{
    Answer, Command, Deadline, Decide, Decision, Draft, Finished, KvState, Lifetime, Op, Outcome,
    Outline, Prepare, Primary, Retention, Script, SpaceId, TxnId, Version, WriteBatch,
};
use proptest::prelude::*;

use super::super::{Becomes, Grounds};
use super::filed::FILES;
use crate::fixture::{Tick, caller, client, shard, vouchers, whom};
use crate::order::{Asked, Ingress, Nonce, Order, SignedBatch};
use crate::replica::{Ledger, Writers};
use crate::view::Time;
use crate::{Annals, Settled};

/// What one ingress asks.
#[derive(Debug, Clone)]
pub(super) enum Ask {
    Put(u8, u8),
    /// A value that is gone at this moment.
    Until(u8, u64),
    Move(u8, u8),
    /// What was read this many versions before the first of all.
    Rewrite(u8, u8, u64),
    Add(u8),
    /// As the last did, with the same nonce.
    Again,
    Garbled,
    /// By one that is no writer.
    Forbidden,
    /// By whoever signs it.
    Reap(u8),
    App,
    Prepare(u8),
    Decide,
    Vertex,
}

pub(super) fn ask() -> impl Strategy<Value = Ask> {
    let key = || any::<u8>();
    prop_oneof![
        60 => (key(), any::<u8>()).prop_map(|(key, value)| Ask::Put(key, value)),
        20 => (key(), 0..2_000_000_u64).prop_map(|(key, ends)| Ask::Until(key, ends)),
        20 => key().prop_map(Ask::Reap),
        20 => (key(), key()).prop_map(|(from, to)| Ask::Move(from, to)),
        20 => (key(), key(), 0..300_u64).prop_map(|(read, key, at)| Ask::Rewrite(read, key, at)),
        20 => key().prop_map(Ask::Add),
        2 => Just(Ask::Again),
        1 => Just(Ask::Garbled),
        1 => Just(Ask::App),
        1 => key().prop_map(Ask::Prepare),
        1 => Just(Ask::Decide),
        1 => Just(Ask::Vertex),
    ]
}

impl Ask {
    /// The command it signs, as it encodes.
    fn bytes(&self) -> Vec<u8> {
        let primary = || Primary::new(SpaceId::DEFAULT, [0]);
        let (id, deadline) = (TxnId::new(1), Deadline::MAX);
        let command = match *self {
            Self::Again | Self::Garbled => return b"garbled".to_vec(),
            Self::Put(key, value) => Command::Kv(WriteBatch::new().put([key], [value])),
            Self::Until(key, ends) => {
                let ends = Lifetime::Until(Deadline::from_nanos(ends));
                Command::Kv(WriteBatch::new().put_for([key], "till", ends))
            }
            Self::Reap(key) => Command::Script(Script::new().then(Op::Reap { key: vec![key] })),
            Self::Forbidden => Command::Kv(WriteBatch::new().put([1], "forbidden")),
            Self::Move(from, to) => {
                Command::Kv(WriteBatch::new().delete([from]).put([to], "moved"))
            }
            Self::Rewrite(read, key, at) => {
                let mut draft = Draft::new(Version::new(at));
                draft.note_read(&[read]);
                draft.put([key], "rewritten");
                let Finished::Writes(transaction) = draft.finish() else {
                    panic!("it writes");
                };
                Command::Txn(transaction)
            }
            Self::Add(key) => Command::Script(Script::new().add([key], 1)),
            Self::App => Command::Kv(WriteBatch::new().put("app/shop/a", "1")),
            Self::Prepare(key) => {
                let mut draft = Draft::new(Version::new(0));
                draft.put([key], "prepared");
                let part = draft.into_part(SpaceId::DEFAULT);
                let outline = Outline::alone(&part).unwrap();
                Command::Prepare(Prepare::new(id, primary(), deadline, outline, part))
            }
            Self::Decide => Command::Decide(Decide::new(id, primary(), deadline, Decision::Abort)),
            Self::Vertex => Command::Graph(oleaph_graph::Change::AddNode {
                vgp: oleaph_graph::Vgp::new(3),
                labels: Vec::new(),
            }),
        };
        command.encode().unwrap().payload().to_vec()
    }
}

/// A block of what is asked, in batches, whose nonces start at `nonce`.
pub(super) fn block(asks: &[Ask], (time, nonce): (u64, &mut u64)) -> Tick {
    let expiry = Time::new(1_000_000);
    let sender = Principal::of(&caller().verifying_key());
    let mut last = None;
    let mut commands = Vec::new();
    for some in asks.chunks(64) {
        let signed = some.iter().map(|ask| {
            let again = last.clone().filter(|_| matches!(ask, Ask::Again));
            let ingress = again.unwrap_or_else(|| {
                *nonce = nonce.checked_add(1).unwrap();
                let own = Nonce::new(u128::from(*nonce).to_be_bytes());
                Ingress::new(expiry, own, sender, ask.bytes())
            });
            last = Some(ingress.clone());
            ingress
        });
        let batch = SignedBatch::sign(&caller(), &whom(), signed.collect()).unwrap();
        commands.push(Order::Batch(batch).encode());
        let other = Principal::of(&client(7).verifying_key());
        let stray = [Ask::Forbidden, Ask::Reap(7)].map(|ask| {
            *nonce = nonce.checked_add(1).unwrap();
            let own = Nonce::new(u128::from(*nonce).to_be_bytes());
            Ingress::new(expiry, own, other, ask.bytes())
        });
        let stray = SignedBatch::sign(&client(7), &whom(), stray.to_vec()).unwrap();
        commands.push(Order::Batch(stray).encode());
    }
    Tick::at(Time::new(time), commands)
}

/// A ledger that keeps `kept` versions.
pub(super) fn ledger(kept: u64) -> Ledger {
    let kept = Retention::new(NonZeroU64::new(kept).unwrap());
    let writer = Principal::of(&caller().verifying_key());
    Ledger::new(ShardState::new(shard(), KvState::new(kept)))
        .writers(Writers::Only(BTreeSet::from([writer])))
}

/// Whoever may not write still has the shard remove what expired, and that
/// alone.
#[test]
fn anyone_reaps_where_few_write() {
    let mut ledger = ledger(1);
    let other = Principal::of(&client(7).verifying_key());
    let [own, stranger] = [caller(), client(7)];
    let ingress = |nonce: u8, sender: Principal, ask: &Ask| {
        Ingress::new(
            Time::new(1_000),
            Nonce::new([nonce; 16]),
            sender,
            ask.bytes(),
        )
    };
    let me = Principal::of(&own.verifying_key());
    let puts = [Ask::Until(1, 5), Ask::Until(2, 50)];
    let puts = (1..).zip(&puts).map(|(nonce, ask)| ingress(nonce, me, ask));
    let puts = SignedBatch::sign(&own, &whom(), puts.collect()).unwrap();
    let _put = ledger.apply(
        &Tick::at(Time::new(1), vec![Order::Batch(puts).encode()]),
        &vouchers(),
    );
    let asks = [Ask::Reap(1), Ask::Reap(2), Ask::Put(1, 1)];
    let asks = (3..)
        .zip(&asks)
        .map(|(nonce, ask)| ingress(nonce, other, ask));
    let asks = SignedBatch::sign(&stranger, &whom(), asks.collect()).unwrap();
    let settled = ledger.apply(
        &Tick::at(Time::new(9), vec![Order::Batch(asks).encode()]),
        &vouchers(),
    );
    let [Settled::Batch(settled)] = &*settled else {
        panic!("{settled:?}");
    };
    let answers = settled.iter().map(|settled| {
        if let Settled::Applied(Applied::Data(Outcome::Ran { answers, .. })) = settled {
            return answers.clone();
        }
        assert_eq!(*settled, Settled::Forbidden(other));
        Vec::new()
    });
    let [gone, stays] = [1, 0].map(|answer| vec![Answer::Integer(answer)]);
    assert_eq!(answers.collect::<Vec<_>>(), [gone, stays, Vec::new()]);
    let left = ledger.kv().expired(&[], 9, Deadline::ZERO).unwrap();
    assert_eq!(
        (left.keys, left.soonest),
        (Vec::new(), Some(Deadline::from_nanos(50)))
    );
}

/// Commands of keys wait to apply together, but where one watches for a moment,
/// which each may be the first to reach.
#[test]
fn commands_of_keys_gather_unless_one_watches() {
    let sender = Principal::of(&caller().verifying_key());
    let gathers = |mut ledger: Ledger, ask: Ask| {
        let ingress = Ingress::new(Time::new(9), Nonce::new([1; 16]), sender, ask.bytes());
        let becomes = ledger.take(
            &ingress,
            &Asked::of(&ingress, Level::FIRST),
            &Grounds::default(),
        );
        matches!(becomes, Ok(Becomes::Gathered))
    };
    assert!(gathers(ledger(1), Ask::Put(1, 1)));
    assert!(!gathers(ledger(1), Ask::Decide), "not of keys alone");
    let watching = ledger(1).watching(Time::new(u64::MAX));
    assert!(!gathers(watching, Ask::Put(1, 1)));
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 12, ..ProptestConfig::default() })]

    #[test]
    fn threads_come_to_what_one_after_another_does(
        kept in prop_oneof![1..100_u64, Just(4096)],
        blocks in proptest::collection::vec(
            (0..2_000_000_u64, proptest::collection::vec(ask(), 0..600)),
            1..5,
        ),
    ) {
        let dir = tempfile::tempdir().unwrap();
        // One that watches for a moment applies each command as it comes.
        let mut each = ledger(kept).watching(Time::new(u64::MAX));
        let one = ledger(kept).in_threads(NonZeroUsize::MIN);
        let four = NonZeroUsize::new(4).unwrap();
        let filed = ledger(kept).in_threads(four).keeping_in(FILES);
        let mut others = [one, filed.housed(dir.path()).unwrap()];
        let (mut now, mut nonce) = (0_u64, 0);
        for (later, asks) in blocks {
            let block = block(&asks, (now, &mut nonce));
            now = now.checked_add(later).unwrap();
            let settled: Vec<Settled> = each.apply(&block, &vouchers());
            for other in &mut others {
                prop_assert_eq!(&other.apply(&block, &vouchers()), &settled);
                prop_assert_eq!(other.attested(), each.attested());
                let annals = Annals::default();
                let own = other.clone().checkpoint_from(&annals, &[]).unwrap();
                let same = each.clone().checkpoint_from(&annals, &[]).unwrap();
                prop_assert_eq!(own.milestone(), same.milestone());
                while let Some(gathering) = other.gathering().unwrap() {
                    other.gathered(&gathering.write().unwrap()).unwrap();
                }
            }
            prop_assert_eq!(each.attested(), each.afresh());
        }
    }
}
