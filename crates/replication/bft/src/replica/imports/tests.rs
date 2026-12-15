use oleaph_storage::Sure as _;
use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU64;

use oleaph_codec::Reader;
use oleaph_crypto::Principal;
use oleaph_shard::{Applied, Shard, ShardState};
use oleaph_storage::{
    Command, Cut, End, Export, KvState, NamespaceId, Outcome, Parcel, Span, Version, WriteBatch,
};
use proptest::prelude::*;

use oleaph_storage::{Outline, PartDigest};

use super::{Asking, ImportId, ImportStep, Imports, Joining, Landing, Opening, Unimported};
use crate::chain::block::{Block, Ingress, Nonce, Order, SignedIngress};
use crate::chain::vote::Justify;
use crate::checkpoint::CheckpointCertificate;
use crate::core::Annals;
use crate::fixture::{caller, client, vouchers};
use crate::replica::feeds::Feed;
use crate::replica::receipts::{Lookup, Receipt};
use crate::replica::terms::{Setting, Terms};
use crate::replica::{Ledger, Settled, Writers};
use crate::view::{Rank, Time, View};

/// The deadline of the tests' imports.
const DEADLINE: Time = Time::new(1_000);
/// The expiry of the tests' ingress: past the deadlines.
const EXPIRY: Time = Time::new(10_000_000);

/// The parcels of `pairs`, cut after about `target` bytes each.
pub(crate) fn parcels(pairs: &[(&str, &str)], target: u64) -> Vec<Parcel> {
    let mut kv = KvState::default();
    let batch = pairs.iter().fold(WriteBatch::new(), |batch, (key, value)| {
        batch.put(*key, *value)
    });
    let _outcome = kv.apply(Version::new(1), Command::Kv(batch)).sure();
    let cut = Cut::new(NonZeroU64::new(target).unwrap(), NonZeroU64::MAX);
    let mut export = Export::new(Span::FULL, Version::new(1), cut);
    // Each parcel holds a pair at least: a cutter that does not move on
    // stops here instead of filling memory.
    std::iter::from_fn(|| export.next_parcel(&kv).sure().unwrap())
        .take(pairs.len())
        .collect()
}

/// `pairs` in one parcel.
fn parcels_of(pairs: &[(&str, &str)]) -> Vec<Parcel> {
    let one = parcels(pairs, u64::MAX >> 1);
    assert_eq!(one.len(), 1, "one parcel");
    one
}

/// The setting that lets the tests' client feed a shard every key.
pub(crate) fn feeding() -> Setting {
    let client = Principal::of(&caller().verifying_key());
    Setting::Feed(Feed::new(client, NamespaceId::DEFAULT, Span::FULL))
}

/// A ledger of `state` whose terms let the tests' client feed it
/// every key.
pub(crate) fn fed(state: ShardState) -> Ledger {
    Ledger::new(state).on(Terms::first().with(feeding()))
}

/// Import `id` of `span`, landing as `landing`, listing `parcels`.
pub(crate) fn opening(id: u128, span: Span, landing: Landing, parcels: &[Parcel]) -> Opening {
    let manifest = parcels.iter().map(|parcel| parcel.digest().unwrap());
    Opening::new(
        ImportId::new(id),
        span,
        landing,
        manifest.collect(),
        DEADLINE,
    )
}

/// `step`, which the key seeded `signer` signed for `shard` with
/// `nonce`, as a block holds it.
pub(crate) fn signed(shard: &Shard, signer: u64, nonce: u8, step: &ImportStep) -> Vec<u8> {
    signed_bytes(shard, signer, nonce, step.encode().unwrap())
}

/// An import of `command` for `shard`, as [`signed`] signs it: the
/// tests' client's when `signer` is 0.
fn signed_bytes(shard: &Shard, signer: u64, nonce: u8, command: Vec<u8>) -> Vec<u8> {
    let by = if signer == 0 {
        caller()
    } else {
        client(signer)
    };
    let sender = Principal::of(&by.verifying_key());
    let ingress = Ingress::new(EXPIRY, Nonce::new([nonce; 16]), sender, command);
    Order::Import(SignedIngress::sign(&by, shard, ingress), Vec::new()).encode()
}

/// The tests' client's `steps`, one block, at `time`.
fn steps(ledger: &mut Ledger, view: u64, time: u64, steps: &[ImportStep]) -> Vec<Settled> {
    let shard = ledger.shard().clone();
    let orders = steps
        .iter()
        .zip(u8::try_from(view.checked_mul(16).unwrap()).unwrap()..)
        .map(|(step, nonce)| signed(&shard, 0, nonce, step))
        .collect();
    let block = Block::new(
        (View::new(view), Rank::TOP),
        Justify::Genesis,
        Time::new(time),
        orders,
    );
    ledger.apply(&block, &vouchers())
}

fn span(start: &str, end: &str) -> Span {
    Span::new(start, End::Before(end.as_bytes().to_vec())).unwrap()
}

fn put(pairs: &[(&str, &str)]) -> ShardState {
    let mut state = ShardState::default();
    let batch = pairs.iter().fold(WriteBatch::new(), |batch, (key, value)| {
        batch.put(*key, *value)
    });
    let _applied = state.apply(Version::new(1), Command::Kv(batch));
    state
}

const PAIRS: [(&str, &str); 4] = [("a", "1"), ("b", "2"), ("c", "3"), ("d", "4")];

