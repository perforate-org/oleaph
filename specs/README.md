# Specifications

This directory holds models of Oleaph's protocols, written in [Quint](https://quint-lang.org/). A
model says what each node may do, and what must stay true whatever happens. Tools then try many
orders of events, with late, lost and repeated messages, crashes, and nodes that lie, and look for
one that breaks a rule.

The other checks cover less at once but go deeper. The [Verus proofs](../verus/README.md) and the
Kani proofs in the code are about single functions. A specification is about several machines
together.

## The specifications

Each directory has a page that says what is checked, what is not, and which code it models. Start
there, then read the `.qnt` file: its opening comment describes the model in full.

### Agreement among the replicas of a shard

| Specification | Question |
| --- | --- |
| [`raft`](raft/README.md) | Do the replicas of a `cft` shard agree on one log, and never lose a committed write? |
| [`curp`](curp/README.md) | Can a `cft` write be complete after one round trip, before the log commits it? |
| [`early`](early/README.md) | When may a leader answer a write before a majority has it? |
| [`alike`](alike/README.md) | Do the replicas of a `cft` shard find one that went wrong, and never stop one that did not? |
| [`levels`](levels/README.md) | Can the nodes of a `cft` shard change to a new release one by one, and back, and do each command alike? |
| [`dag`](dag/README.md) | Do the honest members of a `bft` shard agree, though some members lie, and do they always go on to decide? |
| [`attest`](attest/README.md) | When can a client believe what one `bft` member says about the shard's state? |
| [`tenure`](tenure/README.md) | Can keys stolen from an old `bft` committee be used to rewrite history? |
| [`settle`](settle/README.md) | Can a `bft` member that fell behind always get what it is missing? |
| [`consent`](consent/README.md) | Does a change of a `bft` committee always complete, though some members lie and others are far away? |
| [`beacon`](beacon/README.md) | Can the committee of a `bft` shard draw random values that nobody knows before the calls that use them have their place? |
| [`recount`](recount/README.md) | Can an app of a `bft` shard believe what a model wrote, though some members lie? |

### Transactions and reads across shards

| Specification | Question |
| --- | --- |
| [`txn`](txn/README.md) | Do transactions across shards commit everywhere or nowhere, as if run one at a time? |
| [`collect`](collect/README.md) | When can shards forget how a transaction was decided? |
| [`glance`](glance/README.md) | Does a plain read return the newest value while transactions are finishing? |
| [`snapshot`](snapshot/README.md) | Does a read of a past moment see one consistent state across shards? |
| [`changes`](changes/README.md) | Is one who follows a space told all that changes in it, though its shards split? |
| [`live`](live/README.md) | Is an answer that a page keeps on showing still the one that a read would give? |

### Graphs, tables, locks and permissions

| Specification | Question |
| --- | --- |
| [`edges`](edges/README.md) | Do both ends of an edge between two shards always match? |
| [`numbers`](numbers/README.md) | Does a new vertex on another shard get the number the app was told? |
| [`halves`](halves/README.md) | Does every vertex keep its ID when its graph is split, and no other take it? |
| [`indexes`](indexes/README.md) | Does an index give the same answer as reading every vertex? |
| [`tables`](tables/README.md) | Does every row follow its table's declaration while nodes hold old catalogs? |
| [`references`](references/README.md) | Does a foreign key always name a row that exists? |
| [`grants`](grants/README.md) | Does anyone see or change data they were not allowed to? |
| [`locks`](locks/README.md) | Do connections to different nodes ever hold the same `pg_advisory_lock` at once? |
| [`notices`](notices/README.md) | On a `bft` space, does everyone who listens hear only what committed transactions said, in one order? |
| [`signin`](signin/README.md) | Can an app vouch for who someone is, and no one speak as someone else? |

### Moving data and spaces

| Specification | Question |
| --- | --- |
| [`handover`](handover/README.md) | Can one shard hand a range of keys to another while both keep working? |
| [`convey`](convey/README.md) | Do handovers and splits of `bft` shards stay in step with the registry? |
| [`move`](move/README.md) | Can keys move from a `cft` shard to `bft` shards without losing a write? |
| [`import`](import/README.md) | Does an import into a `bft` shard land whole or not at all? |
| [`registry`](registry/README.md) | Can the record of who runs each shard be changed only by those allowed to? |
| [`tenants`](tenants/README.md) | Can many spaces share a shard without affecting each other? |
| [`founding`](founding/README.md) | Can a `bft` shard have another started on its nodes, with a committee that is its own? |
| [`leaving`](leaving/README.md) | Can a space be written to while it moves, without losing a write? |
| [`restoring`](restoring/README.md) | Can a shared shard go on from an archive, without losing a space or writing to it in two places? |

### Disks

| Specification | Question |
| --- | --- |
| [`seeds`](seeds/README.md) | Can a new shard answer before its first state is on disk, and lose nothing in a crash? |
| [`stores`](stores/README.md) | Do a replica's keys and graph come back as of the same moment after a power loss? |
| [`images`](images/README.md) | Does a replica that takes its leader's state in pieces, over an older one, end up with just that? |

### Apps

