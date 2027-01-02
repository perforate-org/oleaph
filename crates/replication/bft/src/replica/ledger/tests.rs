//! The ledger applying what a committee decided.

mod filed;
mod finishing;
mod levels;
mod outage;
pub(super) mod rehearsals;
mod replays;
mod shared;
mod states;
mod telling;
mod threads;
mod trees;

use crate::rejection::Faulty as _;
use oleaph_shard::{Applied, ShardState};
use oleaph_storage::{
    Barred, Command, Deadline, Draft, Finished, Outcome, Prepare, Primary, SpaceId, TxnId, Version,
    WriteBatch,
};

use super::super::receipts::{Lookup, Receipt};
use std::collections::BTreeSet;

use oleaph_crypto::ic::{CanisterKey, Rejection, RootKey};
use oleaph_crypto::{Broken, CanisterRoot, Chain, Delegation, Principal, Trust};

use super::{Admit, Ledger, Settled, Writers};
use crate::order::{Forgery, SignedBatch, SignedIngress};
use crate::order::{Ingress, Nonce, Order};

use crate::checkpoint::{Height, Interval, Milestone};
use crate::fixture::{Tick, caller, change_to, ingress, key, order, shard, vouchers, whom};
use crate::replica::Annals;
use crate::replica::Haul;
use crate::replica::terms::{Setting, Terms};
use crate::view::Epoch;
use crate::view::Time;
use oleaph_crypto::merkle::Twig;

use std::num::NonZeroU64;

use oleaph_storage::{KvState, Retention, Span};
use proptest::prelude::*;

use crate::replica::certified::Claim;

fn put(key: &str, value: &str) -> Vec<u8> {
    let command = Command::Kv(WriteBatch::new().put(key, value)).encode();
    let command = command.unwrap().payload().to_vec();
    order(&ingress(1, 0, command))
}

/// An ingress that adds a vertex to partition `vgp`.
fn add_vertex(vgp: u32, nonce: u8) -> Vec<u8> {
    let command = Command::Graph(oleaph_graph::Change::AddNode {
        vgp: oleaph_graph::Vgp::new(vgp),
        labels: Vec::new(),
    })
    .encode();
    order(&ingress(1, nonce, command.unwrap().payload().to_vec()))
}

#[test]
fn the_attested_root_covers_the_graph_as_it_changes() {
    let mut ledger = Ledger::new(ShardState::default());
    let mut roots = vec![ledger.attested()];
    for (nonce, vgp) in [(0, 3), (1, 3), (2, 9)] {
        let settled = ledger.apply(&Tick::untimed(vec![add_vertex(vgp, nonce)]), &vouchers());
        assert!(
            matches!(
                settled.as_slice(),
                [Settled::Applied(Applied::Data(Outcome::Graphed { .. }))]
            ),
            "{settled:?}"
        );
        let root = ledger.attested();
        assert!(!roots.contains(&root), "a new root");
        assert_eq!(root, ledger.afresh(), "as a fresh tree");
        assert_ne!(
            root,
            ledger.afresh_without_graph(),
            "the graph is in the root"
        );
        roots.push(root);
    }
}

#[test]
fn the_tree_follows_a_key_written_often_in_a_block() {
    let values = ["1", "2", "3", "4", "5", "6"];
    let block = Tick::untimed(values.map(|value| put("a", value)).to_vec());
    let mut ledger = Ledger::new(ShardState::default());
    let _settled = ledger.apply(&block, &vouchers());
    let versions = ledger.kv().versions(b"a").unwrap().unwrap();
    assert_eq!(versions.count(), 6, "more than are hashed as they change");
    assert_eq!(ledger.attested(), ledger.afresh(), "as a fresh tree");
}

/// A transaction that read `key` at `at` and writes it.
fn rewrite(key: &str, at: u64, nonce: u8) -> Vec<u8> {
    let mut draft = Draft::new(Version::new(at));
    draft.note_read(key.as_bytes());
    draft.put(key, "rewritten");
    let Finished::Writes(transaction) = draft.finish() else {
        panic!("it writes");
    };
    let command = Command::Txn(transaction).encode().unwrap();
    order(&ingress(1, nonce, command.payload().to_vec()))
}

