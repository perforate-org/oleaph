# `keeping`: copies of a bucket elsewhere

Can a bucket be restored from its copies elsewhere, while old copies are removed?

A _keeper_ copies a bucket to another place, such as an S3 server, so that it survives the loss of
the cluster. It writes two kinds of file: _bundles_ with the contents, and _pages_ that list the
keys and say which bundle has what. A _pruner_ removes what is no longer needed.

The places offer no locks that all S3 servers support. So the two use other rules:

- Every file has its own name, and a page is written only after everything it needs. Two keepers at
  once do no harm.
- A pruner first leaves a mark, and then waits before it deletes anything.
- A keeper writes only within a short time after it looked at the place, and only if it found no
  recent mark there.

The code is in `crates/replication/keeper`. The model is [`keeping.qnt`](keeping.qnt).

## What it checks

| Invariant | Meaning |
| --- | --- |
| `whole` | every page can be restored completely, unless the place itself lost a file it needs |
| `careful` | no page relies on a file that was already lost when its keeper looked |
| `said` | every chunk that a page names is in the bundle it names |
| `current` | a page contains everything written before its moment |
| `lasting` | every moment that should stay available can still be restored |

The model has one clock. The code leaves extra time for clocks that differ.

`one` has one keeper, one pruner and one place. `two` has two of each, and also copies between the
places. Random runs use `briskStep`, which makes the rare steps likelier.
