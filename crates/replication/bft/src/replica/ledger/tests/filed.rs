//! A ledger that keeps its keys in files, beside one that keeps them in
//! memory: no one can tell them apart.

use std::mem;
use std::path::Path;

use oleaph_shard::{Applied, Epoch as ShardEpoch, ShardId, ShardState, Split};
use oleaph_storage::{Command, End, Gathered, Gathers as _, Span, WriteBatch};
use proptest::prelude::*;

use crate::checkpoint::Height;
use crate::fixture::{Tick, ingress, order, vouchers};
use crate::replica::certified::Claim;
use crate::replica::ledger::parted::part;
use crate::replica::{KeysIn, Ledger, Slack};

/// Files for whatever changed, but for a sixteenth of the keys.
pub(super) const FILES: KeysIn = KeysIn::Files(Slack::at_least(0));

fn key(key: u16) -> [u8; 2] {
    key.to_be_bytes()
}

/// The block that puts the keys `puts` and deletes `deletes`, as the
/// `nonce`th.
pub(super) fn block(nonce: u8, puts: &[u16], deletes: &[u16]) -> Tick {
    let value = [nonce; 40];
    let batch = puts
        .iter()
        .fold(WriteBatch::new(), |batch, put| batch.put(key(*put), value));
    let batch = deletes
        .iter()
        .fold(batch, |batch, delete| batch.delete(key(*delete)));
    let command = Command::Kv(batch).encode().unwrap().payload().to_vec();
    Tick::untimed(vec![order(&ingress(1, nonce, command))])
}

/// A ledger whose files are in `dir`.
fn filed(dir: &Path) -> Ledger {
    let ledger = Ledger::new(ShardState::default()).keeping_in(FILES);
    ledger.housed(dir).unwrap()
}

/// Applies `block` to both, to the same end.
fn apply_both(filed: &mut Ledger, memory: &mut Ledger, block: &Tick) {
    assert_eq!(
        filed.apply(block, &vouchers()),
        memory.apply(block, &vouchers())
    );
}

/// What of `ledger` was due to be written, written.
fn write(ledger: &Ledger) -> Option<Gathered> {
    let gathering = ledger.gathering().unwrap()?;
    Some(gathering.write().unwrap())
}

/// Writes files until none is due.
fn settle(ledger: &mut Ledger) {
    while let Some(gathered) = write(ledger) {
        ledger.gathered(&gathered).unwrap();
    }
}

/// The claims a client may have proved, of some keys here and there.
fn claims() -> Vec<Claim> {
    let within = |from: u16, to: u16| Span::new(key(from), End::Before(key(to).to_vec())).unwrap();
    let spans = [
        Span::FULL,
        within(3, 4),
        within(100, 140),
        within(1999, 2300),
    ];
    let several = [3, 100, 1999, 2300, 9999].map(|at| key(at).to_vec());
    let mut claims = spans.map(|span| Claim::Keys(span.into())).to_vec();
    claims.push(Claim::Newest(several.into()));
    claims
}

/// Checks that `filed` shows what `memory` does now.
fn assert_alike(filed: &Ledger, memory: &Ledger) {
    assert_eq!(filed.attested(), memory.attested(), "the root");
    assert_eq!(filed.attested(), filed.afresh(), "as a fresh tree");
    for claim in claims() {
        assert_eq!(
            filed.prove(&claim).unwrap(),
            memory.prove(&claim).unwrap(),
            "{claim:?}"
        );
    }
}

/// Checks that `filed` shows what `memory` does of each height before: all
/// but what neither holds any more, as `is_held` says of a claim there.
fn assert_alike_before(
    (filed, memory): (&Ledger, &Ledger),
    is_held: impl Fn(&Claim, Height) -> bool,
) {
    for claim in claims() {
        for height in 1..=memory.height().get() {
            let height = Height::new(height);
            let proof = filed.prove_back(height, &claim).unwrap();
            let held = is_held(&claim, height);
            assert_eq!(proof.is_some(), held, "{claim:?} at {height:?}");
            assert_eq!(
                proof,
                memory.prove_back(height, &claim).unwrap(),
                "{claim:?} at {height:?}"
            );
        }
    }
}

/// What a height does: the keys it puts, those it deletes, and how many
/// heights the files written at it take.
type Step = (Vec<u16>, Vec<u16>, usize);