/// The version each of the height's `commands` made: none for one that
/// aborted.
fn versions(ledger: &mut Ledger, commands: Vec<Vec<u8>>) -> Vec<Option<u64>> {
    let settled = ledger.apply(&Tick::untimed(commands), &vouchers());
    let version = |one| {
        if let Settled::Applied(Applied::Data(Outcome::Committed(at))) = one {
            Some(at.get())
        } else {
            None
        }
    };
    settled.into_iter().map(version).collect()
}

#[test]
fn a_command_that_aborts_leaves_its_version_unused() {
    let mut ledger = Ledger::new(ShardState::default());
    let first = vec![put("a", "1"), rewrite("a", 0, 1), put("b", "1")];
    let made = versions(&mut ledger, first);
    assert_eq!(made, [Some(1), None, Some(3)], "by its place");
    let second = vec![put("c", "1"), rewrite("a", 0, 2)];
    assert_eq!(versions(&mut ledger, second), [Some(4), None]);
    // As a member does that took the state, which holds no more than the
    // version it reached.
    let third = vec![put("d", "1")];
    assert_eq!(versions(&mut ledger, third), [Some(5)], "from the state's");
}

#[test]
fn a_command_that_wrote_nothing_is_told_a_version_there_is() {
    // A client reads no older a state than it was told of: one told of a
    // version left unused would wait for the next write to read again.
    let prepare = |key: &str, nonce: u8| {
        let mut draft = Draft::new(Version::ZERO);
        draft.put(key, "2");
        let part = draft.into_part(SpaceId::DEFAULT);
        let primary = Primary::new(SpaceId::DEFAULT, key);
        let expires = Deadline::from_millis(1_000);
        let prepare = Prepare::alone(TxnId::new(nonce.into()), primary, expires, part);
        let command = Command::Prepare(prepare.unwrap()).encode();
        order(&ingress(1, nonce, command.unwrap().payload().to_vec()))
    };
    let mut ledger = Ledger::new(ShardState::default());
    let height = vec![
        put("a", "1"),
        put("b", "1"),
        prepare("c", 1),
        prepare("d", 2),
    ];
    let settled = ledger.apply(&Tick::untimed(height), &vouchers());
    let told = settled.into_iter().map(|one| {
        let Settled::Applied(Applied::Data(outcome)) = one else {
            panic!("it applies: {one:?}");
        };
        outcome.into_result().map(Version::get)
    });
    let told: Vec<_> = told.collect();
    assert_eq!(told, [Ok(1), Ok(2), Ok(2), Ok(2)]);
    assert_eq!(ledger.kv().version(), Version::new(2), "the newest");
}

#[test]
fn a_height_forgets_what_its_last_version_leaves_unread() {
    let state = KvState::new(Retention::new(NonZeroU64::new(3).unwrap()));
    let mut ledger = Ledger::new(ShardState::new(
        ShardState::default().shard().clone(),
        state,
    ));
    let _first = ledger.apply(
        &Tick::untimed(vec![put("k", "1"), put("k", "2")]),
        &vouchers(),
    );
    let others = ["a", "b", "c", "d"].map(|key| put(key, "1"));
    let _others = ledger.apply(&Tick::untimed(others.to_vec()), &vouchers());
    let versions = ledger.kv().versions(b"k").unwrap().unwrap();
    assert_eq!(versions.count(), 1, "the first is gone");
    assert_eq!(ledger.attested(), ledger.afresh(), "as a fresh tree");
}

#[test]
fn decided_commands_apply_in_order_and_garbage_is_skipped() {
    let block = Tick::untimed(vec![put("a", "1"), b"garbage".to_vec(), put("a", "2")]);
    let mut ledger = Ledger::new(ShardState::default());
    let settled = ledger.apply(&block, &vouchers());
    assert_eq!(
        settled,
        vec![
            Settled::Applied(Applied::Data(Outcome::Committed(Version::new(1)))),
            Settled::Garbled,
            Settled::Applied(Applied::Data(Outcome::Committed(Version::new(2)))),
        ],
        "one version each"
    );
    assert_eq!(
        ledger.kv().get(b"a").unwrap().as_deref(),
        Some(b"2".as_slice()),
        "the later write wins"
    );
}

