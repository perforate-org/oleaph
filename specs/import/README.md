# `import`: imports into a `bft` shard

Does an import into a `bft` shard land whole or not at all?

A sender opens an import of a range with a list of its parcels, sends them one by one, and then
seals it in one write. Until that write, readers see nothing of it. Only a sender that the shard's
committee allows (a _feed_) can open one. A few kinds of import exist:

- `fresh` goes into an empty range only.
- `replace` replaces what is in the range.
- `patch` replaces it too, but parcels the shard already has need not be sent again.

An import into several shards at once is prepared on each instead of sealed, and then settled as one
transaction ([`move`](../move/README.md)). A sender may also ask for the shard to be split at a key
of an empty range before it starts.

The code is `Imports`, `Feeds` and `Ledger::import` in `crates/replication/bft`. The model is
[`import.qnt`](import.qnt).

## What it checks

| Invariant | Meaning |
| --- | --- |
| `whole` | a sealed import left every key on its list with the sender's value, and removed only what its kind may remove |
| `owned` | only the sender that opened an import continues it |
| `bounded` | the data waiting to be sealed is limited, and stays inside the import's range |
| `inTime` | no open import is past its deadline, and a primary never keeps its lock past the transaction's |
| `unsplit` | the shard never splits while an import is open |
| `fedOnly` | every import was opened inside its sender's feed |
| `askedFairly` | every split that was asked for is in the sender's feed, in an empty range |
| `still` | the range of a prepared import does not change until it is settled |

## What it leaves out

- **Whether the data is right.** The committee cannot check what the sender's own cluster held. An
  import is worth as much as the sender's word.
- The namespace the keys come from. A feed is checked when an import opens, and not again.

Instance `s2k3` has two senders and three keys. Runs are not replayed against the code.
