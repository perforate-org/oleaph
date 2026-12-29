# `publish`: new versions of an app from CI

Can a CI job put a new version of an app on a `bft` shard without keeping a key?

A CI service, such as GitHub Actions or GitLab CI, signs a short-lived token for each job. The token
says which repository the job runs for, on what event, and one text the job chose. The controllers
of a space register jobs as publishers of an app, each with a right:

| Right | What the job may do |
| --- | --- |
| `pr` | put versions of a separate app for a pull request, which has data of its own, or close it |
| `candidate` | put a version next to the live one, for a controller to make live |
| `live` | make a version live, for everybody at once or for [some people first](../rollout/README.md), or put a candidate |

`crates/crypto/jobs` reads the tokens and says which jobs may publish an app. For `cft` spaces the
meta shard takes them (`crates/meta/src/apps/publications.rs`). A `bft` shard takes them in its
ledger (`crates/replication/bft/src/replica/rules/apps/versions/publishing.rs`). A node passes
what a job sends on to the shards (`crates/access/client/src/direct/installs/bearer.rs`). The
model is [`publish.qnt`](publish.qnt).

## How it works

- **A token is good for one request.** The text the job chose is the hash of all it asks for: the
  app, the right, the version, and how many changes of the live version came before. Whoever steals
  the token can only ask for the same thing.
- **The members agree on the service's keys.** Each member looks at the service's list of keys and
  says in the ledger what it saw. A key counts only while a quorum saw it recently.
- **The ledger takes the token first, and the version after it.** When the version is all there, the
  ledger checks again that the publisher is still registered, and that a version to go live still
  comes after the change it named.
- **A change by hand needs a controller's signature**, also for one exact change. This covers making
  a candidate live and going back to an earlier version.
- **A shard that missed changes catches up on a controller's word.** A space may have several
  shards, and an install that failed on the way reached some of them only. The controller names the
  largest number of changes that any shard tells. A shard that counted fewer takes it, and counts on
  from there. A job's request never does this. The model has one shard, so it does not show this.

- **A version for some people first counts as a change when it begins, and when it is stopped.** So
  a late push does not bring back what was stopped. It does not count when everybody has it: a push
  made in the meantime knew of it.

## What it checks

| Invariant | Meaning |
| --- | --- |
| `clean` | the live version and the candidates were all built from a push to the repository |
| `approved` | where a push may only put candidates, only a controller changes the live version |
| `meant` | a change applies only right after the changes that whoever asked for it knew of |
| `standing` | a publisher that was removed changes the live version no more, not even with a request it had begun |
| `once` | a token puts one thing in place, once, and it is what the job asked for |
| `keysOwn` | no key counts that anybody but the service may have |

`meant` is why a request names the number of changes and not the version it replaces. Suppose a
controller goes back to version 1 while a push made for version 1 is still on its way. The live
version is the one the push expects, but the push must not undo the controller's change.

## What a pull request leaves behind

The second model, [`stand_ins.qnt`](stand_ins.qnt), asks when a shard may erase the data of the app
for a pull request. That app, such as `shop-pr-12`, goes with all it kept when the pull request is
closed, or when no job has put a version of it for `Lasts` ticks. The node that leads the shard goes
by its own copy of the records and by its own clock, and both may be late. It must not erase the data
of an app that an administrator has since installed under the same name.

- **A shard erases the data only for `Erasing` ticks** after the app's end. Later it only uninstalls
  the app.
- **The name stays taken for `Taken` ticks**, which is longer than any copy of the records is late.

`safety` says that data is never erased while an app in its own right has the name. The code is in
`crates/meta/src/apps/data/stand_ins.rs` and `crates/node/src/chores/install.rs`. A node there also
asks the leader of the meta shard before it erases anything, so its copy is late by one question at
most.

### Where the ledger itself knows

A `bft` shard has no copy that is late: its own ledger says which apps stand in for others. It
removes one, then erases a batch of keys at each height, and the name is free once all are gone. The
third model, [`ledgers.qnt`](ledgers.qnt), is of a space with two shards. Each hears of an end, and
of an administrator's installs, for itself. When the keys of the two come together:

- **An app in its own right on either is one from then on**, and no more a stand-in.
- **A stand-in on both lasts as long as on the shard where it lasts longer.**

Here `safety` says that no data is erased while an app in its own right has the name, and that what a
stand-in left is never forgotten. The code is in
`crates/replication/bft/src/replica/rules/apps/versions/publishing/stand_ins.rs`.

## What it assumes

- The service signs only what is true. After it takes a key off its list, nobody else has the key
  for another `Fresh` ticks.
- A job for a push asks for what was built from that push. Jobs for pull requests, for forks and of
  other repositories may ask for anything.
- Another repository can take over a repository's name, but not its number.
- At most `f` members lie, and at most `f` more are shown a false list of keys.

## What it leaves out

- A build that was poisoned, for example by a dependency. It counts as built from the push. Only a
  person who looks at the candidate can stop it.
- How tokens are read, and how a version arrives in parts.
- What is left when no node led the shard while the data was to be erased. It stays, and an app that
  gets the name later finds it.
- `cft` spaces. They follow the same rules, but trust the leader of the meta shard where a `bft`
  shard asks a quorum.

While more than `f` members cannot reach the service, no new token is accepted.

In `n4live` a push goes live by itself, and in `n4candidate` a controller has to agree. Both have
four members, of which one lies and one is deceived.