#[test]
fn a_height_is_its_commands_and_its_time_whichever_consensus_decided_it() {
    let commands = vec![put("a", "1"), b"garbage".to_vec(), put("b", "2")];
    let block = Tick::untimed(commands.clone());
    let mut chained = Ledger::new(ShardState::default());
    let settled = chained.apply(&block, &vouchers());
    let mut other = Ledger::new(ShardState::default());
    let orders = commands.iter().map(Vec::as_slice);
    assert_eq!(
        other.advance(block.time(), orders, &vouchers()).unwrap(),
        settled
    );
    assert_eq!(other.height(), Height::new(1));
    assert_eq!(other.attested(), chained.attested());
    assert_eq!(other.attested(), other.afresh());
    // The next, with nothing to run, moves the ledger's time alone.
    let later = Time::new(7);
    assert_eq!(other.advance(later, [], &vouchers()).unwrap(), Vec::new());
    assert_eq!((other.height(), other.now()), (Height::new(2), later));
    assert_ne!(other.attested(), chained.attested());
}

#[test]
fn a_state_is_named_alike_whether_each_height_before_it_was_or_none() {
    let heights = [
        vec![put("a", "1"), put("b", "2")],
        vec![put("a", "3")],
        vec![],
        vec![put("c", "4")],
    ];
    let at = |height: usize| Time::new(u64::try_from(height).unwrap() + 1);
    let mut each = Ledger::new(ShardState::default());
    let mut last = each.clone();
    for (height, commands) in heights.iter().enumerate() {
        let orders = || commands.iter().map(Vec::as_slice);
        let settled = each.advance(at(height), orders(), &vouchers()).unwrap();
        assert_eq!(
            last.pass(at(height), orders(), &vouchers()).unwrap(),
            settled
        );
    }
    last.name().unwrap();
    assert_eq!(last.height(), Height::new(4));
    assert_eq!(last.attested(), each.attested());
    assert_eq!(last.attested(), last.afresh());
    // It proves reads of the height it named, and of none it passed.
    let claim = Claim::Keys(Span::FULL.into());
    for height in 1..=4 {
        let height = Height::new(height);
        let proved = each.prove_back(height, &claim).unwrap();
        assert!(proved.is_some(), "{height:?}");
        let named = last.prove_back(height, &claim).unwrap();
        assert_eq!(named, proved.filter(|_| height == last.height()));
    }
}

#[test]
fn a_batch_settles_each_ingress_as_a_command_and_is_checked_once() {
    let write = |key: &str, nonce| {
        let command = Command::Kv(WriteBatch::new().put(key, "1")).encode();
        ingress(5, nonce, command.unwrap().payload().to_vec())
    };
    let alone = write("a", 1);
    let signed = |ingresses| {
        let session = caller();
        let chain = Chain::new(session.verifying_key(), Vec::new());
        Order::Batch(SignedBatch::delegated(chain, &session, &whom(), ingresses).unwrap()).encode()
    };
    // Expired before the block.
    let late = ingress(0, 3, b"c".to_vec());
    let batch = signed(vec![
        write("b", 2),
        alone.clone(),
        write("b", 2),
        late,
        Ingress::new(
            Time::new(5),
            Nonce::new([4; 16]),
            alone.sender(),
            b"x".to_vec(),
        ),
    ]);
    let mut forged = batch.clone();
    if let Some(last) = forged.last_mut() {
        *last ^= 1;
    }
    let block = Tick::at(Time::new(1), vec![order(&alone), batch, forged]);
    let mut ledger = Ledger::new(ShardState::default());
    let settled = ledger.apply(&block, &vouchers());
    let committed =
        |version| Settled::Applied(Applied::Data(Outcome::Committed(Version::new(version))));
    let repeated = |version| {
        Settled::Repeated(Receipt::of(&Applied::Data(Outcome::Committed(
            Version::new(version),
        ))))
    };
    assert_eq!(
        settled,
        vec![
            committed(1),
            Settled::Batch(vec![
                committed(2),
                repeated(1),
                repeated(2),
                Settled::Untimely,
                Settled::Garbled,
            ]),
            Settled::Forged(Forgery::Signature),
        ],
        "each its own"
    );
    assert_eq!(
        ledger.kv().get(b"b").unwrap().as_deref(),
        Some(b"1".as_slice()),
        "applied"
    );
    assert_eq!(
        ledger.lookup(&write("b", 2)),
        Lookup::Settled(Receipt::of(&Applied::Data(Outcome::Committed(
            Version::new(2)
        )))),
        "a receipt each"
    );
}

