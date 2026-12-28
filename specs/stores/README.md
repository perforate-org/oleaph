# `stores`: checkpoints of several stores as one

When a replica loses power, do its keys and its graph come back as they were at the same moment?

A shard keeps its keys, its graph and the pages of volumes each in files of their own. One command
may change all of them. From time to time a replica writes a _checkpoint_ of each, and then removes
the commands before it from its log. Each store has a list of its files, which is replaced in one
step, but no single step replaces all the lists. Power may go between any two of them.

The order of the steps makes up for that. First, each store beside the keys lists its new
checkpoint and also keeps the one before. Then the keys list theirs, which names the checkpoint of
every other store. Only then do the others let go of the older one. A replica that starts opens the
keys first, and each other store at the checkpoint that the keys name.

The code is [`checkpoints.rs`](../../crates/storage/src/state/medium/checkpoints.rs) in
`oleaph-storage` and [`space.rs`](../../crates/disk/pages/src/space.rs) in `oleaph-pages`. The
volumes are not there yet: they are to follow the same order. The model is
[`stores.qnt`](stores.qnt).

## What it checks

| Invariant | Meaning |
| --- | --- |
| `opens` | every store has the checkpoint that the keys name |
| `asOne` | those checkpoints hold the same commands |
| `recovers` | the log holds every command after them |
| `faithful` | a replica that started again holds what the commands it applied come to |

## Rules behind this

- What changed is set aside in all stores at one moment, while no command applies.
- The keys come last. Until then the checkpoint can still be taken back.
- The log is cut only up to the checkpoint of the keys.
- The files of a store are merged while other work goes on. A merge may have begun before a new
  checkpoint was listed, and end after it. It must then leave the older checkpoint in the list. The
  code did not when this was written. A disk that filled up at that moment could leave a replica
  that did not start.

## What it leaves out

- That files are on the disk before a list names them. The tests of `oleaph-wal` check that by
  losing power between any two writes.
- Damaged files, which checksums find.

Instance `two` has two stores beside the keys, four commands and two power losses.