#[test]
fn an_import_lands_whole_at_one_version() {
    let parcels = parcels(&PAIRS, 1);
    assert!(parcels.len() > 1, "{} parcels", parcels.len());
    let mut ledger = fed(put(&[("x", "kept")]));
    let id = ImportId::new(7);
    let open = ImportStep::Open(opening(7, span("a", "m"), Landing::Fresh, &parcels));
    let mut taken = vec![open];
    // In any order: each finds its place by its digest.
    taken.extend(
        parcels
            .iter()
            .rev()
            .map(|parcel| ImportStep::Stage(id, parcel.clone())),
    );
    let settled = steps(&mut ledger, 1, 0, &taken);
    assert!(
        settled
            .iter()
            .all(|settled| *settled == Settled::Imported(id)),
        "{settled:?}"
    );
    assert_eq!(ledger.kv().get(b"a").sure(), None, "not before the seal");
    assert_eq!(ledger.attested(), ledger.afresh(), "staged in the tree");
    assert_eq!(
        steps(&mut ledger, 2, 0, &[ImportStep::Seal(id)]),
        [Settled::Applied(Applied::Data(Outcome::Committed(
            Version::new(2)
        )))],
        "one version"
    );
    for (key, value) in PAIRS {
        assert_eq!(
            ledger.kv().get(key.as_bytes()).sure().as_deref(),
            Some(value.as_bytes())
        );
    }
    assert_eq!(
        ledger.kv().get(b"x").sure().as_deref(),
        Some(b"kept".as_slice()),
        "outside"
    );
    assert_eq!(ledger.attested(), ledger.afresh(), "closed in the tree");
    assert_eq!(
        steps(&mut ledger, 3, 0, &[ImportStep::Seal(id)]),
        [Settled::Unimported(Unimported::Unknown)],
        "sealed once"
    );
    let first = signed(ledger.shard(), 0, 16, &taken[0]);
    let _again = ledger.apply(
        &Block::untimed(View::new(4), Justify::Genesis, vec![first]),
        &vouchers(),
    );
    let ingress = Ingress::new(
        EXPIRY,
        Nonce::new([16; 16]),
        Principal::of(&caller().verifying_key()),
        taken[0].encode().unwrap(),
    );
    assert_eq!(
        ledger.lookup(&ingress),
        Lookup::Settled(Receipt::Imported),
        "its receipt"
    );
}

#[test]
fn a_replacing_import_removes_what_it_does_not_hold() {
    let parcels = parcels(&PAIRS[..2], 64);
    let mut ledger = fed(put(&[("a", "old"), ("c", "gone"), ("x", "kept")]));
    let id = ImportId::new(1);
    let fresh = opening(1, span("a", "m"), Landing::Fresh, &parcels);
    let replace = opening(1, span("a", "m"), Landing::Replace, &parcels);
    let stage = ImportStep::Stage(id, parcels[0].clone());
    let refused = steps(
        &mut ledger,
        1,
        0,
        &[ImportStep::Open(fresh), stage.clone(), ImportStep::Seal(id)],
    );
    assert_eq!(
        refused[2],
        Settled::Unimported(Unimported::Occupied),
        "fresh"
    );
    let settled = steps(
        &mut ledger,
        2,
        0,
        &[
            ImportStep::Abandon(id),
            ImportStep::Open(replace),
            stage,
            ImportStep::Seal(id),
        ],
    );
    assert!(
        matches!(
            settled[3],
            Settled::Applied(Applied::Data(Outcome::Committed(_)))
        ),
        "{settled:?}"
    );
    assert_eq!(
        ledger.kv().get(b"a").sure().as_deref(),
        Some(b"1".as_slice()),
        "replaced"
    );
    assert_eq!(
        ledger.kv().get(b"b").sure().as_deref(),
        Some(b"2".as_slice()),
        "added"
    );
    assert_eq!(ledger.kv().get(b"c").sure(), None, "removed");
    assert_eq!(
        ledger.kv().get(b"x").sure().as_deref(),
        Some(b"kept".as_slice()),
        "outside"
    );
    assert_eq!(ledger.attested(), ledger.afresh());
}

#[test]
fn only_an_operator_a_feed_lets_in_opens_an_import_and_only_inside_it() {
    let parcels = parcels(&PAIRS, 64);
    let client = Principal::of(&caller().verifying_key());
    let feed = Feed::new(client, NamespaceId::new(3), span("a", "m"));
    // Writers that leave the client out: an import needs none.
    let writers = Writers::Only(BTreeSet::from([Principal::of(
        &crate::fixture::client(1).verifying_key(),
    )]));
    let mut ledger = Ledger::new(ShardState::default())
        .writers(writers)
        .on(Terms::first().with(Setting::Feed(feed)));
    let open = |id, span| ImportStep::Open(opening(id, span, Landing::Fresh, &parcels));
    assert_eq!(
        steps(
            &mut ledger,
            1,
            0,
            &[
                open(1, span("a", "n")),
                open(2, span("0", "b")),
                open(3, span("b", "m"))
            ],
        ),
        [
            Settled::Unimported(Unimported::Unfed),
            Settled::Unimported(Unimported::Unfed),
            Settled::Imported(ImportId::new(3)),
        ],
        "past its end, before its start, within"
    );
    let shard = ledger.shard().clone();
    let theirs = signed(&shard, 1, 1, &open(4, span("b", "c")));
    let block = Block::untimed(View::new(2), Justify::Genesis, vec![theirs]);
    assert_eq!(
        ledger.apply(&block, &vouchers()),
        [Settled::Unimported(Unimported::Unfed)],
        "a writer it does not feed"
    );
    let mut unfed = Ledger::new(ShardState::default());
    assert_eq!(
        steps(&mut unfed, 1, 0, &[open(5, Span::FULL)]),
        [Settled::Unimported(Unimported::Unfed)],
        "no feed at all"
    );
}

