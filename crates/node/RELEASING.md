# Releasing the node

`.github/workflows/node.yml` builds `oleaph` for Linux, macOS and Windows,
packs it with its licenses (`pack.sh`), and runs each archive on another
machine (`try-archive.sh`). It runs by hand, on pull requests that change how
this is done, and on tags `node-v<version>`. The version is the workspace's, in
`Cargo.toml`.

A tag also records what the nodes of the tests do (`.github/recordings.sh`) and
adds it to the draft as `recordings.tar.zst`. From then on CI has every change
play the recordings of the last release again, unless that was a trial version:
each entry has to come to the same. So leave the file in the draft.

Nothing has been released. A tag only drafts a release, which nobody but the
maintainers sees until one of them publishes it.

## Once, before the first release

1. GitHub: turn on immutable releases for the repository, so that what was
   published stays as it is.
2. GitHub: let only maintainers push tags `node-v*`.

## Each release

A client talks only to nodes of its own release, so release the node first, and
then [the clients](../access/RELEASING.md) of the same version.

1. Raise the version in `Cargo.toml` and merge. Try it first: run the workflow
   by hand.
2. Push the tag `node-v<version>`.
3. In the draft that the workflow made, write what changed, above all what a
   user has to do about data of the release before, and publish it.
4. After the first: take out of `README.md` that there are no binaries.