/// Rules that let each key be claimed once, by its first claimant.
#[derive(Debug)]
struct Claims;

impl crate::replica::Rules for Claims {
    fn read(
        &self,
        kv: &oleaph_storage::FieldedState,
        (sender, _now): (Principal, Deadline),
        command: crate::replica::Payload<'_>,
    ) -> Result<Command, crate::Undone<crate::replica::Disallowed>> {
        let command = command.bytes();
        if kv.get(command).faulty()?.is_some() {
            return Err(crate::replica::Disallowed::new("already claimed").into());
        }
        let owner = sender.as_bytes().to_vec();
        Ok(Command::Kv(WriteBatch::new().put(command.to_vec(), owner)))
    }
}

#[test]
fn ruled_commands_apply_as_the_rules_read_them_or_not_at_all() {
    let claim = |expiry, key: &str| order(&ingress(expiry, 0, key.as_bytes().to_vec()));
    let block = Tick::at(
        Time::ZERO,
        vec![claim(5, "a"), claim(6, "a"), claim(7, "b")],
    );
    let rules: std::sync::Arc<dyn crate::replica::Rules> = std::sync::Arc::new(Claims);
    let mut ledger = Ledger::new(ShardState::default()).ruled(std::sync::Arc::clone(&rules));
    assert_eq!(
        ledger.apply(&block, &vouchers()),
        vec![
            Settled::Applied(Applied::Data(Outcome::Committed(Version::new(1)))),
            Settled::Disallowed(crate::replica::Disallowed::new("already claimed")),
            Settled::Applied(Applied::Data(Outcome::Committed(Version::new(2)))),
        ],
        "the second claim of a is refused"
    );
    let owner = Principal::of(&caller().verifying_key());
    assert_eq!(
        ledger.kv().get(b"a").unwrap().as_deref(),
        Some(owner.as_bytes()),
        "its claimant"
    );
    assert_eq!(
        ledger.kv().get(b"b").unwrap().as_deref(),
        Some(owner.as_bytes()),
        "its claimant"
    );
    assert_eq!(
        ledger.lookup(&ingress(6, 0, b"a".to_vec())),
        Lookup::Settled(Receipt::Data(Outcome::Aborted(Barred::Unallowed.into()))),
        "refused once, for good"
    );
    let plain = Ledger::new(ShardState::default());
    assert_ne!(
        plain,
        Ledger::new(ShardState::default()).ruled(std::sync::Arc::clone(&rules)),
        "ruled"
    );
    assert_eq!(
        Ledger::new(ShardState::default()).ruled(std::sync::Arc::clone(&rules)),
        Ledger::new(ShardState::default()).ruled(rules),
        "by the same rules"
    );
    assert_ne!(
        Ledger::new(ShardState::default()).ruled(std::sync::Arc::new(Claims)),
        Ledger::new(ShardState::default()).ruled(std::sync::Arc::new(Claims)),
        "by other rules"
    );
}