#[test]
fn steps_out_of_turn_are_refused() {
    let parcels = parcels(&PAIRS, 1);
    let id = ImportId::new(3);
    let open = |span, listed: &[Parcel]| ImportStep::Open(opening(3, span, Landing::Fresh, listed));
    let mut ledger = fed(ShardState::default());
    let refused = |unimported| Settled::Unimported(unimported);
    assert_eq!(
        steps(
            &mut ledger,
            1,
            0,
            &[
                open(span("a", "m"), &[]),
                open(span("a", "m"), &parcels),
                open(span("a", "m"), &parcels),
                ImportStep::Stage(id, parcels[0].clone()),
                ImportStep::Stage(id, parcels[0].clone()),
                ImportStep::Seal(id),
                ImportStep::Stage(ImportId::new(4), parcels[1].clone()),
            ],
        ),
        [
            refused(Unimported::Unfit),
            Settled::Imported(id),
            refused(Unimported::Taken),
            Settled::Imported(id),
            refused(Unimported::Unlisted),
            refused(Unimported::Missing(3)),
            refused(Unimported::Unknown),
        ],
        "no manifest, taken, staged twice, early, unknown"
    );
    let shard = ledger.shard().clone();
    let theirs = signed(&shard, 2, 1, &ImportStep::Abandon(id));
    let block = Block::untimed(View::new(2), Justify::Genesis, vec![theirs]);
    assert_eq!(
        ledger.apply(&block, &vouchers()),
        [refused(Unimported::Unknown)],
        "another's"
    );
    let stray = opening(5, span("a", "b"), Landing::Fresh, &parcels);
    let late = Opening::new(
        ImportId::new(6),
        span("a", "b"),
        Landing::Fresh,
        Vec::new(),
        Time::ZERO,
    );
    let backwards: Vec<_> = parcels.iter().rev().cloned().collect();
    let unordered = opening(8, span("a", "m"), Landing::Fresh, &backwards);
    let mut taken = vec![
        ImportStep::Open(stray),
        ImportStep::Stage(ImportId::new(5), parcels[2].clone()),
        ImportStep::Open(late),
        ImportStep::Open(unordered),
    ];
    taken.extend(
        parcels
            .iter()
            .map(|parcel| ImportStep::Stage(ImportId::new(8), parcel.clone())),
    );
    taken.push(ImportStep::Seal(ImportId::new(8)));
    let settled = steps(&mut ledger, 3, 0, &taken);
    assert_eq!(settled[1], refused(Unimported::Stray), "outside the span");
    let straddling = parcels_of(&[("a", "1"), ("b", "2")]);
    let partly = opening(9, span("a", "b"), Landing::Fresh, &straddling);
    let straddler = ImportId::new(9);
    assert_eq!(
        steps(
            &mut ledger,
            4,
            0,
            &[
                ImportStep::Open(partly),
                ImportStep::Stage(straddler, straddling[0].clone())
            ],
        )[1],
        refused(Unimported::Stray),
        "its last key outside"
    );
    assert_eq!(settled[2], refused(Unimported::Unfit), "past its deadline");
    assert_eq!(
        settled.last(),
        Some(&refused(Unimported::Unordered)),
        "listed backwards"
    );
    assert_eq!(ledger.attested(), ledger.afresh());
}

#[test]
fn an_import_past_its_deadline_is_dropped() {
    let parcels = parcels(&PAIRS, 64);
    let id = ImportId::new(1);
    let mut ledger = fed(ShardState::default());
    let open = ImportStep::Open(opening(1, span("a", "m"), Landing::Fresh, &parcels));
    let _opened = steps(&mut ledger, 1, 0, &[open]);
    assert_ne!(ledger.attested(), ledger.afresh_without_imports(), "open");
    let _on = steps(&mut ledger, 2, DEADLINE.get(), &[]);
    assert_ne!(
        ledger.attested(),
        ledger.afresh_without_imports(),
        "open at it"
    );
    let past = DEADLINE.get() + 1;
    assert_eq!(
        steps(&mut ledger, 3, past, &[ImportStep::Abandon(id)]),
        [Settled::Unimported(Unimported::Unknown)],
        "dropped past it"
    );
    assert_eq!(ledger.attested(), ledger.afresh(), "and from the tree");
    assert_eq!(ledger.attested(), ledger.afresh_without_imports());
}

#[test]
fn a_ruled_shard_takes_no_import() {
    #[derive(Debug)]
    struct Nothing;
    impl crate::replica::Rules for Nothing {
        fn read(
            &self,
            _kv: &KvState,
            _sender: Principal,
            _command: &[u8],
        ) -> Result<Command, crate::replica::Disallowed> {
            Err(crate::replica::Disallowed::new("nothing"))
        }
    }
    let mut ledger = Ledger::new(ShardState::default()).ruled(std::sync::Arc::new(Nothing));
    let open = ImportStep::Open(opening(
        1,
        span("a", "m"),
        Landing::Fresh,
        &parcels(&PAIRS, 64),
    ));
    assert_eq!(
        steps(&mut ledger, 1, 0, &[open]),
        [Settled::Unimported(Unimported::Ruled)]
    );
    let garbled = signed_bytes(ledger.shard(), 0, 99, b"garbage".to_vec());
    let block = Block::untimed(View::new(2), Justify::Genesis, vec![garbled]);
    assert_eq!(ledger.apply(&block, &vouchers()), [Settled::Garbled]);
}

#[test]
fn a_seal_waits_for_a_prepared_transaction() {
    use oleaph_storage::{Deadline, Draft, NamespaceId, Prepare, Primary, TxnId};

    let mut state = ShardState::default();
    let mut draft = Draft::new(state.kv().version());
    draft.put("b", "v");
    let prepare = Prepare::alone(
        TxnId::new(1),
        Primary::new(NamespaceId::DEFAULT, "b"),
        Deadline::new(0),
        draft.into_part(NamespaceId::DEFAULT),
    );
    let _prepared = state.apply(Version::new(1), Command::Prepare(prepare.unwrap()));
    let mut ledger = fed(state);
    let parcels = parcels(&PAIRS, 64);
    let id = ImportId::new(1);
    let mut taken = vec![ImportStep::Open(opening(
        1,
        span("a", "m"),
        Landing::Replace,
        &parcels,
    ))];
    taken.extend(
        parcels
            .iter()
            .map(|parcel| ImportStep::Stage(id, parcel.clone())),
    );
    taken.push(ImportStep::Seal(id));
    let settled = steps(&mut ledger, 1, 0, &taken);
    assert!(
        matches!(
            settled.last(),
            Some(Settled::Applied(Applied::Data(Outcome::Aborted(_))))
        ),
        "{settled:?}"
    );
    assert_eq!(
        steps(&mut ledger, 2, 0, &[ImportStep::Abandon(id)]),
        [Settled::Imported(id)],
        "still open"
    );
}

/// The deadline of the tests' transactions: 2 ms.
const DECIDED_BY: u64 = 2;
/// A time past it.
const LATE: u64 = 3_000_000;

/// Joining transaction `txn` of the part `part` alone, decided in
/// namespace `namespace` at `a`, by [`DECIDED_BY`].
fn joining(txn: u128, namespace: NamespaceId, part: PartDigest) -> Joining {
    use oleaph_storage::{Deadline, Primary, TxnId};
    Joining::new(
        TxnId::new(txn),
        Primary::new(namespace, "a"),
        Deadline::new(DECIDED_BY),
        Outline::of([part]).unwrap(),
    )
}

