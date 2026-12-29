# `setup`: the first run of an app

Does the setup of an app run exactly once, and before anything else of the app?

An app may have a setup. It writes the first data and starts the jobs that run at intervals. The
keys of an app may be on many shards, which learn of the app at different times.

The model is [`setup.qnt`](setup.qnt).

## How it works

- An installed app is first _starting_. No shard takes its calls yet.
- One key beside the app's area is the _mark_. The shard that holds it runs the setup, and writes the
  mark together with the setup's data. The app runs on that shard from then on.
- The leader of that shard reports what came of the setup. If it worked, the app runs everywhere. If
  it failed, nothing of it was written, and the app is not installed.

## Where the code is

| In the model | In the code |
| --- | --- |
| `runs` | `change_apps` in `crates/storage/src/state/holding.rs` |
| `log`, `report` | `crates/node/src/chores/install.rs` |
| `install`, `hear` | `begin` and `settle` in `crates/meta/src/apps/data/starting.rs` |
| the controller of a committee's space | `crates/access/client/src/direct/installs.rs` |

## What it checks

| Invariant | Meaning |
| --- | --- |
| `once` | the setup writes its data once, however often the app is installed |
| `marked` | the mark says that it did, and only then |
| `ready` | no call of the app runs before |
| `refused` | an app whose setup did not work does not run |

## Rules behind this

- **The mark moves with the app's data.** It lies right before the first key of the app's area, and
  goes to another shard with it. It stays when the app is uninstalled. Installing the app again does
  not run the setup again.
- **A failure writes nothing.** So the setup may be tried again at any time, by the same install or
  by the next.
- **The meta shard takes only reports of the install that is under way.** A shard may see records
  late. That starts the app again and runs no setup, as the mark is set.

## What it leaves out

- Erasing the data of an app that stood in for a pull request. The mark goes with it, and has to go
  first: an app installed over what is left then runs its setup.
- An app without a setup. It gets its mark all the same, so that a setup added later does not run
  over its data.
- A Byzantine fault tolerant space. It has no meta shard. Its controller has the shard that holds the
  mark install the app first, and tells the others once that worked.
- Changes to the format of the data are in [`shapes`](../shapes/README.md).
