# Getting a node

`oleaph` is one program. It runs a node, and it is also the command line client. Get it in one of
two ways, and check with `oleaph --version`.

> [!WARNING]
> Every release so far is a trial version. File formats change without a migration, and nobody
> outside the project has audited it. Do not keep data in it that you cannot lose.

## Download it

Look at the [releases](https://github.com/perforate-org/oleaph/releases). If one named _Oleaph DB_
is there, download the archive for your system. If none is, [build it](#build-it).

| System | Archive ends with |
| --- | --- |
| Linux on x64, glibc 2.28 or later | `x86_64-unknown-linux-gnu.tar.gz` |
| Linux on arm64, glibc 2.28 or later | `aarch64-unknown-linux-gnu.tar.gz` |
| macOS 11 or later on Apple silicon | `aarch64-apple-darwin.tar.gz` |
| macOS 11 or later on Intel | `x86_64-apple-darwin.tar.gz` |
| Windows on x64 or arm64 | `x86_64-pc-windows-msvc.tar.gz` |

Then unpack it. The program needs nothing else, so you can put it anywhere.

```sh
tar xzf oleaph-*.tar.gz
cd oleaph-*/
./oleaph --version
```

- The [GitHub CLI](https://cli.github.com) checks that this repository's workflow built an archive:
  `gh attestation verify <archive> --repo perforate-org/oleaph`. `SHA256SUMS`, beside the archives,
  has their checksums.
- The program is not signed for macOS or Windows. If a browser downloaded it, macOS refuses to run
  it until you type `xattr -d com.apple.quarantine oleaph`, and Windows asks first.
- On Alpine, whose C library is another, build it.
- [Daemons](daemons.md) run on Linux and macOS.

## Build it

You need Git, a C compiler and Rust, which `rustup` sets up as this repository asks. The first build
takes a while.

```sh
git clone https://github.com/perforate-org/oleaph
cd oleaph
cargo build --release -p oleaph-node
target/release/oleaph --version
```

A node built so runs without its [console in a browser](browser.md#open-it), whose page is made
before.

## Run one node for a program

A program that uses the [TypeScript](../crates/access/napi/README.md) or the
[Python](../crates/access/python/README.md) client proves who it is with a key. The node has to be
told that key, and the program the node's URL:

```sh
CLIENT=$(oleaph key data/client)  # makes the program's key, and prints the public half
oleaph run --id 1 --dir data/node --listen 127.0.0.1:7001 --client "$CLIENT" --found
```

The node is up once it says `ready at oleaph://…`, and stops when you type `quit`. To start it
again, leave out `--found`, which makes a new cluster. Give the program that URL and its key in the
environment, from another terminal:

```sh
export OLEAPH_URL=$(oleaph key data/node --url 127.0.0.1:7001)  # the URL that the node said
export OLEAPH_KEY=$(oleaph key data/client --secret)            # a secret: keep it as one
```

The clients' pages start with such a program. For a node on another machine, name the host in
`--url` as the program finds it, as in `db.example:7001`. The id in the URL is of the node's key,
so no other machine can answer in its place.

Then [run three nodes](cluster.md), which go on when one stops.

## Which versions go together

Nodes talk to each other only if the first two numbers of their versions are the same. That goes for
the `oleaph` command too where it manages nodes. Clients have a version of their own for what they
say, and talk to every node that knows it, whatever the version of the node. So a program goes on
with the client it was built with as the nodes change, and the notes of a release say when nodes no
longer know an older one. A trial version, such as `0.1.0-alpha.1`, talks only to the very same one.
Otherwise a client fails with `incompatible-release`.

What a node keeps goes by its first two numbers too. A node refuses a directory, a backup or an
archive that another version wrote, unless the two go together in this way. An archive [has the
program](backup.md#restore-what-another-release-wrote) that does read it. Before 0.1.0 there is no
way to take data from one trial version to the next: start the new version on an empty directory,
with an archive of its own.

From 0.1.0 on, [try a new release on the archive](backup.md#try-a-new-release-on-the-archive) before
you update the nodes.