/// `ledger` with import `id` of `parcels` of `a..m` opened in view
/// `view`, landing in place of what is there, staged, drafted and
/// readied, in the next view, to join transaction `txn` decided in
/// `namespace`: what came of the ready.
fn readied(
    ledger: &mut Ledger,
    (view, id, txn): (u64, u128, u128),
    namespace: NamespaceId,
    parcels: &[Parcel],
) -> Settled {
    let import = ImportId::new(id);
    let mut taken = vec![ImportStep::Open(opening(
        id,
        span("a", "m"),
        Landing::Replace,
        parcels,
    ))];
    taken.extend(
        parcels
            .iter()
            .map(|parcel| ImportStep::Stage(import, parcel.clone())),
    );
    taken.push(ImportStep::Draft(import));
    let drafted = steps(ledger, view, 0, &taken);
    let Some(Settled::Drafted(drafted_id, part)) = drafted.last().cloned() else {
        panic!("{drafted:?}");
    };
    assert_eq!(drafted_id, import);
    let ready = ImportStep::Ready(import, joining(txn, namespace, part));
    let settled = steps(ledger, view.checked_add(1).unwrap(), 0, &[ready]);
    settled.last().cloned().unwrap()
}

/// The decision `decision` on the import `id` joined, on no grounds.
fn settle(id: ImportId, decision: oleaph_storage::Decision) -> ImportStep {
    ImportStep::Settle(id, decision)
}

#[test]
fn a_ready_import_holds_its_span_until_its_sender_settles_it() {
    use oleaph_storage::{Decision, TxnId};

    let parcels = parcels(&PAIRS[..2], 64);
    let mut ledger = fed(put(&[("c", "old"), ("x", "kept")]));
    let id = ImportId::new(1);
    assert!(
        matches!(
            readied(&mut ledger, (1, 1, 5), NamespaceId::DEFAULT, &parcels),
            Settled::Applied(Applied::Data(Outcome::Prepared(_)))
        ),
        "prepared"
    );
    assert_eq!(ledger.kv().get(b"a").sure(), None, "held back");
    assert!(ledger.kv().prepared(TxnId::new(5)).is_some());
    assert_eq!(ledger.attested(), ledger.afresh(), "joined in the tree");
    let part = PartDigest::new([0; 32]);
    let others = [
        ImportStep::Stage(id, parcels[0].clone()),
        ImportStep::Seal(id),
        ImportStep::Abandon(id),
        ImportStep::Draft(id),
        ImportStep::Ready(id, joining(6, NamespaceId::DEFAULT, part)),
    ];
    assert_eq!(
        steps(&mut ledger, 3, 0, &others),
        vec![Settled::Unimported(Unimported::Joined); 5],
        "settled, nothing else"
    );
    // Another import into the span waits for the lock.
    let other = ImportId::new(2);
    let mut landing = vec![ImportStep::Open(opening(
        2,
        span("a", "m"),
        Landing::Replace,
        &parcels,
    ))];
    landing.extend(
        parcels
            .iter()
            .map(|parcel| ImportStep::Stage(other, parcel.clone())),
    );
    landing.push(ImportStep::Seal(other));
    let locked = steps(&mut ledger, 4, 0, &landing);
    assert!(
        matches!(
            locked.last(),
            Some(Settled::Applied(Applied::Data(Outcome::Aborted(_))))
        ),
        "{locked:?}"
    );
    // Its own deadline passed, the other one is dropped; this one is
    // not, before the transaction's.
    let _dropped = steps(&mut ledger, 5, DEADLINE.get() + 1, &[]);
    let commit = settle(id, Decision::Commit);
    let shard = ledger.shard().clone();
    let foreign = signed(&shard, 3, 200, &commit);
    let block = Block::new(
        (View::new(6), Rank::TOP),
        Justify::Genesis,
        Time::new(DEADLINE.get() + 1),
        vec![foreign],
    );
    assert_eq!(
        ledger.apply(&block, &vouchers()),
        [Settled::Unimported(Unimported::Unknown)],
        "another's"
    );
    let settled = steps(
        &mut ledger,
        7,
        DEADLINE.get() + 1,
        std::slice::from_ref(&commit),
    );
    assert!(
        matches!(
            settled[..],
            [Settled::Applied(Applied::Data(Outcome::Committed(_)))]
        ),
        "{settled:?}"
    );
    assert_eq!(
        ledger.kv().get(b"a").sure().as_deref(),
        Some(b"1".as_slice()),
        "landed"
    );
    assert_eq!(ledger.kv().get(b"c").sure(), None, "replaced");
    assert_eq!(
        ledger.kv().get(b"x").sure().as_deref(),
        Some(b"kept".as_slice())
    );
    assert_eq!(
        steps(&mut ledger, 8, DEADLINE.get() + 1, &[commit]),
        [Settled::Unimported(Unimported::Unknown)],
        "closed"
    );
    assert_eq!(ledger.attested(), ledger.afresh(), "closed in the tree");
}

#[test]
fn a_ready_import_settled_as_aborted_lands_nothing() {
    use oleaph_storage::Decision;

    let parcels = parcels(&PAIRS[..2], 64);
    let mut ledger = fed(put(&[("c", "old")]));
    let id = ImportId::new(1);
    let unjoined = [
        ImportStep::Open(opening(1, span("a", "m"), Landing::Replace, &parcels)),
        settle(id, Decision::Commit),
        ImportStep::Ready(
            id,
            joining(5, NamespaceId::DEFAULT, PartDigest::new([0; 32])),
        ),
        ImportStep::Abandon(id),
    ];
    assert_eq!(
        steps(&mut ledger, 1, 0, &unjoined)[1..3],
        [
            Settled::Unimported(Unimported::Unjoined),
            Settled::Unimported(Unimported::Undrafted)
        ],
        "nothing to settle, nor drafted to ready"
    );
    let _readied = readied(&mut ledger, (2, 1, 5), NamespaceId::DEFAULT, &parcels);
    let settled = steps(&mut ledger, 4, 0, &[settle(id, Decision::Abort)]);
    assert!(
        matches!(
            settled[..],
            [Settled::Applied(Applied::Data(Outcome::Aborted(_)))]
        ),
        "{settled:?}"
    );
    assert_eq!(ledger.kv().get(b"a").sure(), None, "nothing landed");
    assert_eq!(
        ledger.kv().get(b"c").sure().as_deref(),
        Some(b"old".as_slice()),
        "nothing left"
    );
    assert_eq!(
        steps(&mut ledger, 5, 0, &[ImportStep::Abandon(id)]),
        [Settled::Unimported(Unimported::Unknown)],
        "closed"
    );
}

