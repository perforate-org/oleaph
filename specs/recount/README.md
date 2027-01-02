# `recount`: an answer of a model that several members worked out

Can an app of a `bft` shard believe what a model wrote, though some members of the committee lie?

A model that runs on one machine can be swapped for a cheaper one, or its answer made up, and nobody
can tell by reading it. Here the calculation is fixed to the last bit, so whoever does it again
comes to the same. The committee does:

1. The request in the ledger says all that the answer depends on: the model, the text, and the
   random value that picks among likely words. So there is one right answer.
2. One member writes the answer, and others work it out again as it comes. What a member comes to is
   the answer with a proof of work: a hash of every number that the model kept on the way, salted
   with the request and the committee.
3. A member puts a hash of that and of its own number in the ledger. Others cannot tell what it came
   to, unless they came to the same. Nor can they pass a copy off as their own.
4. Once `F + 1` such hashes are of one result, a member that has it too shows it. It is taken, as at
   least one of those members is honest.
5. Once a new committee takes over, the hashes of the old one count no more, and the new one starts
   over. So does each half of a shard that is split.
6. If no result is taken by the deadline, by the ledger's clock, the app is told so.

The model is [`recount.qnt`](recount.qnt).

## What it checks

| Invariant | Meaning |
| --- | --- |
| `right` | an app is told what the model writes, or nothing |
| `earned` | each member whose hash counted had the result when it wrote the hash |
| `settles` | once `F + 1` honest members wrote theirs, any of them has the answer taken |

TLC looks at every state of a committee of four, one of whom lies, with one change of the committee.
Random runs try a committee of seven, two of whom lie.

## What it leaves out

- How the members agree on the ledger, which is in [`dag`](../dag/README.md), and how the random
  value is made, which is in [`beacon`](../beacon/README.md).
- Whether the calculation is the same on every machine. Here it is.
- Hashes count as perfect: nobody finds a result from its hash, or a proof without the work.
- Members that lie and help each other. One can do the work and tell the rest, as the model lets
  them, so a hash of theirs says only that one of them did it. An answer still needs an honest
  member.
- Who writes and who checks, and what happens when a machine is slow. That decides how soon an
  answer comes, not which.