fn steps() -> impl Strategy<Value = Vec<Step>> {
    let keys = |count| prop::collection::vec(0..2048_u16, count);
    prop::collection::vec((keys(1..400), keys(0..100), 0..3_usize), 1..9)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(12))]

    //= docs/bft.md#memory
    //# where a node keeps its keys changes no hash and no proof.
    #[test]
    fn no_one_can_tell_where_a_ledger_keeps_its_keys(steps in steps()) {
        let dir = tempfile::tempdir().unwrap();
        let mut memory = Ledger::new(ShardState::default());
        let mut files = filed(dir.path());
        let mut nonce = 0_u8;
        let mut waiting: Option<(usize, Gathered)> = None;
        for (puts, deletes, takes) in steps {
            nonce = nonce.checked_add(1).unwrap();
            let next = block(nonce, &puts, &deletes);
            apply_both(&mut files, &mut memory, &next);
            waiting = match waiting.take() {
                Some((0, gathered)) => {
                    files.gathered(&gathered).unwrap();
                    None
                }
                Some((left, gathered)) => Some((left.saturating_sub(1), gathered)),
                None => write(&files).map(|gathered| (takes, gathered)),
            };
            assert_alike(&files, &memory);
        }
        settle(&mut files);
        assert_alike(&files, &memory);
        assert_alike_before((&files, &memory), |_, _| true);
    }
}

#[test]
fn a_ledger_writes_keys_into_files_only_if_it_keeps_them_there() {
    let dir = tempfile::tempdir().unwrap();
    let all: Vec<u16> = (0..1000).collect();
    let apply = |to: &mut Ledger, nonce: u8, puts: &[u16]| {
        let _settled = to.apply(&block(nonce, puts, &[]), &vouchers());
    };
    let mut ledger = filed(dir.path()).keeping_in(KeysIn::default());
    apply(&mut ledger, 1, &all);
    assert!(ledger.gathering().unwrap().is_none(), "in memory");
    let ledger = ledger.keeping_in(KeysIn::Files(Slack::DEFAULT));
    assert!(ledger.gathering().unwrap().is_none(), "too few");
    let changed = |of: &Ledger| of.state().changed().bytes();
    let waiting = changed(&ledger);
    let ledger = ledger.keeping_in(KeysIn::Files(Slack::at_least(waiting)));
    assert!(
        ledger.gathering().unwrap().is_none(),
        "all of them may wait"
    );
    let ledger = ledger.keeping_in(KeysIn::Files(Slack::at_least(waiting - 1)));
    assert!(
        ledger.gathering().unwrap().is_some(),
        "all but one byte may"
    );
    let mut ledger = ledger.keeping_in(FILES);
    settle(&mut ledger);
    assert_eq!(changed(&ledger), 0, "all of them in files");
    apply(&mut ledger, 2, &[7]);
    assert!(changed(&ledger) > 0);
    assert!(ledger.gathering().unwrap().is_none(), "one of a thousand");
}

#[test]
fn a_shard_in_files_splits_as_one_in_memory() {
    let dir = tempfile::tempdir().unwrap();
    let all: Vec<u16> = (0..2000).collect();
    let mut memory = Ledger::new(ShardState::default());
    let mut files = filed(dir.path());
    apply_both(&mut files, &mut memory, &block(1, &all, &[]));
    settle(&mut files);
    apply_both(&mut files, &mut memory, &block(2, &all[..500], &[]));
    // Files of the keys as they were before the split come after it.
    let late = write(&files).unwrap();
    let split = Split::new(key(777), ShardId::new(2), ShardEpoch::ZERO);
    let rights = [&mut memory, &mut files].map(|ledger| {
        // Of one height: the tree learns of what the first wrote afterwards.
        let first = [776, 777, 778].map(key);
        let first = first.iter().fold(WriteBatch::new(), |b, k| b.put(k, "v"));
        let _applied: Option<Applied> = ledger.write(Command::Kv(first)).unwrap();
        let mut touched = mem::take(&mut ledger.touched);
        let right = part(&mut ledger.state, &mut touched, &split);
        ledger.touched = touched;
        ledger.grow().unwrap();
        right.unwrap().unwrap()
    });
    let [left, right] = &rights;
    assert_eq!(left.kv(), right.kv(), "the other half");
    assert_alike(&files, &memory);
    files.gathered(&late).unwrap();
    assert_alike(&files, &memory);
    settle(&mut files);
    apply_both(&mut files, &mut memory, &block(3, &[1, 776], &[5]));
    assert_alike(&files, &memory);
    // The keys it gave away show nothing of the heights it held them at.
    let is_left = |span: &Span| span.start() < &key(777)[..] && !span.contains(&key(777));
    assert_alike_before((&files, &memory), |claim, height| {
        height == Height::new(3) || matches!(claim, Claim::Keys(window) if is_left(window.span()))
    });
}