#[test]
fn the_primary_aborts_what_it_holds_ready_past_the_deadline() {
    use oleaph_storage::{Decided, Decision, TxnId};

    let parcels = parcels(&PAIRS[..2], 64);
    let mut ledger = fed(put(&[("c", "old")]));
    let id = ImportId::new(1);
    let _readied = readied(&mut ledger, (1, 1, 5), NamespaceId::DEFAULT, &parcels);
    let _before = steps(&mut ledger, 3, DECIDED_BY * 1_000_000, &[]);
    assert!(
        ledger.kv().prepared(TxnId::new(5)).is_some(),
        "at the deadline, still ready"
    );
    let settled = steps(&mut ledger, 4, LATE, &[settle(id, Decision::Commit)]);
    assert_eq!(
        settled,
        [Settled::Unimported(Unimported::Unknown)],
        "aborted as the block began"
    );
    assert_eq!(ledger.kv().decided(TxnId::new(5)), Some(Decided::Aborted));
    assert_eq!(ledger.kv().get(b"a").sure(), None, "nothing landed");
    assert_eq!(
        ledger.kv().get(b"c").sure().as_deref(),
        Some(b"old".as_slice())
    );
    assert_eq!(ledger.attested(), ledger.afresh(), "closed in the tree");
}

#[test]
fn a_ready_import_decided_elsewhere_waits_for_it_past_the_deadline() {
    use oleaph_storage::{Decision, TxnId};

    let parcels = parcels(&PAIRS[..2], 64);
    let mut ledger = fed(put(&[("c", "old")]));
    let id = ImportId::new(1);
    let elsewhere = NamespaceId::new(9);
    let _readied = readied(&mut ledger, (1, 1, 5), elsewhere, &parcels);
    let _late = steps(&mut ledger, 3, LATE, &[]);
    assert!(
        ledger.kv().prepared(TxnId::new(5)).is_some(),
        "only the primary aborts it"
    );
    let settled = steps(&mut ledger, 4, LATE, &[settle(id, Decision::Commit)]);
    assert!(
        matches!(
            settled[..],
            [Settled::Applied(Applied::Data(Outcome::Committed(_)))]
        ),
        "as the primary decided: {settled:?}"
    );
    assert_eq!(
        ledger.kv().get(b"a").sure().as_deref(),
        Some(b"1".as_slice()),
        "landed"
    );
}

/// A command of `command` for `shard`, which the key seeded `signer`
/// signed with `nonce`, as a block holds it.
fn command_by(shard: &Shard, signer: u64, nonce: u8, command: &Command) -> Vec<u8> {
    let by = client(signer);
    let sender = Principal::of(&by.verifying_key());
    let bytes = command.clone().encode().unwrap().payload().to_vec();
    let ingress = Ingress::new(EXPIRY, Nonce::new([nonce; 16]), sender, bytes);
    Order::Command(SignedIngress::sign(&by, shard, ingress)).encode()
}

/// The decision `decision` on the tests' transaction `txn`, decided in
/// the default namespace at `a`.
fn decision(txn: u128, decision: oleaph_storage::Decision) -> Command {
    use oleaph_storage::{Deadline, Decide, Primary, TxnId};
    let primary = Primary::new(NamespaceId::DEFAULT, "a");
    let decide = Decide::new(
        TxnId::new(txn),
        primary,
        Deadline::new(DECIDED_BY),
        decision,
    );
    Command::Decide(decide)
}

fn block(view: u64, time: u64, orders: Vec<Vec<u8>>) -> Block {
    Block::new(
        (View::new(view), Rank::TOP),
        Justify::Genesis,
        Time::new(time),
        orders,
    )
}

#[test]
fn a_ready_import_decided_another_way_closes() {
    use oleaph_storage::{Deadline, Decide, Decision, Primary, TxnId};

    let parcels = parcels(&PAIRS[..2], 64);
    let mut ledger = fed(put(&[("c", "old")]));
    let id = ImportId::new(1);
    let elsewhere = NamespaceId::new(9);
    let _readied = readied(&mut ledger, (1, 1, 5), elsewhere, &parcels);
    // A writer who ran into its lock decides it as its primary did.
    let primary = Primary::new(elsewhere, "a");
    let abort = Decide::new(
        TxnId::new(5),
        primary,
        Deadline::new(DECIDED_BY),
        Decision::Abort,
    );
    let shard = ledger.shard().clone();
    let order = command_by(&shard, 3, 1, &Command::Decide(abort));
    let decided = ledger.apply(&block(3, 0, vec![order]), &vouchers());
    assert!(
        matches!(
            decided[..],
            [Settled::Applied(Applied::Data(Outcome::Aborted(_)))]
        ),
        "{decided:?}"
    );
    assert_eq!(
        steps(&mut ledger, 4, 0, &[settle(id, Decision::Commit)]),
        [Settled::Unimported(Unimported::Unknown)],
        "closed as the next block began"
    );
    assert_eq!(ledger.kv().get(b"a").sure(), None, "nothing landed");
    assert_eq!(ledger.attested(), ledger.afresh(), "closed in the tree");
}

/// The tests' client's transaction `txn`, which writes `key` and is
/// decided at a key of `primary`, prepared.
fn prepared_at(txn: u128, key: &str, primary: NamespaceId) -> Command {
    use oleaph_storage::{Deadline, Draft, Prepare, Primary, TxnId};
    let mut draft = Draft::new(Version::new(1));
    draft.put(key.as_bytes().to_vec(), b"new".to_vec());
    let part = draft.into_part(NamespaceId::DEFAULT);
    let primary = Primary::new(primary, "a");
    let prepare = Prepare::alone(TxnId::new(txn), primary, Deadline::new(DECIDED_BY), part);
    Command::Prepare(prepare.unwrap())
}

