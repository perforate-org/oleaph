# `references`: foreign keys

Does a foreign key always name a row that exists?

A foreign key says that rows of one table may name only rows of another that are there. It is
declared like a [table](../tables/README.md): first the declaration, then a mark on every partition
that anybody changed, then one look at the rows from before.

From the mark on, whoever writes a row that names another checks that the other exists. Whoever
removes a row looks for rows that name it. Each does its check and its write in one transaction, so
of two that clash, one fails.

All of those partitions need the mark before anybody looks, also those of the table that is named. Otherwise
somebody with an old catalog could remove a named row after the look.

With `NOT VALID`, nobody looks: only what is written from then on keeps to the foreign key.
`VALIDATE CONSTRAINT` declares it once more for all rows, with marks and a look of its own.

The code is `Tabling::refer` and `Tabling::prove` in `crates/access/query` and `run/change/refer.rs` in
`crates/access/gql`. The model is [`references.qnt`](references.qnt).

## What it checks

| Invariant | Meaning |
| --- | --- |
| `eachIsThere` | once the foreign key is finished, every row names a row that exists, or none |
| `eachSeenIsThere` | the same is true of every row already looked at while it is being declared |
| `noneIsAhead` | marks and the catalogs of nodes are versions that really existed, and there is a mark wherever there is a row |

Rows that name another may be found through an index. That an index misses none is in
[`indexes`](../indexes/README.md). Instance `many` has two clients, two rows that name and two that
can be named.