| Specification | Question |
| --- | --- |
| [`ahead`](ahead/README.md) | Does an app's call across `bft` shards run once, even if its coordinator lies? |
| [`messages`](messages/README.md) | Is a message between apps handled at most once? |
| [`letters`](letters/README.md) | Is that still true between `bft` shards, when whoever carries the message lies? |
| [`calls`](calls/README.md) | Does an app run each call of a daemon once, when the daemon's machine may stop at any moment? |
| [`mailbox`](mailbox/README.md) | Is what an app asks of a daemon done once, in order, and never lost? |
| [`publish`](publish/README.md) | Can a CI job put a new version of an app without keeping a key? |
| [`payments`](payments/README.md) | When an app awaits a payment, does what it read stay as it was until it is done? |
| [`pages`](pages/README.md) | Is a cached page ever older than what the visitor should see? |
| [`results`](results/README.md) | Is a kept result of an app's function ever not what the function would come to? |
| [`rollout`](rollout/README.md) | Can a new version go to some people first, and be stopped, while nodes know different things? |
| [`disuse`](disuse/README.md) | When can the body of an old version of an app be deleted? |
| [`setup`](setup/README.md) | Does the setup of an app run exactly once, before anything else of the app? |
| [`shapes`](shapes/README.md) | Can an app change the format of its data while it runs, with a way back? |

### Files

| Specification | Question |
| --- | --- |
| [`mend`](mend/README.md) | Do enough copies of a file remain as replicas move? |
| [`pieces`](pieces/README.md) | Is that still true for files kept in erasure-coded pieces? |
| [`audit`](audit/README.md) | Are nodes that lost their pieces found, without blaming those that repair them? |
| [`keeping`](keeping/README.md) | Can a bucket be restored from its copies elsewhere, while old copies are removed? |

`itf/` is not a specification. It is the Rust crate `oleaph-itf`, which reads recorded runs of a
model so that tests can replay them against the code.

## Words used here

- **Invariant**: a statement that must be true in every state. Each model collects its own in
  `safety`, the one the tools check.
- **Instance**: a model with its sizes filled in, such as four members of which one lies.
- **Scenario**: one written run that must be possible, or must not be. Scenarios show that the model
  can reach the interesting cases.
- **Witness**: a state that random runs must reach. If they never do, the check fails, because the
  runs would prove little.
- **Mutant**: the model with one rule broken on purpose. A scenario must notice each one.
- **Primary**: the shard that decides a transaction across shards. The others follow it.
- **Honest** members follow the protocol. The others may do anything except forge signatures.
- `cft` and `bft` are the two kinds of space, described in
  [Architecture](../docs/architecture.md).

## Run the checks

You need Quint, Java 17 or later for the model checker, and the Rust toolchain to replay runs
against the code.

```sh
npm install -g @informalsystems/quint@0.35.0
specs/check.sh              # every check of every specification
specs/txn/check.sh mutants  # one part of one specification
```

| Part | What it does |
| --- | --- |
| `mutants` | checks types, runs the scenarios, and checks that they notice every mutant |
| `simulate` | checks `safety` in random runs, and looks for the witnesses |
| `replay` | replays random runs against the Rust code (`txn`, `registry`, `raft` and `dag` only) |
| `verify` | checks `safety` in every possible run of a few steps, with Apalache |
| `run` | `mutants`, `simulate` and `replay` |
| `all` | all of the above, and the default |

Environment variables change the sizes. The defaults are 2,000 random runs of 40 steps, 3 steps for
`verify`, and 100 replayed runs of each instance. All of them are listed at the top of
[`common.sh`](common.sh). A few specifications set their own, such as `dag`, which takes fewer but
longer runs.

### When CI runs them

| Event | Checks |
| --- | --- |
| Pull request | `mutants`, `simulate` and `verify` (2 steps) of the specifications it changes; `replay` when it changes the specification or the code replayed |
| Push to `main` | As a pull request, for what changed since the last run that passed, with 3 steps for `verify` |
| Every night | Every check of every specification: `verify` with 3 steps, and `replay` again with 1,000 runs of 80 steps |

A change to the shared scripts counts as a change to every specification. A change to Markdown
counts for none.

When a replay fails at night, CI keeps the runs as an artifact named `traces-<specification>`.

## What the checks do not show

These limits apply to every specification, so the pages do not repeat them.

- **Nothing here is a proof.** Random runs are a sample. `verify` covers every run, but only of a
  few steps.
- **The instances are small**: two or three shards, a few keys, four to nine members.
- **Progress is not checked.** The models show that nothing wrong happens, not that something good
  happens in the end. A few check a part of it, and their pages say so.
- **The code can differ from the model.** Only `txn`, `registry`, `raft` and `dag` are replayed
  against the code. The other pages name the tests that cover the same ground.
- **Cryptography is assumed to work.** Nobody can forge a signature or find two inputs with one
  hash.

## Add or change a specification

A change to a protocol changes its specification in the same pull request.

1. Make a directory with `<name>.qnt`, `check.sh` and `README.md`. Copy a small one, such as
   `collect`. The scripts and CI find it by its `check.sh`.
2. Say in the opening comment of the `.qnt` file what the model covers, what it leaves out, and
   which code it describes.
3. Add a mutant for each rule that matters, and a scenario that notices it.
4. Add a row to the table above. On the page, write what a reader cannot see in the `.qnt` file at a
   glance: the question, the limits, and the tests of the code.

A mutant is a text replacement, so editing a line of the model can break one. `mutants` then says
that the substitution no longer matches.