#[test]
fn anyone_aborts_at_its_primary_a_transaction_past_its_deadline() {
    use oleaph_storage::{Deadline, Decide, Decided, Decision, Primary, TxnId};

    let caller = Principal::of(&caller().verifying_key());
    let mut ledger = fed(put(&[("c", "old")])).writers(Writers::Only(BTreeSet::from([caller])));
    let shard = ledger.shard().clone();
    // A transaction the tests' client prepares, its primary here, and one
    // decided elsewhere, at a key this shard's span holds in another
    // namespace.
    let prepare = prepared_at(7, "c", NamespaceId::DEFAULT);
    let elsewhere = prepared_at(8, "d", NamespaceId::new(9));
    let by_client = |nonce, command: &Command| {
        let bytes = command.clone().encode().unwrap().payload().to_vec();
        let ingress = Ingress::new(EXPIRY, Nonce::new([nonce; 16]), caller, bytes);
        Order::Command(SignedIngress::sign(
            &crate::fixture::caller(),
            &shard,
            ingress,
        ))
        .encode()
    };
    let both = vec![by_client(1, &prepare), by_client(2, &elsewhere)];
    let prepared = ledger.apply(&block(1, 0, both), &vouchers());
    assert!(
        matches!(
            prepared[..],
            [
                Settled::Applied(Applied::Data(Outcome::Prepared(_))),
                Settled::Applied(Applied::Data(Outcome::Prepared(_)))
            ]
        ),
        "{prepared:?}"
    );
    let abort = decision(7, Decision::Abort);
    let early = command_by(&shard, 3, 1, &abort);
    assert!(
        matches!(
            ledger.apply(&block(2, 0, vec![early]), &vouchers())[..],
            [Settled::Forbidden(_)]
        ),
        "not before the deadline"
    );
    let commit = command_by(&shard, 3, 2, &decision(7, Decision::Commit));
    let late = command_by(&shard, 3, 3, &abort);
    let decide = Decide::new(
        TxnId::new(8),
        Primary::new(NamespaceId::new(9), "a"),
        Deadline::new(DECIDED_BY),
        Decision::Abort,
    );
    let not_here = command_by(&shard, 3, 5, &Command::Decide(decide));
    let applied = ledger.apply(&block(3, LATE, vec![commit, late, not_here]), &vouchers());
    assert!(
        matches!(
            applied[..],
            [
                Settled::Forbidden(_),
                Settled::Applied(Applied::Data(Outcome::Aborted(_))),
                Settled::Forbidden(_)
            ]
        ),
        "only an abort, past the deadline, at its primary: {applied:?}"
    );
    assert_eq!(ledger.kv().decided(TxnId::new(7)), Some(Decided::Aborted));
    // And again, once decided, to learn how.
    let again = command_by(&shard, 3, 4, &abort);
    let told = ledger.apply(&block(4, LATE, vec![again]), &vouchers());
    assert!(
        matches!(told[..], [Settled::Applied(Applied::Data(_))]),
        "{told:?}"
    );
}

#[test]
fn staged_parcels_survive_a_checkpoint() {
    let parcels = parcels(&PAIRS, 1);
    let id = ImportId::new(9);
    let mut ledger = fed(ShardState::default());
    let open = opening(9, span("a", "m"), Landing::Fresh, &parcels);
    let mut taken = vec![ImportStep::Open(open)];
    taken.extend(
        parcels
            .iter()
            .skip(1)
            .map(|parcel| ImportStep::Stage(id, parcel.clone())),
    );
    let _staged = steps(&mut ledger, 1, 0, &taken);
    let snapshot = ledger.snapshot(&Annals::default()).unwrap();
    let certificate = CheckpointCertificate::new(*snapshot.checkpoint(), BTreeMap::new());
    let mut fresh = fed(ShardState::default());
    let _restarted = fresh.restart(&certificate, &ledger.encoded()).unwrap();
    assert_eq!(fresh, ledger, "as staged");
    assert_eq!(fresh.attested(), ledger.attested(), "the same root");
    let mut recovered = crate::core::Recovered::default();
    recovered.note(crate::core::Record::Checkpoint(certificate));
    recovered.rest_on(ledger.encoded(), Annals::default());
    let replayed = fed(ShardState::default())
        .replay(&recovered, vouchers())
        .unwrap();
    assert_eq!(replayed, ledger, "replayed from the kept state");
    let last = [
        ImportStep::Stage(id, parcels[0].clone()),
        ImportStep::Seal(id),
    ];
    let settled = steps(&mut fresh, 2, 0, &last);
    assert!(
        matches!(
            settled[1],
            Settled::Applied(Applied::Data(Outcome::Committed(_)))
        ),
        "{settled:?}"
    );
    assert_eq!(
        fresh.kv().get(b"d").sure().as_deref(),
        Some(b"4".as_slice())
    );
}

#[test]
fn each_open_import_has_a_leaf_of_its_own() {
    let parcels = parcels(&PAIRS, 64);
    let mut ledger = fed(ShardState::default());
    let open = |id| ImportStep::Open(opening(id, span("a", "m"), Landing::Fresh, &parcels));
    let _opened = steps(&mut ledger, 1, 0, &[open(1), open(2)]);
    let _abandoned = steps(&mut ledger, 2, 0, &[ImportStep::Abandon(ImportId::new(1))]);
    assert_eq!(ledger.attested(), ledger.afresh(), "the other's stays");
    assert_ne!(ledger.attested(), ledger.afresh_without_imports());
}

#[test]
fn staged_bytes_add_up_and_a_place_is_staged_once() {
    let cut = parcels(&PAIRS, 1);
    let owner = Principal::of(&caller().verifying_key());
    let mut imports = Imports::default();
    let opened = opening(1, Span::FULL, Landing::Fresh, &cut);
    imports
        .open(owner, opened, &Span::FULL, Time::ZERO)
        .unwrap();
    for parcel in cut.iter().take(2) {
        imports
            .stage(owner, ImportId::new(1), parcel.clone())
            .unwrap();
    }
    let staged: u64 = cut.iter().take(2).map(Parcel::weight).sum();
    assert_eq!(imports.bytes(), staged);
    let mut bytes = Vec::new();
    let chunks = imports.encode(&mut bytes).unwrap();
    // The places close the record, before the flags of no draft, of
    // no joining and of no key asked: stage the first place twice.
    let places = bytes.len() - 15;
    bytes.truncate(places);
    bytes.extend_from_slice(&2_u32.to_le_bytes());
    bytes.extend_from_slice(&0_u32.to_le_bytes());
    bytes.extend_from_slice(&0_u32.to_le_bytes());
    bytes.extend_from_slice(&[0, 0, 0]);
    let twice = [chunks[0].as_slice(), chunks[0].as_slice()];
    assert_eq!(
        Imports::decode(&mut Reader::new(&bytes), &mut twice.into_iter()),
        Err(oleaph_codec::DecodeError::Invalid)
    );
}

