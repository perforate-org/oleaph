# Releasing the clients

`.github/workflows/packages.yml` builds `@oleaph/client` and `@oleaph/data`
for npm and `oleaph` for PyPI, and runs the clients' tests on them installed as
a user would. It runs by hand, on pull requests that change how packages are
made, and on tags `clients-v<version>`. The version is the workspace's, in
`Cargo.toml`.

`@oleaph/client` holds the client once more as WebAssembly, which one job makes
for all platforms and which pages and programs at the edge use.

They run on Linux with glibc 2.28 or newer, on Alpine, and on macOS 11 or
newer and on Windows, all on x64 and arm64.

Nothing has been published. Both packages are marked private, so the registries
refuse them even from a tag.

## Once, before the first release

1. npm: make the organization `oleaph`, which owns the scope `@oleaph`.
2. GitHub: make the environments `npm` and `pypi`, each with a required
   reviewer and limited to tags `clients-v*`.
3. PyPI: add a pending publisher for the project `oleaph`: repository
   `perforate-org/oleaph`, workflow `packages.yml`, environment `pypi`. It does
   not reserve the name.
4. Take out `"private": true` in `napi/package.json` and `data/js/package.json`,
   and the classifier `Private :: Do Not Upload` in `python/pyproject.toml`.
5. npm only stages versions of a package that exists, so the first one is
   published by hand: run the workflow by hand, download its artifact
   `tarballs`, and `npm publish --access public` each, `oleaph-client-<version>`
   last.
6. npm: in the settings of each package, trust the same workflow with the
   environment `npm`, for staged publishing only.

## Each release

1. Raise the version in `Cargo.toml` and merge, and release [the
   node](../node/RELEASING.md), which the packages' READMEs lead to. Nodes and
   clients talk only when both are `0.1.x`, say, or the same trial, as `ALPN` in
   `../net/src/tls.rs` has it. Raise the last number alone only if nothing
   that they say to one another changed: the clients of the last release still
   pass their tests on the new node.
2. Push the tag `clients-v<version>` and approve both environments.
3. Approve the staged packages on npm, `@oleaph/client` last.
