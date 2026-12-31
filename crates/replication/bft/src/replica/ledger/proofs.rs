//! What a ledger proves of its state, against what its committee attested.

use oleaph_storage::{End, Span};

use super::Ledger;
use crate::checkpoint::Height;
use crate::rejection::Fault;
use crate::replica::certified::{Claim, Proof};

/// What [`Ledger::prove`] answers.
pub(super) fn newest(ledger: &Ledger, claim: &Claim) -> Result<Proof, Fault> {
    Ok(match claim {
        Claim::Keys(window) => ledger.prove_keys_at(window, ledger.state.kv().version())?,
        Claim::KeysAt(window, at) => ledger.prove_keys_at(window, *at)?,
        Claim::Newest(keys) => {
            let kv = ledger.state.kv();
            ledger.tree.prove_newest(ledger.summary(), kv, keys)?
        }
        Claim::Receipt(id, expiry) => {
            let held = (ledger.state.kv(), &ledger.receipts);
            ledger
                .tree
                .prove_receipt(ledger.summary(), held, (*id, *expiry))?
        }
        Claim::Txn(id) => ledger
            .tree
            .prove_txn(ledger.summary(), ledger.state.kv(), *id)?,
        Claim::Sent(ids) => ledger
            .tree
            .prove_sent(ledger.summary(), ledger.state.kv(), ids)?,
        Claim::Taken(ids) => {
            let came = ledger.came_to(ids);
            ledger
                .tree
                .prove_taken(ledger.summary(), ledger.state.kv(), came)?
        }
        Claim::Mails(daemon, after) => {
            let (kv, wanted) = (ledger.state.kv(), (daemon, *after));
            ledger.tree.prove_mails(ledger.summary(), kv, wanted)?
        }
        Claim::Graph(read) => ledger
            .tree
            .prove_graph(ledger.summary(), ledger.state.graph(), read),
        Claim::State => ledger.prove_keys(&first_key(ledger))?,
    })
}

/// What [`Ledger::prove_back`] answers.
pub(super) fn back(ledger: &Ledger, height: Height, claim: &Claim) -> Result<Option<Proof>, Fault> {
    if height == ledger.height {
        return newest(ledger, claim).map(Some);
    }
    let kv = ledger.state.kv();
    Ok(match claim {
        Claim::Keys(window) => ledger.tree.prove_keys_back(height, kv, window, None)?,
        Claim::KeysAt(window, at) => ledger.tree.prove_keys_back(height, kv, window, Some(*at))?,
        Claim::Newest(keys) => ledger.tree.prove_newest_back(height, kv, keys)?,
        Claim::State => {
            let first = first_key(ledger).into();
            ledger.tree.prove_keys_back(height, kv, &first, None)?
        }
        Claim::Txn(id) => ledger.tree.prove_txn_back(height, kv, *id)?,
        Claim::Sent(ids) => ledger.tree.prove_sent_back(height, kv, ids)?,
        Claim::Taken(ids) => {
            let came = ledger.came_to(ids);
            ledger.tree.prove_taken_back(height, came)?
        }
        Claim::Mails(daemon, after) => {
            ledger.tree.prove_mails_back(height, kv, (daemon, *after))?
        }
        Claim::Receipt(..) | Claim::Graph(_) => None,
    })
}

/// The first key the shard of `ledger` holds, alone.
fn first_key(ledger: &Ledger) -> Span {
    let start = ledger.shard().start();
    Span::new(start, End::Before([start, &[0]].concat())).unwrap_or(Span::FULL)
}