#[test]
fn a_repeated_ingress_applies_once_and_a_late_one_not_at_all() {
    let command = Command::Kv(WriteBatch::new().put("a", "1")).encode();
    let bytes = command.unwrap().payload().to_vec();
    let ingress = |expiry| ingress(expiry, 1, bytes.clone());
    let twice = ingress(2);
    let first = Tick::at(
        Time::new(1),
        vec![order(&twice), order(&twice), order(&ingress(0))],
    );
    let mut ledger = Ledger::new(ShardState::default());
    assert_eq!(ledger.lookup(&twice), Lookup::Pending, "not yet");
    let committed = Outcome::Committed(Version::new(1));
    assert_eq!(
        ledger.apply(&first, &vouchers()),
        vec![
            Settled::Applied(Applied::Data(committed.clone())),
            Settled::Repeated(Receipt::Data(committed.clone())),
            Settled::Untimely,
        ],
        "once, and not past its expiry"
    );
    let later = Tick::at(Time::new(2), vec![order(&twice)]);
    assert_eq!(
        ledger.apply(&later, &vouchers()),
        vec![Settled::Repeated(Receipt::Data(committed.clone()))],
        "nor in a later block"
    );
    assert_eq!(ledger.kv().version(), Version::new(1), "one version");
    assert_eq!(
        ledger.lookup(&twice),
        Lookup::Settled(Receipt::Data(committed)),
        "its receipt"
    );
    assert_eq!(ledger.lookup(&ingress(1)), Lookup::Expired, "never");
    let garbled = crate::fixture::ingress(9, 2, b"junk".to_vec());
    let third = Tick::untimed(vec![order(&garbled)]);
    assert_eq!(
        ledger.apply(&third, &vouchers()),
        vec![Settled::Garbled],
        "garbled"
    );
    assert_eq!(
        ledger.lookup(&garbled),
        Lookup::Settled(Receipt::Unapplied),
        "garbled once"
    );
}

#[test]
fn a_script_answers_in_its_receipt() {
    let script = oleaph_storage::Script::new().add("n", 2).get("n");
    let bytes = Command::Script(script).encode().unwrap().payload().to_vec();
    let sent = ingress(2, 1, bytes);
    let block = Tick::at(Time::new(1), vec![order(&sent)]);
    let mut ledger = Ledger::new(ShardState::default());
    let ran = Outcome::Ran {
        at: Version::new(1),
        answers: vec![
            oleaph_storage::Answer::Integer(2),
            oleaph_storage::Answer::Value(Some(b"2".to_vec())),
        ],
    };
    assert_eq!(
        ledger.apply(&block, &vouchers()),
        vec![Settled::Applied(Applied::Data(ran.clone()))],
        "ran"
    );
    assert_eq!(
        ledger.lookup(&sent),
        Lookup::Settled(Receipt::Data(ran)),
        "its receipt holds the answers"
    );
}

//= docs/bft.md#other-lines
//# Once there is such a line, only the principals these lines name may write.
#[test]
fn only_a_writer_writes_and_a_forgery_leaves_no_trace() {
    let command = Command::Kv(WriteBatch::new().put("a", "1")).encode();
    let bytes = command.unwrap().payload().to_vec();
    let genuine = ingress(5, 1, bytes);
    let forged = Order::Command(SignedIngress::sign(&key(1), &whom(), genuine.clone())).encode();
    let mut open = Ledger::new(ShardState::default());
    assert_eq!(
        open.apply(&Tick::untimed(vec![forged]), &vouchers()),
        vec![Settled::Forged(Forgery::Sender)],
        "forged"
    );
    assert_eq!(open.lookup(&genuine), Lookup::Pending, "no trace");
    let committed = Outcome::Committed(Version::new(1));
    assert_eq!(
        open.apply(&Tick::untimed(vec![order(&genuine)]), &vouchers()),
        vec![Settled::Applied(Applied::Data(committed))],
        "the sender's own applies after"
    );
    let me = Principal::of(&caller().verifying_key());
    let others = Writers::Only(BTreeSet::from([Principal::of(&key(1).verifying_key())]));
    let mut closed = Ledger::new(ShardState::default()).writers(others);
    assert_eq!(
        closed.apply(&Tick::untimed(vec![order(&genuine)]), &vouchers()),
        vec![Settled::Forbidden(me)],
        "not a writer"
    );
    assert_eq!(closed.kv().version(), Version::ZERO, "nothing applied");
    assert_eq!(
        closed.lookup(&genuine),
        Lookup::Settled(Receipt::Forbidden),
        "its receipt"
    );
    let mine = Writers::Only(BTreeSet::from([me]));
    assert_eq!(mine.admit(me), Admit::Writer, "a writer");
    assert_eq!(Writers::default().admit(me), Admit::Writer, "anyone");
}