#[test]
fn staging_past_the_bound_is_refused() {
    // Each key and its value, with the byte that says it lasts, weigh
    // half the bound: two fill it.
    let half = usize::try_from(super::STAGED_BYTES >> 1).unwrap();
    let value = "v".repeat(half.checked_sub(2).unwrap());
    let pairs = [("a", value.as_str()), ("b", value.as_str()), ("c", "")];
    let cut = parcels(&pairs, 1);
    assert_eq!(cut.len(), 3, "a parcel each");
    let owner = Principal::of(&caller().verifying_key());
    let mut imports = Imports::default();
    let opened = opening(1, Span::FULL, Landing::Fresh, &cut);
    imports
        .open(owner, opened, &Span::FULL, Time::ZERO)
        .unwrap();
    let id = ImportId::new(1);
    assert_eq!(imports.stage(owner, id, cut[0].clone()), Ok(()));
    assert_eq!(
        imports.stage(owner, id, cut[1].clone()),
        Ok(()),
        "up to the bound"
    );
    assert_eq!(
        imports.stage(owner, id, cut[2].clone()),
        Err(Unimported::Full),
        "a key past it"
    );
}

#[test]
fn a_parcel_weighs_its_keys_and_values() {
    let cut = parcels(&[("ab", "cde"), ("f", "")], 64);
    let weights: u64 = cut.iter().map(Parcel::weight).sum();
    assert_eq!(weights, 8, "with a byte each for the lifetime");
}

/// `pairs` cut as a crash fault tolerant shard exports them.
fn exported(pairs: &[(&str, &[u8])]) -> Vec<Parcel> {
    let mut kv = KvState::default();
    let batch = pairs.iter().fold(WriteBatch::new(), |batch, (key, value)| {
        batch.put(*key, *value)
    });
    let _outcome = kv.apply(Version::new(1), Command::Kv(batch)).sure();
    let mut export = Export::new(Span::FULL, Version::new(1), Cut::DEFAULT);
    std::iter::from_fn(|| export.next_parcel(&kv).sure().unwrap())
        .take(pairs.len())
        .collect()
}

#[test]
fn a_patch_stages_only_the_parcels_the_shard_does_not_hold() {
    // A value as large as a parcel aims at cuts a parcel of its own.
    let large = |byte: u8| vec![byte; 1 << 20];
    let (one, two, three) = (large(1), large(2), large(3));
    let before = exported(&[("a", &one), ("b", &two), ("c", &three)]);
    assert_eq!(before.len(), 3, "a parcel each");
    let mut ledger = fed(put(&[("z", "outside")]));
    let mut taken = vec![ImportStep::Open(opening(
        1,
        span("a", "m"),
        Landing::Replace,
        &before,
    ))];
    let replaced = ImportId::new(1);
    taken.extend(
        before
            .iter()
            .map(|parcel| ImportStep::Stage(replaced, parcel.clone())),
    );
    taken.push(ImportStep::Seal(replaced));
    let settled = steps(&mut ledger, 1, 0, &taken);
    assert!(
        matches!(settled.last(), Some(Settled::Applied(_))),
        "{settled:?}"
    );
    let changed = large(4);
    let after = exported(&[("a", &one), ("b", &changed)]);
    let id = ImportId::new(2);
    let patch = ImportStep::Open(opening(2, span("a", "m"), Landing::Patch, &after));
    assert_eq!(
        steps(&mut ledger, 2, 0, &[patch, ImportStep::Seal(id)]),
        [
            Settled::Imported(id),
            Settled::Unimported(Unimported::Missing(1))
        ],
        "the changed parcel is not held"
    );
    assert_eq!(
        steps(
            &mut ledger,
            3,
            0,
            &[
                ImportStep::Stage(id, after[1].clone()),
                ImportStep::Seal(id)
            ]
        )
        .last(),
        Some(&Settled::Applied(Applied::Data(Outcome::Committed(
            Version::new(3)
        )))),
        "staged, it seals"
    );
    assert_eq!(
        ledger.kv().get(b"a").sure().as_deref(),
        Some(one.as_slice()),
        "held"
    );
    assert_eq!(
        ledger.kv().get(b"b").sure().as_deref(),
        Some(changed.as_slice()),
        "staged"
    );
    assert_eq!(ledger.kv().get(b"c").sure(), None, "no longer listed");
    assert_eq!(
        ledger.kv().get(b"z").sure().as_deref(),
        Some(b"outside".as_slice())
    );
    assert_eq!(
        ledger
            .kv()
            .versions(b"a")
            .sure()
            .map(|versions| versions.newest()),
        Some(Version::new(2)),
        "what it held is not written again"
    );
    let drifted = exported(&[("a", &two)]);
    let drift = ImportId::new(3);
    let reopen = ImportStep::Open(opening(3, span("a", "m"), Landing::Patch, &drifted));
    assert_eq!(
        steps(&mut ledger, 4, 0, &[reopen, ImportStep::Seal(drift)]),
        [
            Settled::Imported(drift),
            Settled::Unimported(Unimported::Missing(1))
        ],
        "a parcel the span does not hold as listed"
    );
}

#[test]
fn a_sender_asks_the_shard_split_only_in_an_empty_span_it_feeds() {
    let terms = Terms::first().with(Setting::Feed(Feed::new(
        Principal::of(&caller().verifying_key()),
        NamespaceId::DEFAULT,
        span("k", "t"),
    )));
    let mut ledger = Ledger::new(put(&[("b", "1"), ("x", "2")])).on(terms.clone());
    let ask = |span: Span, at: &str| ImportStep::Divide(Asking::new(span, at));
    assert_eq!(
        steps(&mut ledger, 1, 0, &[ask(span("a", "t"), "k")]),
        [Settled::Unimported(Unimported::Unfed)],
        "a span it does not feed"
    );
    assert_eq!(
        steps(
            &mut ledger,
            2,
            0,
            &[ask(span("k", "m"), "p"), ask(span("k", "m"), "j")]
        ),
        [
            Settled::Unimported(Unimported::Unfit),
            Settled::Unimported(Unimported::Unfit)
        ],
        "a key outside the span"
    );
    assert_eq!(ledger.asked(), None, "none asked");
    assert_eq!(
        steps(&mut ledger, 3, 0, &[ask(span("k", "m"), "m")]),
        [Settled::Asked(b"m".to_vec())],
        "at the span's end"
    );
    assert_eq!(ledger.asked(), Some(b"m".as_slice()));
    assert_eq!(
        steps(&mut ledger, 4, 0, &[ask(span("k", "t"), "k")]),
        [Settled::Asked(b"k".to_vec())],
        "at its start, in place of the one before"
    );
    assert_eq!(ledger.asked(), Some(b"k".as_slice()));
    assert_eq!(ledger.attested(), ledger.afresh(), "no version taken");
    let mut occupied = Ledger::new(put(&[("m", "3")])).on(terms);
    assert_eq!(
        steps(&mut occupied, 1, 0, &[ask(span("k", "t"), "n")]),
        [Settled::Unimported(Unimported::Occupied)],
        "not where the span holds a key"
    );
    assert_eq!(occupied.asked(), None);
}

