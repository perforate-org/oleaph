# `pieces`: files kept in pieces

Do enough pieces of a file remain, while the layout that places them changes?

Whole copies take a lot of space. Oleaph Storage can cut a chunk into `n` pieces of which any `k`
are enough to rebuild it. A layout in the registry says which node keeps which piece. The list of
files contains only the chunk's name, so a layout can change the code without touching that list.
For a while, pieces of several codes and whole copies then exist side by side.

- A node that lacks its piece builds it from any pieces that are enough.
- A node that holds something its layout does not ask for deletes it only once every node of the
  layout says it has its own piece.
- In a `bft` committee some members may say that they have what they do not. So a write counts only
  with that many pieces more, and it first hands out whole chunks, because only somebody with the
  whole can tell whether a piece is right.

The code is `crates/disk/pieces`, `keepers` in `crates/meta`, `Seats` in `crates/access/client`, and
`Mending` and `Depot` in `crates/access/objects`. The model is [`pieces.qnt`](pieces.qnt).

## What it checks

`outlasts`: for some code, a chunk that a file still uses has the `k` pieces it needs and the spare
ones it was written with, less the pieces that disks lost.

## What it leaves out

- Whether repairs finish, and whether extra pieces are deleted in the end.
- False pieces. A liar in the model claims to have a piece but never sends a wrong one. The code
  accepts only what it can check, and its tests cover that.
- Damaged pieces that are not noticed yet. That is in [`mend`](../mend/README.md).

| Instance | What happens |
| --- | --- |
| `n5` | five nodes go from three whole copies to four pieces, and then to other nodes; one piece is lost |
| `n4` | two whole copies move about four nodes |
| `n4f1` | a committee of four with one liar cuts whole copies into pieces, and replaces a member |

Runs are not replayed against the code.
