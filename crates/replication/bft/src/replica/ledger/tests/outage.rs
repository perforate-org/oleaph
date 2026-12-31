//! A ledger that loses its power in the midst of keeping its state.

use std::num::NonZeroU64;
use std::path::Path;

use oleaph_allowance::Allowance;
use oleaph_shard::ShardState;
use oleaph_wal::disk::power_loss;
use proptest::prelude::*;

use super::filed::{FILES, block};
use crate::Annals;
use crate::checkpoint::{Height, Interval};
use crate::fixture::{Tick, vouchers};
use crate::replica::Ledger;
use crate::replica::certified::Claim;
use crate::replica::states::Depot;
use oleaph_storage::Span;

/// A ledger before any height, which keeps its state every other height.
fn unwritten() -> Ledger {
    let every = Interval::new(NonZeroU64::new(2).unwrap());
    Ledger::new(ShardState::default()).every(every)
}

/// What has a ledger write keys into files.
#[derive(Debug, Clone, Copy)]
enum Keeping {
    /// It keeps them there.
    InFiles,
    /// Its node allows them so many bytes of memory.
    Within(u64),
}

/// A ledger, and where it keeps its state.
struct Kept {
    ledger: Ledger,
    depot: Depot,
}

impl Kept {
    /// Starts as what `dir` holds.
    fn open(dir: &Path, keeping: Keeping) -> Self {
        let mut depot = Depot::open(dir.to_path_buf()).unwrap();
        let ledger = match keeping {
            Keeping::InFiles => unwritten().keeping_in(FILES),
            Keeping::Within(bytes) => unwritten().within(Allowance::new(bytes).share()),
        };
        let ledger = match depot.find(|_, _| true).unwrap() {
            Some(found) => ledger.resume(found.newest()).unwrap(),
            None => ledger.housed(&depot.keys()).unwrap(),
        };
        Self { ledger, depot }
    }

    /// Applies `block` and does what a member does after: it goes by what
    /// was written since the height before, and has more written. What it
    /// has written is by the end.
    fn apply(&mut self, block: &Tick) {
        let _settled = self.ledger.apply(block, &vouchers());
        if let Some(gathered) = self.depot.gathered().unwrap() {
            self.ledger.gathered(&gathered).unwrap();
        }
        if let Some(gathering) = self.ledger.gathering().unwrap() {
            self.depot.gather(gathering).unwrap();
            self.depot.wait();
        }
        if self.ledger.falls() {
            if let Some(written) = self.depot.written(0).unwrap() {
                self.ledger.shelved(&written);
                self.ledger.clear(&self.depot.shelves().unwrap()).unwrap();
            }
            let annals = Annals::default();
            let snapshot = self.ledger.checkpoint_from(&annals, b"").unwrap();
            self.depot.keep(snapshot).unwrap();
            self.depot.wait();
        }
    }
}

/// `blocks` applied by a ledger that keeps nothing: as it was at each
/// height, from none on.
fn heights(blocks: &[Tick]) -> Vec<Ledger> {
    let mut heights = vec![unwritten()];
    for block in blocks {
        let mut next = heights.last().unwrap().clone();
        let _settled = next.apply(block, &vouchers());
        if next.falls() {
            drop(next.checkpoint_from(&Annals::default(), b"").unwrap());
        }
        heights.push(next);
    }
    heights
}

fn blocks() -> impl Strategy<Value = Vec<Tick>> {
    // A block changes a key at least.
    let keys = |count| prop::collection::vec(0..512_u16, count);
    let blocks = prop::collection::vec((keys(1..120), keys(0..40)), 6..16);
    blocks.prop_map(|blocks| {
        let numbered = (1_u8..).zip(&blocks);
        let made = numbered.map(|(nonce, (puts, deletes))| block(nonce, puts, deletes));
        made.collect()
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    /// Whenever the power goes, it starts again with the state of a
    /// checkpoint, none before the last that was whole on the disk by then.
    #[test]
    fn a_ledger_in_files_starts_again_whenever_its_power_goes(
        blocks in blocks(),
        keeping in prop_oneof![Just(Keeping::InFiles), (0..20_000_u64).prop_map(Keeping::Within)],
        outages in prop::collection::vec(0..40_u64, 1..5),
    ) {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("states");
        power_loss::watch(&dir).unwrap();
        let heights = heights(&blocks);
        let mut outages = outages.into_iter();
        let mut kept = Kept::open(&dir, keeping);
        let mut whole = Height::ZERO;
        outages.next().into_iter().for_each(|syncs| power_loss::go_after(&dir, syncs));
        loop {
            let at = usize::try_from(kept.ledger.height().get()).unwrap();
            let Some(block) = blocks.get(at) else { break };
            kept.apply(block);
            if !power_loss::went(&dir) {
                if kept.ledger.falls() {
                    whole = kept.ledger.height();
                }
                continue;
            }
            drop(kept);
            power_loss::lose(&dir).unwrap();
            kept = Kept::open(&dir, keeping);
            let height = kept.ledger.height();
            prop_assert!(height >= whole, "{height:?}, though {whole:?} was whole");
            whole = height;
            let as_it_was = &heights[usize::try_from(height.get()).unwrap()];
            prop_assert_eq!(kept.ledger.state().kv(), as_it_was.state().kv());
            prop_assert_eq!(kept.ledger.attested(), as_it_was.attested());
            prop_assert_eq!(kept.ledger.attested(), kept.ledger.afresh());
            outages.next().into_iter().for_each(|syncs| power_loss::go_after(&dir, syncs));
        }
        let last = heights.last().unwrap();
        let claim = Claim::Keys(Span::FULL.into());
        prop_assert_eq!(kept.ledger.prove(&claim).unwrap(), last.prove(&claim).unwrap());
    }
}
