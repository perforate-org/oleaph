# `setup`: the first run of an app

Does the setup of an app run exactly once, and before anything else of the app?

An app may have a setup. It writes the first data and starts the jobs that run at intervals. The
keys of an app may be on many shards, which learn of the app at different times.

This is a design. The code does not do it yet. The model is [`setup.qnt`](setup.qnt).

## How it works

- An installed app is first _starting_. No shard takes its calls yet.
- One key of the app's area is the _mark_. The shard that holds it runs the setup, and writes the
  mark together with the setup's data.
- That shard reports what the mark says. If the setup worked, the app runs. If it failed, nothing of
  it was written, and the app is not installed.

## What it checks

| Invariant | Meaning |
| --- | --- |
| `once` | the setup writes its data once, however often the app is installed |
| `marked` | the mark says that it did, and only then |
| `ready` | no call of the app runs before |
| `refused` | an app whose setup did not work does not run |

## Rules behind this

- **The mark is part of the app's data.** It moves to another shard with the keys around it, and it
  stays when the app is uninstalled. Installing the app again does not run the setup again.
- **A failure counts for one install.** The mark names the change of the records it was for, so the
  next install tries again, and the same one does not.
- **A shard skips records that are not newer than its own**, and the meta shard takes only reports of
  the install that is under way.

## What it leaves out

- Erasing the data of an app that stood in for a pull request. The mark goes with it, and has to go
  first: an app installed over what is left then runs its setup.
- An app without a setup. It gets its mark all the same, so that a setup added later does not run
  over its data.
- Changes to the format of the data are in [`shapes`](../shapes/README.md).
