# `publish`: new versions of an app from CI

Can a CI job put a new version of an app on a `bft` shard without keeping a key?

A CI service, such as GitHub Actions or GitLab CI, signs a short-lived token for each job. The token
says which repository the job runs for, on what event, and one text the job chose. The controllers
of a space register jobs as publishers of an app, each with a right:

| Right | What the job may do |
| --- | --- |
| `pr` | put versions of a separate app for a pull request, which has data of its own |
| `candidate` | put a version next to the live one, for a controller to make live |
| `live` | make a version live, for everybody at once or for [some people first](../rollout/README.md), or put a candidate |

`crates/crypto/jobs` reads the tokens and says which jobs may publish an app. For `cft` spaces the
meta shard takes them (`crates/meta/src/apps/publications.rs`). The ledger of a `bft` shard does not
yet: for it, the design comes before the code. The model is [`publish.qnt`](publish.qnt).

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
- The data of the apps for pull requests, how tokens are read, and how a version arrives in parts.
- `cft` spaces. They follow the same rules, but trust the leader of the meta shard where a `bft`
  shard asks a quorum.

While more than `f` members cannot reach the service, no new token is accepted.

In `n4live` a push goes live by itself, and in `n4candidate` a controller has to agree. Both have
four members, of which one lies and one is deceived.
