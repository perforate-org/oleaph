# `restoring`: a shared shard goes on from an archive

When too many members of a shared shard are gone for good, can another go on from an archive in
place of it, without a space being lost that need not be, or written to in two places?

The operators take the shard out of an archive as it was at some moment, and start it under a new
id. The directory went on since that moment. What the new shard has of a space may be all there
is, or older than what another shard has, or nothing. The old shard can prove nothing any more, so a
quorum of the directory's own committee says which shard goes on in place of it.

The code is `oleaph_meta::tenants::heirs` in `crates/meta`, with `Ask::Replace`, `Ask::Adopt` and
`Ask::Clear`. The model is [`restoring.qnt`](restoring.qnt).

## How it works

- **The operators name the new shard** (`goesOn`, `Setting::Replace`), and the directory goes by it
  once the new shard proves that it runs, and how many errands it had run by the moment
  (`Ask::Replace`). The old shard is asked nothing any more.
- **The directory leads the spaces on one by one** (`adopt`), each on a proof of what the new shard
  has of it. What becomes of a space depends on where it was:

  | The space | What happens |
  | --- | --- |
  | was on the old shard at the moment, and still is | it goes on in the new shard, as it was at the moment |
  | was opened after the moment | it is opened again, empty |
  | came from another shard after the moment | it is lost, as the other shard may have erased it by now; its owner can only erase it |
  | was leaving | the shard it goes to is asked first whether it arrived (`answered`), and only if not does the new shard give it |
  | was coming | it goes to the new shard |

- **While the directory asks whether a space arrived, it leads nobody to it.** What the new shard has
  may be older than what did arrive, and what someone wrote there would be lost.
- **What else the archive held is erased** (`clear`): spaces that had left or were erased since the
  moment. A shard that is to receive a space drops an older copy of it first.

## What it checks

| Invariant | Meaning |
| --- | --- |
| `whole` | where the directory says a space is, it is with every write that was taken, but for those that the old shard took after the moment |
| `single` | no two shards take writes to a space, but for the old one |
| `losses` | a space is lost only if a shard was replaced |
| `gone` | nothing of an erased space is left on a shard that was not replaced |
| `settles` | once all errands ran and all spaces were led on, each is where it is to be, or can get there |

## What it leaves out

- The old shard may still run somewhere, cut off, and take writes from those who were led there
  before. Its operators have to stop it.
- That the operators check the state they start from. `oleaph rewind` checks it against the old
  charter and prints its hash, which every member compares.
- Who may ask for a move or to erase ([`tenants`](../tenants/README.md)), and how a space moves
  while it is written to ([`leaving`](../leaving/README.md)).
- Two shards that are gone at once, one after another, and when the directory may forget an errand.
  `crates/meta/tests/global/heirs.rs` tests both with random runs of the code itself.

The instance has the old shard, the new one, and one more.
