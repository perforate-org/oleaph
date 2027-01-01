# `tables`: declared tables

Does every row follow its table's declaration while nodes hold old catalogs?

A table is a label whose vertices must all have certain columns. When a table is declared, there may
already be vertices with that label, and other nodes may not know about the declaration yet.

As with an [index](../indexes/README.md), every partition that anybody changed gets a mark first,
and the first change to another needs the newest catalog. From then on nobody can write a row that
breaks the declaration, so one look at the older rows is enough. Dropping a table works the same
way: after the mark, nobody can add a row, and the table goes, however many rows it has. A table made
later with the same name gets another number, so nobody sees the old rows, and whoever finds that
number in the catalog deletes them bit by bit. `TRUNCATE` does both in one step: the table goes on
with another number and no row.

The code is `Tabling` in `crates/access/query` and `Tables` in `crates/access/gql`. The model is
[`tables.qnt`](tables.qnt).

## What it checks

| Invariant | Meaning |
| --- | --- |
| `eachKeepsToIt` | every row of a finished table follows its declaration |
| `noneIsSeen` | no row of a dropped table counts as one of the table that has its name now |
| `noneIsLeft` | once the catalog forgets the number of a dropped table, no row of it is left |
| `noneIsMissed` | a reader that uses the old number of a dropped table, and so finds nothing, learns that its catalog is old |
| `eachLiesOnce` | a value is stored in one place only, either in the column or in the vertex's record |
| `noneIsOverlooked` | a reader that does not know about a column learns that its catalog is old |
| `noneIsAhead` | marks and the catalogs of nodes are versions that really existed, and there is a mark wherever there is a row |

Adding a column, or requiring a value in one, follows the same steps as declaring a table.

Two details matter if you change this. What somebody saw while declaring a table does not count for
a later table of the same name. And the number of a dropped table is given again only when it was
forgotten and no other number is free.

Instance `many` has two clients and three vertices in two partitions.