#[test]
fn a_ledger_checks_chains_from_a_canister_with_its_trust() {
    let session = key(3);
    let canister = "rdmx6-jaaaa-aaaaa-aaadq-cai".parse().unwrap();
    let identity = CanisterKey::new(canister, vec![9; 32]).unwrap();
    let sender = Principal::self_authenticating(&identity.to_der());
    let genuine = Ingress::new(Time::new(5), Nonce::new([1; 16]), sender, b"put".to_vec());
    let root = CanisterRoot::new(
        identity,
        Delegation::new(session.verifying_key(), 10),
        b"not a signature".to_vec(),
    );
    let chain = Chain::from_canister(root, Vec::new());
    let signed = SignedIngress::delegated(chain, &session, &whom(), genuine);
    let block = Tick::untimed(vec![Order::Command(signed).encode()]);
    let mut untrusting = Ledger::new(ShardState::default());
    assert_eq!(
        untrusting.apply(&block, &vouchers()),
        vec![Settled::Forged(Forgery::Delegation(Broken::Untrusted))],
        "no Internet Computer"
    );
    let mut trusting =
        Ledger::new(ShardState::default()).trust(Trust::internet_computer(RootKey::mainnet()));
    assert_eq!(
        trusting.apply(&block, &vouchers()),
        vec![Settled::Forged(Forgery::Delegation(Broken::Canister(
            Rejection::Malformed
        )))],
        "checked against mainnet"
    );
}

#[test]
fn a_stranger_does_not_change_who_may_write() {
    let mut ledger = Ledger::new(ShardState::default());
    let only_apps = Command::Install(oleaph_storage::Install::Writers(
        oleaph_storage::Writers::Apps,
    ));
    let bytes = only_apps.encode().unwrap().payload().to_vec();
    let sent = ingress(2, 1, bytes);
    let settled = ledger.apply(&Tick::at(Time::new(1), vec![order(&sent)]), &vouchers());
    assert!(
        matches!(settled.as_slice(), [Settled::Disallowed(_)]),
        "{settled:?}"
    );
    assert_eq!(
        ledger.lookup(&sent),
        Lookup::Settled(Receipt::Data(Outcome::Aborted(Barred::Unallowed.into()))),
        "its receipt"
    );
    assert_eq!(
        ledger.apply(&Tick::untimed(vec![put("a", "1")]), &vouchers()),
        vec![Settled::Applied(Applied::Data(Outcome::Committed(
            Version::new(1)
        )))],
        "writers write on"
    );
}

#[test]
fn a_controller_installs_without_being_a_writer() {
    let me = Principal::of(&caller().verifying_key());
    let mut ledger = Ledger::new(ShardState::default())
        .writers(Writers::Only(BTreeSet::new()))
        .on(Terms::first().with(Setting::Control(me)));
    let install = Command::Install(oleaph_storage::Install::Writers(
        oleaph_storage::Writers::Apps,
    ));
    let bytes = install.encode().unwrap().payload().to_vec();
    let sent = Tick::untimed(vec![order(&ingress(2, 1, bytes)), put("a", "1")]);
    assert_eq!(
        ledger.apply(&sent, &vouchers()),
        vec![
            Settled::Applied(Applied::Data(Outcome::Committed(Version::new(1)))),
            Settled::Forbidden(me),
        ],
        "installs, but writes nothing"
    );
}

#[test]
fn receipts_survive_a_restart() {
    let mut ledger = Ledger::new(ShardState::default());
    let first = Tick::untimed(vec![put("a", "1")]);
    let _first = ledger.apply(&first, &vouchers());
    let snapshot = ledger.checkpoint_from(&Annals::default(), &[]).unwrap();
    let mut fresh = Ledger::new(ShardState::default());
    let _taken = fresh.leap(snapshot.milestone(), &ledger.encoded());
    assert_eq!(fresh, ledger, "the same receipts");
    assert_eq!(
        fresh.apply(&Tick::untimed(vec![put("a", "1")]), &vouchers()),
        vec![Settled::Repeated(Receipt::Data(Outcome::Committed(
            Version::new(1)
        )))],
        "still applied once"
    );
}

#[test]
fn a_change_takes_no_version() {
    let change = Order::Change(change_to(1, &[1, 2, 3])).encode();
    let block = Tick::untimed(vec![change, put("a", "1")]);
    let mut ledger = Ledger::new(ShardState::default());
    assert_eq!(
        ledger.apply(&block, &vouchers()),
        vec![
            Settled::Change(Epoch::new(1)),
            Settled::Applied(Applied::Data(Outcome::Committed(Version::new(1)))),
        ],
        "the command after takes the first version"
    );
}

