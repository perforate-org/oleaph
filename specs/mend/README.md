# `mend`: copies of files that follow the replicas

Do enough copies of a file remain as replicas move?

[Oleaph Storage](../../docs/storage.md) cuts files into chunks. A shard's history contains only the
names of the chunks. The chunks themselves are on the disks of the nodes that hold the shard's
replicas. When a replica moves to another node, its chunks have to follow.

- A node with a replica that lacks a chunk fetches it.
- A node whose replica left asks every node that should have the chunk now, sends it to those that
  lack it, and deletes its own copy only once all of them have it.
- Before a node says that it has a chunk, it reads the whole copy, and treats it as new from then
  on.

The last rule keeps two nodes from each believing that the other has the chunk, and both deleting
theirs.

The code is `Mending` and `Depot` in `crates/access/objects`. The model is [`mend.qnt`](mend.qnt).

## What it checks

`outlasts`: a chunk that a file still uses has as many good copies as writing it made, less the
copies that disks lost.

## What it leaves out

- Whether repairs finish, and whether old copies are deleted in the end.
- Nodes that lie about having a chunk.
- A chunk used by files of two shards. The code asks the nodes of both.

`n4r3` has four nodes, three replicas and one lost copy. `n3r1` has three nodes and one replica. The
replicas move at most three times. Runs are not replayed against the code.