fn unimported() -> impl Strategy<Value = Unimported> {
    prop_oneof![
        Just(Unimported::Taken),
        Just(Unimported::Unfit),
        Just(Unimported::Unknown),
        Just(Unimported::Unlisted),
        Just(Unimported::Stray),
        Just(Unimported::Full),
        any::<u64>().prop_map(Unimported::Missing),
        Just(Unimported::Unordered),
        Just(Unimported::Occupied),
        Just(Unimported::Ruled),
        Just(Unimported::Unfed),
        Just(Unimported::Joined),
        Just(Unimported::Unjoined),
        Just(Unimported::Undrafted),
    ]
}

fn pairs() -> impl Strategy<Value = Vec<(String, String)>> {
    proptest::collection::btree_map("[a-f]{1,3}", "[a-z]{0,6}", 1..12)
        .prop_map(|pairs| pairs.into_iter().collect())
}

fn cut(pairs: &[(String, String)], target: u64) -> Vec<Parcel> {
    let pairs: Vec<(&str, &str)> = pairs
        .iter()
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect();
    parcels(&pairs, target)
}

proptest! {
    #[test]
    fn steps_round_trip(
        pairs in pairs(),
        target in 1_u64..64,
        id in any::<u128>(),
        which in 0_u8..9,
        part in any::<[u8; 32]>(),
    ) {
        let parcels = cut(&pairs, target);
        let joined = joining(id, NamespaceId::DEFAULT, PartDigest::new(part));
        let step = match which {
            0 => ImportStep::Open(opening(id, Span::FULL, Landing::Replace, &parcels)),
            1 => ImportStep::Stage(ImportId::new(id), parcels[0].clone()),
            2 => ImportStep::Seal(ImportId::new(id)),
            3 => ImportStep::Abandon(ImportId::new(id)),
            4 => ImportStep::Ready(ImportId::new(id), joined),
            5 => settle(ImportId::new(id), oleaph_storage::Decision::Commit),
            6 => settle(ImportId::new(id), oleaph_storage::Decision::Abort),
            7 => ImportStep::Draft(ImportId::new(id)),
            _ => ImportStep::Divide(Asking::new(span("a", "m"), pairs[0].0.clone())),
        };
        prop_assert_eq!(ImportStep::decode(&step.encode().unwrap()), Ok(step));
    }

    #[test]
    fn refusals_round_trip(unimported in unimported()) {
        let mut bytes = Vec::new();
        unimported.encode(&mut bytes);
        let mut reader = Reader::new(&bytes);
        prop_assert_eq!(Unimported::decode(&mut reader), Ok(unimported));
        prop_assert!(reader.finish().is_ok());
    }

    #[test]
    fn imports_round_trip(
        pairs in pairs(),
        target in 1_u64..64,
        staged in 0_usize..12,
        asked in proptest::option::of("[a-f]{1,3}"),
        joined in proptest::option::of(any::<u128>()),
        drafted in proptest::option::of(any::<u64>()),
    ) {
        let parcels = cut(&pairs, target);
        let mut imports = Imports::default();
        let owner = Principal::of(&caller().verifying_key());
        let opened = opening(1, Span::FULL, Landing::Fresh, &parcels);
        imports.open(owner, opened, &Span::FULL, Time::ZERO).unwrap();
        for parcel in parcels.iter().take(staged) {
            imports.stage(owner, ImportId::new(1), parcel.clone()).unwrap();
        }
        imports.asked = asked.map(String::into_bytes);
        let pending = imports.pending.get_mut(&ImportId::new(1)).unwrap();
        pending.drafted = drafted.map(Version::new);
        if let Some(txn) = joined {
            let part = PartDigest::new([3; 32]);
            pending.joined = Some(joining(txn, NamespaceId::DEFAULT, part));
            pending.staged.clear();
        }
        let mut bytes = Vec::new();
        let chunks = imports.encode(&mut bytes).unwrap();
        let mut reader = Reader::new(&bytes);
        let mut rest = chunks.iter().map(Vec::as_slice);
        prop_assert_eq!(Imports::decode(&mut reader, &mut rest), Ok(imports));
        prop_assert!(reader.finish().is_ok());
        prop_assert!(rest.next().is_none());
    }

    #[test]
    fn arbitrary_steps_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..160)) {
        drop(ImportStep::decode(&bytes));
        let mut parcels = std::iter::once(bytes.as_slice());
        drop(Imports::decode(&mut Reader::new(&bytes), &mut parcels));
    }
}

#[test]
fn a_ready_names_at_most_max_parts_parts() {
    use oleaph_storage::{Deadline, MAX_PARTS, Primary, TxnId};

    let digest = |n: u16| {
        let mut bytes = [0; 32];
        bytes[..2].copy_from_slice(&n.to_be_bytes());
        PartDigest::new(bytes)
    };
    let most = u16::try_from(MAX_PARTS).unwrap();
    let outline = Outline::of((0..most).map(digest)).unwrap();
    let primary = Primary::new(NamespaceId::DEFAULT, "a");
    let joining = Joining::new(TxnId::new(1), primary, Deadline::new(9), outline);
    let ready = ImportStep::Ready(ImportId::new(1), joining);
    let mut bytes = ready.encode().unwrap();
    assert_eq!(
        ImportStep::decode(&bytes),
        Ok(ready),
        "as many as there may be"
    );
    // One more, counted and named, after the others.
    let count = bytes.len() - MAX_PARTS * 32 - 4;
    let more = u32::try_from(MAX_PARTS + 1).unwrap();
    bytes[count..count + 4].copy_from_slice(&more.to_le_bytes());
    bytes.extend_from_slice(digest(u16::MAX).as_bytes());
    assert!(ImportStep::decode(&bytes).is_err(), "one too many");
}
