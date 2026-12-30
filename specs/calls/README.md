# `calls`: a daemon's calls to an app

Does an app run each call of a daemon once, though the daemon's machine may stop at any moment?

A daemon does its work in turns: a chat message, for example, is one turn. When its machine stops
in the middle, another machine starts the turn over. The program then makes the same calls again.

Each call has a number: the daemon, its turn, and the place in the turn. The app's shard stores the
reply with that number, in the same write as the data that the call changed. If the call comes
again, the shard returns the first reply and runs nothing. It drops the replies of a turn when a
call of a later turn comes. No clock is involved, so a daemon may be down for any length of time.

The code is `Heard` in `crates/storage`, which keeps the replies, and `OleaphApp` in
`crates/access/lenticel`, which numbers the calls and repeats them. The model is
[`calls.qnt`](calls.qnt).

## What it checks

| Invariant | Meaning |
| --- | --- |
| `atMostOnce` | no call runs twice |
| `toldTruly` | the reply the program gets is the reply to its own call, which ran |
| `neverRefused` | no shard refuses a call of the daemon's current turn |

## Rules that are easy to miss

- **Turns are counted.** The position of an event in the daemon's input is not enough. A turn that
  is given up can leave its position to another event, whose calls would then get the old replies.
- **A daemon that is removed and made again is another daemon**, even under the same name. Its turns
  start from zero, and the app would refuse them or return old replies.
- **A split copies the replies to both halves.** A join keeps those of the later turn, or all of
  them when both shards are at the same turn.

## What it leaves out

- Who may call as a daemon. The app's shard takes the name as given. In a `cft` space the runner's
  node vouches for it. In a `bft` space the call must be signed by the principal that the space's
  controllers named for the daemon (`replica/rules/credence.rs`).
- Whether a reply ever comes. The runner repeats the call until it does.
- Calls that only read. The app stores nothing for them.
- Calls that a program makes outside a turn, such as while it starts. These have no number, and may
  run twice.
- Restoring the daemon's space to a past moment while the app's space goes on. The restored daemon
  must count as a new one.

Instance `c4` has four calls and two keys, one of which moves between two shards.