#[test]
fn a_ledger_starts_again_from_the_state_it_kept() {
    let proving = Terms::first().with(Setting::Prove);
    let mut ledger = Ledger::new(ShardState::default()).on(proving);
    let first = Tick::untimed(vec![put("a", "1")]);
    let _first = ledger.apply(&first, &vouchers());
    let _kept = ledger.checkpoint_from(&Annals::default(), &[]).unwrap();
    assert_eq!(
        Ledger::new(ShardState::default())
            .resume(ledger.encoded().stored(ledger.height()))
            .unwrap(),
        ledger,
        "its state, receipts, terms and height"
    );
    // One that awaited the state holds it once it starts from it.
    let awaited = Ledger::awaiting(oleaph_shard::ShardId::new(1))
        .resume(ledger.encoded().stored(ledger.height()))
        .unwrap();
    assert!(!awaited.course().awaits(), "it holds the state");
    let garbage = Haul::new(
        (b"garbage".to_vec(), Vec::new()),
        Twig::root(&[]).unwrap(),
        Vec::new(),
    );
    assert!(
        Ledger::new(ShardState::default())
            .resume(garbage.stored(ledger.height()))
            .is_err(),
        "undecodable"
    );
}

#[test]
fn a_checkpoint_falls_every_interval() {
    let every = Interval::new(NonZeroU64::new(2).unwrap());
    let mut ledger = Ledger::new(ShardState::default()).every(every);
    assert!(!ledger.falls(), "nothing decided");
    let first = Tick::untimed(vec![put("a", "1")]);
    let _first = ledger.apply(&first, &vouchers());
    assert_eq!(ledger.height(), Height::new(1), "one block");
    assert!(!ledger.falls(), "between");
    let second = Tick::untimed(Vec::new());
    let _second = ledger.apply(&second, &vouchers());
    assert!(ledger.falls(), "at two");
    let snapshot = ledger.checkpoint_from(&Annals::default(), &[]).unwrap();
    let checkpoint = snapshot.milestone();
    assert_eq!(checkpoint.height(), Height::new(2), "at two");
    assert_eq!(
        checkpoint.root(),
        ledger.encoded().manifest().unwrap().root(),
        "of the state"
    );
}

#[test]
fn the_root_says_the_state_last_kept_before_its_height() {
    let every = Interval::new(NonZeroU64::new(2).unwrap());
    let mut ledger = Ledger::new(ShardState::default()).every(every);
    let annals = Annals::default();
    let decide = |deciding: &mut Ledger, view: u8| {
        let commands = vec![put(&view.to_string(), "1")];
        let _settled = deciding.apply(&Tick::untimed(commands), &vouchers());
        let before = deciding.attested();
        let snapshot = deciding
            .falls()
            .then(|| deciding.checkpoint_from(&annals, &[]).unwrap());
        // The state it keeps holds what its root says: the root
        // says nothing of that state yet.
        assert_eq!(deciding.attested(), before);
        snapshot
    };
    assert!(decide(&mut ledger, 1).is_none());
    let second = decide(&mut ledger, 2).unwrap().milestone();
    assert_eq!(second.height(), Height::new(2));
    assert_eq!(ledger.summary().kept(), Milestone::NONE);
    assert!(decide(&mut ledger, 3).is_none());
    assert_eq!(ledger.summary().kept(), second, "from the next on");
    assert_eq!(ledger.attested(), ledger.afresh());
    let fourth = decide(&mut ledger, 4).unwrap();
    assert_eq!(ledger.summary().kept(), second, "until the next after");
    assert_ne!(fourth.milestone().root(), second.root());
    // A member that takes the state at four says the same after it.
    let taken = ledger.encoded();
    // One that starts again from the state it kept says what that
    // state says, of the state kept before it.
    let resumed = Ledger::new(ShardState::default())
        .every(every)
        .resume(taken.stored(Height::new(4)))
        .unwrap();
    assert_eq!(resumed.summary().kept(), second);
    assert_eq!(resumed.attested(), ledger.attested());
    let mut other = Ledger::new(ShardState::default()).every(every);
    let again = other.leap(fourth.milestone(), &taken).unwrap();
    assert_eq!(again.milestone(), fourth.milestone());
    assert_eq!(other.attested(), ledger.attested());
    assert!(decide(&mut ledger, 5).is_none());
    assert!(decide(&mut other, 5).is_none());
    assert_eq!(other.summary().kept(), fourth.milestone());
    assert_eq!(other.attested(), ledger.attested());
    // And it reads back as it was written.
    let mut bytes = Vec::new();
    second.encode(&mut bytes).unwrap();
    let mut reader = oleaph_codec::Reader::new(&bytes);
    assert_eq!(Milestone::decode(&mut reader), Ok(second));
    assert_eq!((bytes.len(), reader.finish()), (40, Ok(())));
}

