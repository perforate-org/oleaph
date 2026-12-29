# `shapes`: changing the format of an app's data

Can an app change the format of the data it keeps while it runs, with a way back?

Say an app keeps a first name and a last name, and its next version keeps one full name. The two
_formats_ have the numbers 1 and 2, and each value says which one it is in. A version of an app
says which formats it reads and which it can write. The new version here reads both and can write
both. The old one knows format 1 alone.

The model is [`shapes.qnt`](shapes.qnt). The records of the model are the meta shard's
([`apps/data.rs`](../../crates/meta/src/apps/data.rs)), and each shard rewrites its values with
what [`rewriting.rs`](../../crates/storage/src/state/holding/rewriting.rs) says. How to use it is in
[Oleaph Apps](../../docs/apps.md#change-the-data-an-app-keeps).

## How a change goes

1. **The new version spreads, and writes format 1.** It may be a candidate for some people first.
   The old version can read all that it writes, so it can run again at any moment.
2. **The app switches to format 2** once the new version alone runs on every shard.
3. **Each shard rewrites its old values**, some at a time. A value not rewritten yet is changed when
   it is read, so the app's code sees format 2 alone.
4. **Format 1 is forgotten** once no value is left in it on any shard. Only then may a version run
   that cannot read it.

To run the old version again after step 2, the app first switches back to format 1 and rewrites its
values. A version that cannot write format 1 skips step 1: it runs for everyone at once, and there
is no way back. So it is refused until the person who installs it names the format that it leaves.

A Byzantine fault tolerant space trusts no meta shard with its apps, so a client of the space's
controller takes the place of the records
([`Controller`](../../crates/access/client/src/direct/installs.rs)). It tells every shard to run the
version, and only then tells each to write format 2. Where a CI job or a machine brings the version,
the node that passes it on does the same with the job's token
([`Bearer`](../../crates/access/client/src/direct/installs/bearer.rs)). A node that lies may tell one
shard too early, and calls from the others to that one then wait. A shard itself refuses a version that cannot
read what it keeps. Nobody waits for every shard to forget format 1, so a new version is first put on
each shard as a candidate, and none runs it if one shard refuses.

## What it checks

| Invariant | Meaning |
| --- | --- |
| `known` | the records name every format that is in the data, so none is forgotten too early |
| `readable` | a version that runs on any shard reads every value on any shard |
| `startable` | the versions in the records read all the data, and can write what they are told to |
| `revocable` | a candidate can go at any moment |

`readable` has one exception. While a version without a way back spreads, a shard that has not heard
of it yet may meet a value it cannot read. The number tells it so, and the call fails.

## Rules behind this

- **The records keep the formats that may be in the data**, not a list of changes that are done.
  Going back to an old version writes old values again, and a mark that says "done" would miss them.
- **A candidate that was withdrawn also holds up the switch**, until every shard dropped it. The
  model found this one: the old version was a candidate beside the new one, was withdrawn, and still
  ran on one shard while another began to write format 2.
- **After a change, a shard notes all its keys as not looked at.** Keys that come from another shard
  count as not looked at either.
- **A shard takes keys only from a shard whose records are not newer than its own.** Otherwise it
  could write an old value where all had been rewritten and reported.
- **A key in a transaction that is not decided waits.** The transaction may still write an old value.
- **A shard refuses a value in another format than its own** from a call on another shard. That call
  runs again.

With these rules, what a shard reported stays true, however late the report comes.

## What it leaves out

- The keys here are those of the space, and the shards that count cover all of them. A shard without
  keys runs no calls.
- A rewrite that fails stops the change, and the app runs on. A new version mends it.
- Rewriting a value and calling the app are single steps here. Both run inside one log entry.
- How a candidate is judged is another question than when it may run.
- The first run of an app is in [`setup`](../setup/README.md).
