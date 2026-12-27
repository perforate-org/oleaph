# `audit`: spot checks of stored files

Are nodes that lost their pieces found, without blaming those that repair them?

Now and then a node asks another to show part of a piece it should have. A node that cannot is in
doubt. It is asked again after a while, and fails if it still cannot show the piece. An honest node
may lose a piece too, for example when a disk breaks, but it repairs the piece within that time.

The code is `Auditing` in `crates/access/objects`. The model is [`audit.qnt`](audit.qnt).

## What it checks

| Invariant | Meaning |
| --- | --- |
| `honestPass` | a node that repairs in time does not fail for one loss; it fails only if it lacks the piece again just when it is asked the second time |
| `doubtsAreFresh` | a node is in doubt only if its last answer was that it cannot show the piece |

A failed node passes again as soon as it shows the piece. No answer at all changes nothing.

`honest` is a node that repairs, and `lax` one that does not. The scenarios of `lax` show that such
a node fails.

## What it leaves out

- **A node that deletes its pieces and fetches them from others whenever it is asked.** Spot checks
  alone cannot catch this.
- How pieces are chosen, and so how long it takes to find a bad node.