#[test]
fn a_checkpoint_keeps_the_chunks_no_block_wrote() {
    let every = Interval::new(NonZeroU64::new(1).unwrap());
    let big = (0_u32..20_000).fold(WriteBatch::new(), |batch, key| {
        batch.put(key.to_be_bytes(), [9; 128])
    });
    let mut state = ShardState::default();
    let _applied = state.apply(Version::new(1), Command::Kv(big));
    let mut ledger = Ledger::new(state).every(every);
    let annals = Annals::default();
    let decide = |deciding: &mut Ledger, view: u64, commands: Vec<Vec<u8>>| {
        let block = Tick::untimed(commands);
        let _settled = deciding.apply(&block, &vouchers());
        let snapshot = deciding.checkpoint_from(&annals, &[]).unwrap();
        assert_eq!(
            snapshot.milestone().root(),
            deciding.encoded().manifest().unwrap().root(),
            "as the whole state cut afresh, at {view}"
        );
        snapshot
    };
    let first = decide(&mut ledger, 1, Vec::new());
    let heads = first.fresh().len();
    assert_eq!(heads, 2, "its own and the shard's head, and no keys");
    let second = decide(&mut ledger, 2, Vec::new());
    assert_eq!(second.fresh().len(), 2, "its own and the shard's head");
    let third = decide(&mut ledger, 3, vec![put("a", "1")]);
    assert_eq!(
        third.fresh().len(),
        4,
        "and the receipt and its writer's keys"
    );
    let _fourth = decide(&mut ledger, 4, Vec::new());
}

/// Writes to keys, each a put or a removal.
type Writes = Vec<(u8, Option<u8>)>;

/// A step of [`the_tree_follows_the_state`]: a block some time after
/// the last, of writes to keys `0` to `3`, each a put or a removal.
fn blocks() -> impl Strategy<Value = Vec<(u64, Writes)>> {
    let writes = proptest::collection::vec((0..4_u8, proptest::option::of(any::<u8>())), 0..4);
    proptest::collection::vec((0..4_u64, writes), 1..16)
}

proptest! {
    /// After every block, the tree the ledger kept up to date as keys
    /// were written and forgotten, and receipts kept and forgotten,
    /// is the tree of what it holds.
    #[test]
    fn the_tree_follows_the_state(steps in blocks()) {
        let retention = Retention::new(NonZeroU64::new(2).unwrap());
        let mut ledger = Ledger::new(ShardState::new(shard(), KvState::new(retention)));
        let minutes = 60_000_000_000_u64;
        let mut time = 0_u64;
        for (view, (gap, writes)) in (1..).zip(steps) {
            time = time.checked_add(gap.checked_mul(2 * minutes).unwrap()).unwrap();
            let commands = writes
                .iter()
                .zip(0..)
                .map(|((key, value), nonce)| {
                    let batch = value.map_or_else(
                        || WriteBatch::new().delete([*key]),
                        |value| WriteBatch::new().put([*key], [value]),
                    );
                    let command = Command::Kv(batch).encode().unwrap().payload().to_vec();
                    let nonce = u8::try_from(view % 200).unwrap() ^ nonce;
                    order(&ingress(time.checked_add(minutes).unwrap(), nonce, command))
                })
                .collect();
            let block = Tick::at(Time::new(time), commands);
            let _settled = ledger.apply(&block, &vouchers());
            prop_assert_eq!(
                ledger.tree.attested(&ledger.summary()),
                ledger.afresh()
            );
        }
    }
}
