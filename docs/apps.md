# Oleaph Apps

An app is a Wasm component, written in [JavaScript](../crates/procedures/js/README.md), in
[Go](../crates/procedures/go/README.md) or in Rust with
[`oleaph-procedure`](../crates/procedures/guest), that a space holds. Its procedures run inside the
database, next to the data. A call that writes runs on every replica alike, as part of applying the
write. [What an app keeps](app-data.md) shows the types it keeps its data in.

## Install an app

In a `cft` space the operator installs apps from the console:

```text
install default shop shop.wasm    # install, or replace with another version
config default shop shop.json     # what its setup is told, before the first `install`
try default shop new.wasm         # keep another version beside the one that runs
switch default shop 1a2b3c4d5e6f  # run a version that is kept, by the 12 digits `try` and `apps` show
rollback default shop             # run the version before
uninstall default shop
apps                              # what every space has installed, with its limits
```

Clients whose keys the console's `controllers <name> <key>…` lists can do the same from elsewhere,
with `oleaph apps`. In a `bft` space, those are the ones that the `controller <principal>`
lines of its [charter](bft.md) name:

```sh
oleaph apps --dir me --charter ledger.charter --space ledger install shop shop.wasm
```

Every member of the committee compiles the new version ahead of time, and all switch at the same
height. The old version answers until then.

An app is sent and kept in parts, cut where its large sections start and end and at every 1 MiB.
Apps built on the same engine, as all JavaScript apps are, share the parts that hold it: they are
kept once, and only the parts that the space does not have yet are sent, packed with Brotli.
Where the version before has another part in the same place, the new one is packed over it, so that
a version that changes little is little to send and to keep.

Apps in Go share the standard library instead: a node compiles it once, and then only what is each
app's own.

### Set an app up once

An app may have a setup, which writes the data that it starts with. It runs when a space installs
the app for the first time, before the first call. For an app in JavaScript:

```ts
import { db, defineData, defineMap, t } from "@oleaph/app";

const settings = defineMap("settings", t.text, t.text);

defineData<{ currency: string }>({
  setup(config) {
    db.put(settings, "currency", config.currency);
  },
});
```

In Go:

```go
type Config struct {
    Currency string `json:"currency"`
}

oleaph.Setup(func(c Config) error {
    settings.Put("currency", c.Currency)
    return nil
})
```

In Rust it is [`Procedures::setup`](../crates/procedures/guest/src/kept/data/setup.rs).

What differs from one space to another goes in a config, as JSON of up to 64 KiB. Say it before the
app is installed: with `config default shop shop.json` on the console, with
`oleaph apps … config shop shop.json`, or in the `oleaph.toml` of the project, which `oleaph deploy`
reads:

```toml
[deploy.shop.setup]
currency = "JPY"
```

- The setup runs once. A new version does not run it again, nor does the same app when it is
  uninstalled and installed again, as its data stays.
- When it fails, the app is not installed, and nothing that it wrote is kept. `oleaph deploy` and
  `oleaph apps` say why, and so does `apps` on the console. Change the app or the config, and install
  it again.
- What it prints is in [the logs of the app](#read-its-logs), as `setup`.
- It has the fuel and the memory of one call. It writes the app's own data, and the graph if the app
  is granted that.
- The config is no place for a secret: whoever may read the space's records can read it.
- A CI job sends no config, and does not wait for the setup. Say the config once on the console or
  with `oleaph apps`, which tells how the setup went too. The app for a
  [pull request](#show-a-pull-request) is set up with the config of the app itself. In a `bft` space
  its job says why that failed, if it did.

### Change the data an app keeps

A new version of an app may keep its data in another format than the one before. Say a customer had
a first and a last name, and now has one full name:

```ts
import { change, defineData, defineMap, t } from "@oleaph/app";

type Before = { first: string; last: string };
type Customer = { name: string };

const customers = defineMap("customers", t.text, t.json<Customer>());

defineData({
  migrations: {
    2: change(customers, {
      up: ({ first, last }: Before): Customer => ({ name: `${first} ${last}` }),
      down: ({ name }: Customer): Before => ({ first: name, last: "" }),
    }),
  },
});
```

The app's code reads and writes the new format alone. The number names the format that a migration
leads to. The data starts in format 1, so the first migration is 2, the next one 3, and so on.

You install the new version like any other. The app keeps running, and Oleaph does the rest:

1. While the version before may still run on a shard, the new one writes with `down`, so that both can
   read all that is there.
2. Once every shard runs the new version, it writes the new format.
3. Each shard then rewrites its old values with `up`, some at a time between the calls. A call that
   reads one of them before that gets it from `up`.

| Migration | What it does |
| --- | --- |
| `change(data, { up, down })` | gives the values of a map, a cell, a journal or a queue another format |
| `change(volume, { up })` | gives the bytes of a [volume](#change-what-a-volume-holds) another layout |
| `each(map, (key, value, place) => …)` | runs for each value that was there before, for example to fill a second map |
| `once(() => …)` | runs once for the space, on the shard that holds the app's first key |
| `upgrade(data, version)` | brings a [type of your own](app-data.md#change-what-a-type-keeps) to a version of it |
| `settled(data)` | takes the place of a migration whose code you removed, once no old value is left |

In Go, `main` says them. If there is no way back, `down` is `nil`:

```go
oleaph.Migrate(oleaph.Migrations{
    2: oleaph.Change(customers,
        func(c Before) Customer { return Customer{Name: c.First + " " + c.Last} },
        func(c Customer) Before { return Before{First: c.Name} }),
    3: oleaph.Each(customers, func(id string, c Customer, at oleaph.Place) { byName.Put(c.Name, id) }),
})
```

`oleaph.ChangeVolume`, `oleaph.EachCell`, `oleaph.Once`, `oleaph.Upgrade` and `oleaph.Settled` are the
others. In Rust it is
[`Procedures::migrations`](../crates/procedures/guest/src/kept/data/migrations.rs).

`migrations <space> <app>` at the console, or `oleaph apps … migrations <app>` as a controller, tells
how far the shards are. Here one of two is done:

```text
writes 2
holds 1 2
s3 done
s4 rewrites
```

- **To go back**, use `switch` or `rollback` as [below](#try-a-version-and-go-back). If the data is
  already in a format that the older version cannot read, the shards first rewrite it with `down`, and
  then change the version.
- **Without `down` there is no way back**: the new version cannot write what the one before reads. So
  installing it is refused at first, with a reason that names the format the data would leave. To go
  on all the same, name that format: `oleaph deploy shop --leaving 1`, or
  `install <space> <app> <file> leaving 1` at the console. The number holds for this change alone.
- **When a migration throws**, that shard stops rewriting and `migrations` tells the key and the
  reason. The app keeps running. Install a version that handles the value, and it goes on.
- **A version that cannot read all the data is refused**, for example one that lacks a migration. Remove
  the code of a migration only after `migrations` tells that no older format is left, and put
  `settled` in its place.
- **A map or a cell split with `of`** ([as a set is](app-data.md#set)) needs one migration for all its
  parts, as does one in plots. Name any of them: `change(views.of("any"), …)` is of every page's.
  `place.of` (`at.Of()` in Go) tells `each` which part a value is of, for example `["lobby"]`.
- What `each` writes must be on the shard of the value, as keys of the same plot are.
- A record of a journal or a queue keeps its number. One that is removed after a time still is then.
- The vertices and edges of a graph have no migrations: have the new version read both forms.

#### Change what a volume holds

Only the app knows how the bytes of a [volume](app-data.md#volume) hang together. So `up` gets the
whole volume, and changes it in place. Say it holds a count of 4 bytes, which is to have 8:

```ts
change(count, {
  up(volume) {
    const before = new DataView(volume.read(0, 4).buffer).getUint32(0);
    const after = new DataView(new ArrayBuffer(8));
    after.setBigUint64(0, BigInt(before));
    volume.write(0, new Uint8Array(after.buffer));
  },
});
```

In Go it is `oleaph.ChangeVolume(count, up)`, and in Rust
[`Volume::rewrite`](../crates/procedures/guest/src/kept/volume.rs).

- There is no way back, so the version is installed as one without `down` is.
- The volume is to end within its first 16 MiB. `up` changes it in memory, in one call, and all of it
  is then written at once. To change a larger one, keep in its first bytes how far the app came, and
  change some of it in each call.
- `up` has the fuel and the memory of that call, as [every call](#limits) does. In JavaScript, read
  and write many pages at once: a `read` or a `write` of each page alone costs several times as much.

## Deploy a site

A site is an app and the files it answers from. A framework's build leaves both in one folder, as
the [Astro adapter](https://github.com/perforate-org/oleaph-front) does, and one command puts them
in place, from any machine whose key controls the space's apps:

```sh
astro build
oleaph deploy shop --dir me --charter ledger.charter --space ledger
oleaph deploy shop --preview --dir me --charter ledger.charter --space ledger
```

- The files go to a bucket of [Oleaph Storage](storage.md) first, which is made if it is not there,
  and only then does the app change. Files that are there already are not sent again. It needs no
  access key of S3.
- Files that compress are kept in Brotli too, and next to a script or a style that replaces one of
  the last four versions, what changed since that one. Browsers get the smallest form they read.
- `--preview` leaves the version that runs, and keeps the new one beside it to
  [try](#try-a-version-and-go-back).
- The files of a version stay while the space keeps it, and for a day more. Then the next
  deploy removes them.
- Several deploys may go to one bucket at once.

The folder is `dist/oleaph`, or the one that `--from` names. Another framework can leave the same:

| Path | What it holds |
| --- | --- |
| `app.wasm` | the app |
| `files/<sha256><extension>` | the files, each named by the SHA-256 of its content in lowercase hexadecimal, and an extension such as `.js` |
| `app.json` | `{"format": 1, "bucket": "site", "families": {"/page.*.js": ["<file>"]}}` |

`bucket` is the one that the app [answers from](#files-from-oleaph-storage). An app without files
needs neither it nor `files`. `families` is optional: it says which files take each other's place
from one version to the next. Every file is checked against its name before anything is sent, and
links are not followed.

## Let a CI service publish an app

The operator or a controller says which jobs of GitHub Actions or GitLab CI may put versions of an
app; in a `bft` space, a controller with `oleaph apps`. The jobs need no key: the service signs a
token that says which job it is.

```text
publishers default                    # who may, a line each: the number, the app and the publisher
publishers default add shop github https://token.actions.githubusercontent.com 1296269 583231 .github/workflows/deploy.yml live branch:main
publishers default add shop bucket:site github …    # one whose versions have files, for the bucket `site`
publishers default remove 8d5e…       # by the number
```

A publisher is the service, the URL that its tokens name, the numbers of the repository and of its
owner, the workflow's file, and what its jobs may do:

| Right | What its jobs may do |
| --- | --- |
| `pr` | show the version of a pull request, on data of its own |
| `candidate <source>` | put a version next to the live one, for a controller to make live |
| `live <source>` | make a version live |

`<source>` is the code that counts: `branch:<name>`, `tags` or `environment:<name>`. The numbers do
not change when a repository is renamed, and nobody gets them by taking a name that has become free:
`gh api repos/<owner>/<repository> --jq '.id, .owner.id'` prints both.

Uninstalling an app removes its publishers. For a space that shares its shard with others, see [what
differs](shared-shards.md#run-apps).

Any node of the cluster that runs with `--http` then takes versions of the app from those jobs. The
address has to be reachable from where the jobs run, over HTTPS, and the node has to reach the
service to read its public keys. The job deploys the [folder](#deploy-a-site) that its build left,
with the number that `publishers` told. Where to is in `oleaph.toml`, at the top of the repository:

```toml
[deploy.shop]
to = "https://db.example"
publisher = "8d5e…"
pr-publisher = "41c0…"  # for pull requests, if they are shown
space = "default"       # unless it is another
from = "dist/oleaph"    # unless it is another
```

```sh
oleaph deploy shop
```

Nothing in the file is secret. `--to`, `--publisher`, `--space` and `--from` say the same on the
command line, and `--preview` works as it does with a key.

In GitHub Actions the job needs the permission `id-token: write`. Give it to a job of its own, which
runs nothing from the repository or its packages, so that none of them can ask for a token. It
installs `oleaph` before it checks the repository out, whose settings cargo would read:

```yaml
on:
  push:
    branches: [main]
permissions:
  contents: read
jobs:
  build:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v6
      - run: npm ci && npx astro build
      - uses: actions/upload-artifact@v6
        with:
          name: built
          path: dist/oleaph
  deploy:
    needs: build
    runs-on: ubuntu-latest
    permissions:
      contents: read
      id-token: write
    steps:
      - run: cargo install --locked --git https://github.com/perforate-org/oleaph oleaph-node
      - uses: actions/checkout@v6
      - uses: actions/download-artifact@v7
        with:
          name: built
          path: dist/oleaph
      - run: oleaph deploy shop
```

GitLab signs the token before a job starts, so the job before it tells what the token is to be for:

```yaml
build:
  script:
    - npm ci && npx astro build
    - audience=$(oleaph deploy shop --audience)
    - echo "OLEAPH_AUDIENCE=$audience" > audience.env
  artifacts:
    paths: [dist/oleaph]
    reports:
      dotenv: audience.env
deploy:
  needs: [build]
  rules:
    - if: $CI_COMMIT_BRANCH == "main"
  id_tokens:
    OLEAPH_TOKEN:
      aud: $OLEAPH_AUDIENCE
  script:
    - oleaph deploy shop
```

A GitLab of your own works like gitlab.com. If its certificate is from an authority of your own too,
start the nodes with `--http-publish-ca <pem>`, a file with that authority's certificate.

### Publish from a machine of your own

A machine that no service signs for, such as your own CI,
has a key of its own. The first line makes it in `<dir>`, if there is none, and prints its principal,
which the publisher names:

```sh
oleaph key <dir> --publisher
```

```text
publishers default add shop key <principal> live
```

```sh
oleaph deploy shop --key <dir>
```

The right is `pr`, `candidate` or `live`, as for a job but with no source: which branches go where is
up to whoever runs the machine. The key does nothing else in the cluster, and stays on the machine:
it signs a token for one version and its files, good for 10 minutes. Whoever gets hold of it can do
what the publisher may until `publishers <space> remove` ends that.

What the [history](#see-who-published-what) says of the repository, the branch and the commit is the
machine's word. It reads them from the checkout that it runs in, or takes them from `--repository
<name>` and `--branch <name>`.

### Follow a branch

A machine can also look after a branch by itself, at any server that speaks git, such as a
[Twigpine](https://github.com/Twigpine/node) node, Forgejo or a folder of its own. It has a [key of
its own](#publish-from-a-machine-of-your-own), and `oleaph.toml` in the repository says where the app
goes:

```sh
oleaph follow shop --key /var/lib/oleaph/key --repository https://node.example/<owner>/shop \
  --folder /var/lib/oleaph/shop -- \
  podman run --rm --volume .:/shop --workdir /shop node:22 sh -c "npm ci && npm run build"
```

It asks the server every minute where the branch is. When that changed, it lays out the files of the
commit in `<folder>/tree`, runs the program after `--` in there, and puts what that leaves in place.
A commit that fails is tried again at longer and longer intervals, up to an hour, and a newer one at
once.

- **Have the build run where it cannot read the key,** as the container above does: it is code that
  others wrote. The folder that it gets has the files of the commit only.
- The machine believes the server. With `--signers <file>` it does not have to: a commit is only put
  in place if one of the SSH keys in the file signed it, and it comes after the last one. The file
  says who may as git's [`allowedSignersFile`][signers] does.
- A version that a controller went back from stays away until there is a new commit.

| Option | What it says | Unless given |
| --- | --- | --- |
| `--branch <name>` | whose commits go to the app | the repository's main branch |
| `--signers <file>` | who may sign them | nobody has to |
| `--preview` | they are kept to try until a controller switches to them | they go live |
| `--settings <file>` | where the app goes, from a file of the machine | the repository's `oleaph.toml` |
| `--every <minutes>` | how often it looks | 1 |
| `--once` | it looks once, and tells by its exit status how that went | it goes on |

[signers]: https://git-scm.com/docs/git-config#Documentation/git-config.txt-gpgsshallowedSignersFile

### Publish from Radicle

A Radicle node that runs the [CI broker](https://radicle-ci.liw.fi/) can publish an app each time its
repository changes. `oleaph radicle` is an adapter for the broker. It has another adapter do the
build, and puts what that leaves in place with a [key of its own](#publish-from-a-machine-of-your-own),
which needs a publisher with the right `live`, and one with `pr` to show patches.

The broker takes a program without arguments, so write one that has them:

```sh
#!/bin/sh
exec oleaph radicle shop --key /var/lib/oleaph/key --settings /etc/oleaph/shop.toml \
  -- radicle-ci-ambient
```

```yaml
# The broker's configuration
adapters:
  shop:
    command: /usr/local/bin/publish-shop
triggers:
  - adapter: shop
    filters:
      - !DefaultBranch
      - !PatchCreated
      - !PatchUpdated
```

`shop.toml` says the same as a repository's [`oleaph.toml`](#let-a-ci-service-publish-an-app), with
`from` the folder where the build's result is on this machine. It is not read from the repository, as
anybody can propose a patch to that.

- **Have the build run where it cannot read the key.** It is code that others wrote.
  `radicle-ci-ambient` runs it in a virtual machine, and its `rsync` action brings the result out.
- The result has to be replaced by each build, and the broker must not run two at a time.
- The app gets what the delegates of the repository agree that its default branch is at. Anybody can
  push a branch of that name to the node: such a push is built if the broker's filters let it, but
  not deployed.
- A patch is shown as a [pull request](#show-a-pull-request) is, with a number that the first 13
  digits of its id make. Whose patches are built is for the broker's filters to say, such as
  `AnyDelegate`.

| Option | What it says | Unless given |
| --- | --- | --- |
| `--branch <name>` | whose commits go to the app | the repository's default branch |
| `--preview` | they are kept to try until a controller switches to them | they go live |
| `--storage <dir>` | where the Radicle node keeps its repositories | `$RAD_HOME/storage` or `~/.radicle/storage` |

### See who published what

`history <space> <app>` at the console, or `oleaph apps history <app>` as a controller, tells which
versions an app was given, the newest first:

```text
2026-12-27T22:34:00Z live 3fa85f64a1b2 publisher 8d5e… github https://token.actions.githubusercontent.com 1296269 octocat/shop branch:main 6dcb09b5… 1296 583231
2026-12-26T09:12:41Z switched 0b9c2d7e44f1 operator
```

Each line says when, whether the version was put live, put to be `tried` or `switched` to, which one
it is, and who did it. A version that goes to [some people
first](#give-a-new-version-to-some-people-first) has a line for each share, such as `5%`, and for
when it was `held`, `resumed` or `stopped`, and one that ran while the app was
[`paused`](#pause-an-app) or `unpaused` says so. What it did by itself says `rollout 12/0`: how many
people the new version had failed, and how many the old one. For a job that is the number of its
publisher, then the service, the repository's number and name, the branch, tag or pull request, the
commit, and the numbers of the run and of the account that started it. For a [machine with its own
key](#publish-from-a-machine-of-your-own) it is its principal in place of the service, and what it
says of the repository, the branch and the commit. The last 100 are kept, until the app is
uninstalled.

The shards of a `bft` space keep the last 32 themselves. `oleaph apps history <app>` asks
them, and tells what enough of their members agree on. The [console in a browser](browser.md) shows
what the node that you opened has of it. In a `bft` space, what a version did by itself says
`committee` and what the members found: `onward` for the next step, `failing` when it failed too
many people, and `elsewhere` when another shard had stopped it.

### Link a repository

`oleaph link` does all of the above from a checkout, for the operator or a controller of the space:

```sh
oleaph link shop --to https://db.example --dir <dir> --charter <charter>
```

It asks GitHub or the GitLab which numbers the repository of the remote `origin` has, adds a
publisher for its main branch and one for its pull requests, and writes `oleaph.toml` and the
service's file. Look them over, and commit them.

| Option | What it says | Unless given |
| --- | --- | --- |
| `--repository <url>` | which repository, at github.com or a GitLab | `origin` |
| `--branch <name>` | whose versions go to the app | the main branch |
| `--candidate` | those versions are kept to try until a controller switches to them | so in a `bft` space |
| `--live` | they go live at once | so in a `cft` space |
| `--bucket <name>` | where the files of the versions go | they have none |
| `--build <command>` | what leaves the app in `dist/oleaph`, such as `go tool oleaph-go build . dist/oleaph` | `npm ci && npm run build` |
| `--ca <pem>` | the authority of a GitLab's certificate, if it is your own | |

For a private repository, `GITHUB_TOKEN` or `GITLAB_TOKEN` holds a token that may read it, and
`GITLAB_HOST` names your GitLab: the token goes to no other. It is only used to ask for the numbers.
No file is written over, and a publisher that is there already is not added again.

### Show a pull request

`oleaph deploy shop --pr 12` puts the build in place as an app of its own, `shop-pr-12`, with a URL
and data of its own. `oleaph deploy shop --pr 12 --close` removes that app and what it kept. The
publisher needs only the right `pr`, which changes nothing of the app itself:

```text
publishers default add shop github https://token.actions.githubusercontent.com 1296269 583231 .github/workflows/preview.yml pr
```

```yaml
# .github/workflows/preview.yml
on:
  pull_request:
    types: [opened, synchronize, reopened, closed]
permissions:
  contents: read
concurrency: preview-${{ github.event.number }}
jobs:
  build:
    if: github.event.action != 'closed'
    # as above
  show:
    needs: build
    # as `deploy` above, but for its last step:
      - run: oleaph deploy shop --pr ${{ github.event.number }}
  close:
    if: github.event.action == 'closed'
    runs-on: ubuntu-latest
    permissions:
      contents: read
      id-token: write
    steps:
      - run: cargo install --locked --git https://github.com/perforate-org/oleaph oleaph-node
      - uses: actions/checkout@v6
      - run: oleaph deploy shop --pr ${{ github.event.number }} --close
```

- GitHub gives no token to a pull request from a fork, so those are not shown.
- The app is removed 14 days after its last version if no job closes it. GitLab runs no job when a
  merge request is closed, so there it always goes that way.
- An app has at most 10 of these at a time.
- An app of your own gets such a name two days after the app for the pull request went, at the
  earliest. In a `bft` space it gets it as soon as all that one kept is erased.

A token is short-lived, and good for one version and its files. A job is refused when the live
version changed after the job looked, so a slow job does not undo a newer one or a rollback. The
node keeps a file only if it is what its name says, so a job that may not change the live version
cannot change its files either. `crates/host/publish` describes the requests and the answers.

In a `bft` space no node is trusted with this. Every member of the committee checks the token and
the version itself, and reads the service's keys from the service, so start each member with the
same `--http-publish-ca` if it needs one. A job of GitHub or GitLab has the right `candidate` there:
its version waits until a controller makes it live, which signs for exactly that version. The first
version of the app, which has none to run meanwhile, is the controller's to install.

```sh
oleaph apps --dir me --charter ledger.charter --space ledger switch shop 1a2b3c4d5e6f
```

A quantum computer could forge the signature of such a service, so `live` is for
[machines of your own](#publish-from-a-machine-of-your-own), unless the charter says
`callers classical`. `oleaph link` registers a repository with the right `candidate`, as a
controller: name yourself with `--dir`.

Pull requests are shown as in a `cft` space.

### Take the fixes of Go

An app in Go has Go's standard library in it. When Go fixes a vulnerability there, the app gets the
fix only once it is built again. A patch release of `oleaph-go` builds with the version of Go that
has the fix, and a job of your repository can do the rest each day:

1. It asks the node what the live version was built with, and from which commit.
2. If there is a later patch release of `oleaph-go`, it builds that commit again with it, and runs
   the tests. Nothing else changes, whatever is on the branch meanwhile.
3. It deploys the result. In a `cft` space [some people get it
   first](#give-a-new-version-to-some-people-first), and it stops by itself when it fails too many of
   them. In a `bft` space it waits for a controller.
4. It opens a pull request that has `go.mod` name the new release, as the next push would go back to
   the one before.

`oleaph link` writes such a job for GitHub if the app is built with `oleaph-go`:

```sh
oleaph link shop --to https://db.example --dir <dir> --charter <charter> \
  --build "go tool oleaph-go build . dist/oleaph"
```

- If the tests fail, nothing is deployed, and GitHub writes to whoever changed the schedule last.
- GitHub lets no workflow open a pull request until **Settings > Actions > General** allows it. The
  job then leaves the branch `oleaph-shop-fixes`, and says so.
- In a public repository where nothing happened for 60 days GitHub turns schedules off, and writes to
  you before.
- To build the app yourself instead, write `security-updates = "manual"` below `[deploy.shop]` in
  `oleaph.toml`. The job then builds nothing.

Without such a job, as for an app that you deploy from your machine, the [console in a
browser](browser.md) shows **Outdated Go** beside the app once its Go has a known vulnerability, and
which. For that a node reads the database of Go's vulnerabilities at `vuln.go.dev`, once a day at
most and only while somebody looks at the apps. It tells nobody which apps it runs or how they were
built. The app goes on running. The Go project fixes the two newest releases, such as 1.27 and 1.26,
and so does `oleaph-go`: for an older one, change to a later release yourself.

`oleaph deploy` refuses a version that would bring a vulnerability back: one built with an older Go
than the live version, if that Go has one that the newer does not. `--older-go` deploys it all the
same.

For a job at another service, these are the parts:

| Option of `oleaph deploy` | What it does |
| --- | --- |
| `--live` | prints `turn=`, `go=`, `sdk=` and `commit=` of the live version, a line each, and deploys nothing. There is no `commit=` with `security-updates = "manual"`, or if the build had changes that were not committed |
| `--after <turn>` | deploys only if the live version is still that turn's, and does nothing if the space has the same version already |
| `--older-go` | deploys an app of an older Go, whatever that has |

## Give a new version to some people first

A new version can be tried without anybody noticing, then go to a few people, then to more, and stop
by itself when it fails too many of them:

```toml
[deploy.shop]
rollout = "shadow 5m, 5% 10m, 25% 10m, 50% 10m"
```

Then `oleaph deploy shop` tries the new version [in the shadow](#in-the-shadow) for five minutes,
and gives it to 5% of the people for ten minutes, then to 25%, then to 50%, and then to everybody.
This holds for a CI job with the right `live` too. Without that line, `--gradual` does it once, by
the steps above. `--now` gives a version to everybody at once, for a fix that cannot wait.

`oleaph apps rollout shop`, with the options of `oleaph apps`, tells how far it is:

```text
ok: 25% of the people get version 3fa85f64a1b2 of shop, the others 0b9c2d7e44f1
the next step in 412s, by shadow 5m, 5% 10m, 25% 10m, 50% 10m
people failed so far: 1 with it, 9 with the other
```

| Words after the app | What they do |
| --- | --- |
| `next` | take the next step now |
| `hold` | stay at this step until told otherwise |
| `resume` | go on by itself again |
| `abort` | go back to the version before |
| `begin <version> [<steps>]` | give some people a version that the space keeps, such as one that was tried |

At the console of a `cft` space it is `rollout <space> <app> …`. One version can be on its way at a
time: another one takes its place.

The people with the old version and those with the new one use the same data, so the new one must
write it as the old one reads it until everybody has it. A version whose
[migrations](#change-the-data-an-app-keeps) lack `down` cannot, and is refused here. Give it to
everybody at once with `--leaving`. The data goes on to the new format once everybody has the new
version.

### In the shadow

While a plan is at `shadow`, which can only be its first step, everybody gets the old version. Once
that answered a request, the node runs the request again with both versions, on a copy of the data,
and drops their answers and all that they write or send. Nobody notices.

- A request counts against the new version when the old one answers it and the new one does not,
  twice over. Once requests of 3 people do, the new version is taken back.
- One request in 20 is tried, and at least one a second when there are fewer. An app that nobody
  uses learns nothing here.
- A shard tries one request at a time and rests three times as long as that took. The app is not
  charged for it.
- The console's `errors` marks what failed so with `failed in the shadow`.
- Only HTTP requests that one shard answers are tried. Calls to other services are not made, so what
  a handler does with their answers is not seen.

### Who gets it

Each browser gets a random number in the cookie `oleaph-person`, but only while a version is on its
way. The number decides who gets the new version. Whoever has it keeps it at the next step, and the
next version starts with other people. A client that keeps no cookies can send a name of its own in
the header `oleaph-person`.

A [signed request](../crates/access/http/js/README.md) in a `cft` space goes by the cookie too. In a
`bft` space it goes by what the signature covers: the header, which `@oleaph/signer` sets from the
page's cookie, or else who signed it.

### When it stops by itself

A person counts as failed once the app answered them with a status of 500 or more, or with nothing
at all. Each is counted once, so a single broken device does not stop a version.

- **The new version fails more people than the old one.** It is taken back. When only the new one
  fails, this takes 3 people at 5%, 6 at 25% and 12 at 50%. When it fails people twice as often as
  the old one, it takes a few hundred. Two versions that are alike are confused once in 1,000
  rollouts at most.
- **The old version also begins to fail far more often than in the hour before.** The new version
  may have written something that the old one cannot read, or a service that both need may be down.
  The version is held where it is, for you to decide.
- **A shard has not told that it has this step.** The version waits for it.

When too few people were failed to compare the two, `rollout` says so. The version still goes on, so
for an app with few users, look at it yourself. Errors that happen only in the browser are not seen.

Going back changes the version alone. What the new version wrote stays, so keep it something that
the old version can read.

### In a `bft` space

A controller signs the plan once, and the committees do the rest: no node and no operator can move a
version on or back alone. A CI job or a machine's key signs none, so `oleaph deploy` refuses a plan
there. Bring the version with `--preview`, and start it with `begin`.

- Each member judges by the people whom it answered itself, and by the requests that it tried in the
  shadow. A shard takes a step, or goes back, once `f + 1` of its members say so.
- Before a member speaks for the next step, it asks the committees of the space's other shards, and
  believes what `f + 1` of their members say alike. No shard is more than one step ahead of another.
- When one shard goes back, the others follow within seconds, also those that gave the version to
  everybody already. The same goes for a shard also when `begin` puts another version on its way
  before this one is over, and that did not reach it. All go back to the same version, however far
  each was.
- When the new version has a [migration](#change-the-data-an-app-keeps), a shard writes the new
  format only once every shard gave the version to everybody. Until then the version before can read
  all that is written.
- What a controller says, such as `next` or `abort`, goes to every shard in turn. Say it again if a
  shard did not answer. `rollout` tells how far the hindmost shard is.

## Try a version, and go back

Of each app a space keeps the version that runs, the last three that ran before it, and the
last three that were tried. `oleaph apps` has `try`, `switch`, `rollback` and `versions` too.
A `cft` space deletes the others once no node needs them to start again: usually within a few
hours, later while a node is down. With an [archive](backup.md) they also wait for its next full
copy of each shard, up to a day, and moments before then can still be restored.

A node with `--http-apps https://apps.example` shows each version that is kept at
`https://0<version>-<app>.<space>.apps.example/`. One that does not run reads the app's real
data and writes nothing:

- `GET`, `HEAD`, `OPTIONS` and `QUERY` are answered, any other method gets a `403`, and no WebSocket
  opens. To try writes as well, install the version as an app of another name.
- Search engines are told not to index it, by `x-robots-tag: noindex`. Whoever knows the address
  can open it.

`rollback` keeps what the app wrote. If the version before cannot read all of it, the app's
[migrations](#change-the-data-an-app-keeps) change the data back first. Without them the version
before reads the data as it is, so keep it in a format that it knows.

## Limits

| Console command | What it limits | Default | Most |
| --- | --- | --- | --- |
| `fuel <name> <n>` | fuel of a call that may write | 1 billion | 10 billion |
| `read-fuel <name> <n>` | fuel of a call that only reads | 5 billion | 10 billion |
| `memory <name> <n>MiB` | memory of a call | 128 MiB | 512 MiB |
| `http <name> <n>MiB <m>MiB` | bodies of an HTTP request and of its response | 2 and 4 MiB | 32 MiB each |
| `sizes <name> body <bytes> …` | the size of an app | 64 MiB | 100 MiB |
| `limit <name> <app> stores <bytes> burns <fuel>` | what one app stores, and burns a day | none | |
| `writers <name> apps` | who writes the space: its apps alone, or `anyone` | `anyone` | |
| `outcalls <name> <host>…` | where its apps may call out to | nowhere | |
| `sign-ins <name> <app>…` | which apps' word it takes for who signed in, each as `<space number>/<app>` | none | 16 |
| `daemons <daemon>=<principal>…` | which daemons of other spaces may call its apps; only in a `bft` space, with `oleaph apps` | none | 64 |

A call burns 1 of its fuel for each instruction it runs, 1 for each byte of the values it reads or
writes, and 100 for each key it comes to when it lists a range. One that burns more than it has
stops, and none of its writes apply.

The functions of an app call each other some 10,000 deep, or less far the more each of them holds.
How deep they are is counted, not left to the stack of the machine, so a call goes as deep on every
node, whatever its processor. One that goes too deep stops, as one out of fuel does. The counting
burns about 11 of the fuel for each function that calls another.

Reads that span shards have the fuel of writes. A `bft` shard burns at most 1 billion a height on
calls that may write; the rest wait for the next height. There `fuel` goes up to 1 billion, and the
body of a request up to 3 MiB.

## Limit how often each may ask

An app may say how often each address or caller may ask it for something over HTTP. The node counts
for it, and does not run the app for a request that comes too often:

```ts
import { limitRequests } from "@oleaph/app";

limitRequests("/*", { each: "address", times: 600, per: 60_000 });
limitRequests("POST /login", { each: "address", times: 10, per: 60_000 });
limitRequests("POST /posts/:id/comments", { each: "caller", times: 5, per: 10_000 });
```

In Go, with a pattern as `http.ServeMux` has it:

```go
oleaph.LimitRequests("/", oleaph.EachAddress, 600, time.Minute)
oleaph.LimitRequests("POST /login", oleaph.EachAddress, 10, time.Minute)
oleaph.LimitRequests("POST /posts/{id}/comments", oleaph.EachCaller, 5, 10*time.Second)
```

In Rust it is [`Procedures::limits`](../crates/procedures/guest/src/card.rs):

```rust
fn limits() -> Vec<RequestLimit> {
    vec![RequestLimit::per_address("POST /login", 10, Duration::from_secs(60))]
}
```

Each may ask `times` at once. After that, it may ask again once in every `per / times`: here once in
6 seconds for `POST /login`. A request beyond a limit is answered `429 Too Many Requests`, with
`retry-after`, and the app does not run for it.

- **What is limited is a path of the app,** after a method if only that one counts. `:id` stands for
  any one part of a path, and `*` at the end for all that follows (`{id}` and `/` in Go). `GET`
  counts `HEAD` too. The path of a procedure is its name: `POST /buy`.
- **A path that is written another way counts too,** such as `/Login/` or `/%6Cogin`, as some apps
  take these for `/login`.
- **`address`** is an IPv4 address, or an IPv6 network (`/64`). Behind a proxy, tell the node
  [which one it is](protection.md#behind-a-proxy). Requests from the machine of the node itself are
  not limited by address.
- **`caller`** is whoever [signed](#who-calls) the request. Where nobody signed it, its address
  counts. Anyone can make as many keys as they like, so set a limit for addresses too.
- **Each node counts by itself,** in memory, and starts anew when it restarts. With three nodes that
  requests are spread over, up to three times as many get through. A new version of the app that has
  the same limit goes on counting.
- A request counts even if a [kept page](#kept-pages) answers it, or the app fails. Of a WebSocket,
  opening it counts, and its messages do not: limit [their fuel](#limit-how-much-fuel-each-may-burn).
- An app may have 64 of these limits, each for a day at most. One with a limit that makes no sense
  is not installed.

For a limit that holds to the last count on all nodes together, or that counts by something else,
such as the name that somebody logs in with, use a [`Limit`](app-data.md#limit) in the app. The two
go well together: this one keeps whoever hammers the app from costing it much.

## Limit how much fuel each may burn

Some requests cost far more than others. An app with a [limit](#limits) on the fuel it burns a day
answers nobody once that is gone, so one person who asks for the costly ones could use it up for
all. Give each a part of it:

```ts
limitRequests("/*", { each: "address", fuel: 20e9, per: 24 * 3_600_000 });
```

```go
oleaph.LimitFuel("/", oleaph.EachAddress, 20e9, 24*time.Hour)
```

```rust
RequestLimit::fuel_per_address("/*", 20_000_000_000, Duration::from_secs(24 * 60 * 60))
```

Each may ask while some of the fuel is left. It comes back little by little, all of it in `per`.
Whoever has none left is answered as one who [asks too often](#limit-how-often-each-may-ask), and
all that is said there of paths, `address`, `caller` and nodes holds here too. The two kinds may be
set for the same path.

- **What a call burned is known once it ends.** So a call may burn more than was left, and so may
  those that run at once. What they burned too much is waited for: the next request is let through
  only once it came back. Set a limit on how often too, against many at once.
- **The messages of a WebSocket** burn the fuel of whoever opened it. When none is left, the next
  message closes the connection with the code `1008`. A client that signs its messages, and not the
  request that opens the connection, counts by its address.
- **A [kept page](#kept-pages)** burns nothing when it is shown. What it burns to draw one again counts
  for whoever asked when it was due.
- What the app does by itself, and what other apps ask of it, counts for nobody.

## Pause an app

When something of an app is attacked, or goes wrong, nobody has to be let ask for it until it is
seen to. At the console:

```text
pause games shop POST /login for 30m
pause games shop /admin/* for 2h
pause games shop for 1h
```

As a controller, it is `oleaph apps pause shop POST /login for 30m`. Whoever asks for it is
answered `503 Service Unavailable`, with `retry-after`, and the app does not run for it.

- **What is paused** is a path of the app, after a method if only that one counts, written as in a
  [limit of the app itself](#limit-how-often-each-may-ask). A method alone is all of its paths, and
  without either it is everything.
- **A pause ends by itself.** It lasts as long as you say, 30 days at most (`30m`, `2h`, `7d`). Say
  it again, and it lasts that long from then on.
- **`unpause games shop POST /login`** ends one before that, and `unpause games shop` all of them.
  `pauses games shop` lists them, with when each ends.
- **It holds on every node:** the shards refuse such calls themselves, within some seconds, and at
  once in a `bft` space. So it holds for procedures called without HTTP too, which count by their
  name: `GET /stock` for one that only reads, `POST /buy` for one that may write.
- **A [kept page](#kept-pages)** of what is paused is not shown either.
- **A WebSocket** opens with `GET`, and what the app is told of it, from its opening on, counts as a
  `POST` of the same path. The next message over one that is open closes it, and the app does not
  hear of that.
- **What the app does by itself goes on:** its timers, what it called out for, and what other apps
  ask of it. To stop what comes by way of another app, pause that one.

There may be 64 pauses of one app. With one more, the one that would end first ends. The
app's history tells who paused it, and when: see [who published what](#see-who-published-what).

## Call an app over HTTP

Start a node with `--http <addr>`. An app with an HTTP handler, such as one written with Hono,
answers everything under `/<space>/<app>/`. A procedure is called by its name:

```sh
curl 'http://127.0.0.1:8080/default/shop/stock?key=item%2F&arg=sword'
curl -X POST 'http://127.0.0.1:8080/default/shop/buy?key=player%2F1' --data 'sword'
```

- `key` is a prefix of the keys that the call may touch, and `arg` an argument. Both may repeat. A
  body is the last argument.
- `GET` only reads, and is answered by the leader without a round of consensus. `POST`, `PUT`,
  `PATCH` and `DELETE` may write.
- The answer is the body: `200` when the procedure succeeds, and `422` when it fails, in which case
  nothing is written.
- A call over prefixes on several shards runs as a transaction across them, which takes more
  rounds. It cannot call out or publish yet.
- `--http-apps <origin>` serves each app at an origin of its own, `<app>.<space>.<base>`, so
  that apps do not share cookies and storage in the browser. `--http-domains` adds domains of your
  own. See [HTTPS](https.md) and [`oleaph-http`](../crates/access/http/src/lib.rs).

A page can [follow an answer](live.md) of an app, and is sent it again whenever it changes.

### Kept pages

A node keeps the pages whose app says how long they last or what data they were drawn from, as
incremental static regeneration (ISR) does. Before every answer the
node checks that the data and the app are still the same, so a change shows on the next view.

An app says so with headers of its answer. `cachedPage` of the package for
[JavaScript](../crates/procedures/js/README.md#pages-kept-until-they-change) makes them, and `Cache`
of that for [Go](../crates/procedures/go/README.md#pages-that-nodes-keep):

| Header | The page is kept |
| --- | --- |
| `oleaph-kept-while: *` | until anything changes that the app read as it drew the page |
| `oleaph-kept-while: <key>=<value>, …` | while these keys of the app hold these values |
| `cdn-cache-control: max-age=<seconds>` | for so long, or less if one of the others ends it |

With `*` the node finds out by itself what a page depends on, as it does for
[live queries](live.md). The time and chance are not data: a page that shows them needs a `max-age`
too. A page that reads more than a node can have watched is drawn for each view.

Pages are kept in Brotli, in memory and in files that outlast a restart. A page kept with `*` is in
memory only, and is drawn again after a restart. `--http-pages 64,1024`
gives them 64 MiB of memory and 1024 MiB of disk, which is the default; a disk of `0` keeps them in
memory only.

### Files from Oleaph Storage

An app that answers with the header `x-accel-redirect: /_objects/<bucket>/<key>` has the node send
that object of [Oleaph Storage](storage.md) in its place, so images and scripts need not be part of
the app. With `oleaph-packed: br, dcz` beside it, the node looks for smaller forms of the object
first, and sends the best one that the browser reads:

- `<key>.<sha256>.dcz` holds what changed since the file with that hash, which the browser still has
  from an earlier version ([RFC 9842](https://www.rfc-editor.org/rfc/rfc9842)).
- `<key>.br` holds the object in Brotli.

A form that is not there is passed over. `oleaph deploy` [puts them there](#deploy-a-site).

An app that answers `404` with the header `oleaph-earlier: ask` has the node ask the other versions
that the space keeps, those that ran before first, and answer with what the first to have it gives.
So a page that is open while a new version takes over still finds the scripts it loads later. The
Astro adapter says so of files whose names hold their hash.

## Watch an app

### Read its logs

Every node keeps what the calls it ran said, and how each ended. An app says it at one of four levels:

```js
console.debug("asked for the cart");
console.log("paying order", 71); // or console.info
console.warn({ message: "sold out", user: 5, left: 0 });
console.error(new Error("card declined"));
```

```rust
use oleaph_procedure::log::{debug, error, info, warn};

debug!("asked for the cart");
info!("paying order {}", 71);
warn!(user = 5, left = 0; "sold out"); // a line of JSON, as above
error!("card declined");
```

With `features = ["tracing"]` on `oleaph-procedure`, what an app says through the crate `tracing` is
logged too, with the values of the spans that it is in:

```rust
let _buy = tracing::info_span!("buy", user = 5).entered();
let _pay = tracing::info_span!("pay", order = 71).entered();
tracing::warn!(left = 0, "sold out");
// {"message":"sold out","left":0,"order":71,"user":5,"span":"buy:pay"}
```

What an app prints on its standard output counts as `info`, and on its standard error as `error`.
Saying something costs a call a unit of fuel for each byte.

`oleaph logs` asks every node, as a controller of the space:

```sh
oleaph logs shop --dir ./me --peer 1=10.0.0.1:7000,<key> --space default --since 1h
```

```text
2026-12-28T08:03:13.120Z http /pay 500 request 019b6417-40a0-7c3e-9f05-5b1f0c6f2a11 shard 1 version 5f0c2ad1b9e4 12ms on n2
    info   paying order 71
    error  card declined
```

- `--follow` goes on with what comes. `--level warn`, `--text declined` and `--where user=5`, for
  lines in JSON, pick calls. `--last` shows more than the last 100.
- An answer over HTTP tells the number of its request in the header `oleaph-request`, unless it is
  a page kept from an earlier request. `--request <number>` shows what was logged for it.
- A write shows on the node that ran it, and in a `bft` space on every member: `on n1,n2,n3,n4`.
- The operator reads the same at the console of a node, with `logs default shop` and the same
  options but `--follow`, and on the Logs page of [the console in a browser](browser.md).
- A node keeps the logs of an app for 7 days, up to 1 GiB, and gives all logs a tenth of its disk at
  most. When less than 5% of the disk is free, the oldest go first. They are not replicated: a node
  that is gone takes its logs with it.
- A call that printed nothing and succeeded within a second leaves nothing. The query of a URL is
  never kept, as people put secrets there. What an app prints is kept as it is.
- A call keeps its first and last 128 lines, and a line its first 16 KiB. An app that prints more
  than 1 MiB a second loses calls, and `oleaph logs` says how many.

### Send the logs elsewhere

`oleaph forward` sends the logs of a space on: to a service that takes them in the format of
[OpenTelemetry](https://opentelemetry.io/docs/specs/otlp/), or to files in an S3 bucket, such as one
of [Oleaph Storage](storage.md), or a directory. Use it to keep logs for longer than 7 days, or to
search them next to those of other programs.

```sh
# The places, one on each line: `<name> <where> [<key file>] [every <minutes>]`.
cat > places <<'END'
service otlp+https://collector.example.com/v1/logs service.headers
storage https://s3.example.com/logs/oleaph storage.key
END
# Each line of a file of headers is `<name>: <value>`, as the service asks for.
echo 'Authorization: Bearer <token>' > service.headers
# Everything the space logs. Name apps, or @database, to send only their logs.
oleaph forward places --dir ./me --peer 1=10.0.0.1:7000,<key> --space default
```

- It is a program of its own that a controller of the space runs, so the operators of the nodes
  never see the keys. It asks every node for what is new every 5 seconds.
- A service is sent what is new at once. Files get what came within 5 minutes, or as many as `every`
  says, or 4 MiB: `<space>/<day>/<time>-<hash>.jsonl.gz`, each line a request in the JSON of
  OpenTelemetry. The key file of a bucket is that of [`oleaph keeper`](copies.md).
- Each line that an app printed is a record, and so is what the call came to. The number of the
  request is the id of the trace, `service.name` is the app and `service.namespace` the space.
- It keeps how far it is in `--dir`, and goes on from there when it starts again. If it stops for
  longer than the nodes keep logs, those in between are missing.
- A record may arrive twice, for example when an answer is lost. The attribute `log.record.uid` is the
  same then.
- When a place does not answer, or refuses the key, it says so and tries again, at least once a
  minute. The other places go on. A record that a service calls malformed is left out, and it says so.
- `--once` sends what there is and ends. It fails if a node or a place did not answer.

### See what fails

Ask the console of a node why an app's HTTP handler failed there, and how its pages are answered:

```text
errors default shop    # what each failure printed and why it happened, how often, the path, and the request
pages default shop     # how many requests a kept page answered, and how long the drawing takes
```

- Whoever visits sees a `500`; the reason is the operator's alone. It holds what the handler printed
  last, so log an error before you answer with your own page for it.
- An app names the kind of page it draws with the response header `oleaph-route: /items/[id]`, and
  `pages` times each kind apart. The Astro adapter names the site's routes.
- `--metrics` has the same as `oleaph_app_failures_total`, `oleaph_app_page_seconds` and
  `oleaph_app_views_total`.
- Each node tells what it answered itself, since it started.

## Who calls

A request may carry a signature, and the app then sees who made it. Without one, the caller is
nobody. [`@oleaph/signer`](../crates/access/http/js/README.md) signs requests and WebSocket
messages in a web page.

A daemon of the same space needs no signature: the app sees the daemon's name. See
[Calling an app](daemons.md#calling-an-app). In a `bft` space, a controller names the
[daemons that it lets in](daemons.md#apps-of-a-bft-space), and the principal each signs as.

In a `bft` space the signed request itself goes to the committee. Every member checks the
signature and derives the call from the request, so the node in between can change neither the
caller nor what was asked. The app sees only the headers that the signature covers. For messages of
a WebSocket, the node in between can still delay them, for five minutes at most, drop them, or
reorder them; the `connection-message` header numbers them, so an app can tell. The notice that a
connection closed is not signed: treat it as a hint.

### Have one app sign people in

An app can sign people in for the apps of other spaces, and for those of its own. It checks who they
are in its own way, then gives its word that a key of their browser speaks for them, for two days at
most. The browser signs its requests with that key, as above. [Oleaph ID](oleaph-id.md) is such an
app, ready to run.

Each space says whose word it takes. Find out which app that is at the app's own origin, then name it:

```sh
curl https://id.accounts.example.com/.well-known/oleaph-place   # 7/id
oleaph --connect 127.0.0.1:7100 --execute 'sign-ins shop 7/id'
```

- The apps of `shop` then see the person as a principal made of the app and the number it gave them.
  An app that gives each space another number for the same person tells no two spaces that they share
  a user.
- `/.well-known/oleaph-place?host=<host>` tells which app the server has at another origin or domain.
  The app that signs people in asks it where a page is from, rather than believe the page.
- A person signs out with a `POST` to `/_signout`, and an app may take its word back at any time. The
  space takes requests signed with that key no more: at once in the first case, and within seconds in
  the second.

Write the app with [`giveWord`](../crates/procedures/js/README.md#signing-people-in), and the page with
[`signedIn`](../crates/access/http/js/README.md#an-app-that-signs-people-in).

## Byzantine fault tolerant spaces

- A call that may write goes through consensus, and every member runs it at the same height. One
  that only reads does not: it is answered once `f + 1` members give the same answer at the same
  version, or by [one node](#let-one-node-answer-reads) if the app lets it.
- An app is changed by a controller's client alone, so `oleaph apps` has to run until it says `ok`:
  it tells each shard to run the version, and then to write the
  [new format](#change-the-data-an-app-keeps). Run the same command again if it was interrupted.
  `migrations` tells a line for each shard, without the formats.
- Timers, and messages between apps of one shard, run at the start and the end of a height, at its
  time.
- A call that spans shards may read 2 MiB in all. Each committee checks the values that are its own
  and runs the call again, so no node in between is trusted.
- A message to an app on another shard carries a proof that the sending committee sent it, and the
  receiving shard runs it once.

The apps of a space that shares its shard with others [can do less](shared-shards.md#run-apps).

### Let one node answer reads

By default two of four members run each call that only reads, and their answers have to be alike. An
app that is read a lot can do with one:

```sh
oleaph apps … reads shop one-node
oleaph apps … reads shop agreed      # the default
```

With `one-node`, the node that is asked runs the call alone and passes on what it replied. That takes
about half the CPU time.

| | `agreed` | `one-node` |
| --- | --- | --- |
| Members that run the call | `f + 1` | the one that is asked |
| A fault of that one, such as damaged data | is noticed: the answers differ | may give a wrong answer |
| Calls that write | consensus | the same |

- Either way, what a node tells of is at most 20 seconds behind what the committee vouches for.
- Either way, whoever calls over HTTP trusts the node that they ask to pass the answer on. `agreed`
  protects from its faults, not from its lies.
- When the node cannot answer alone, the members agree after all. So they do for a node that keeps no
  replica of the shard, and for a client that asks the committee itself.
- A `cft` space has no such choice: the leader of a shard answers its reads alone.

## Draw random values

Draw them with what your language has for secrets, for the winner of a lottery as for an id:

| Language | Draw with |
| --- | --- |
| JavaScript | `crypto.randomUUID()`, `crypto.getRandomValues()`, or `randomInt(6)` of `node:crypto` |
| Go | `crypto/rand` |
| Rust | the crates `rand`, `getrandom` and `uuid` |

```ts
import { randomInt } from "node:crypto";

const winner = players[randomInt(players.length)];
```

Every replica draws the same, no two calls do, and nobody knows a value ahead:

- In a `cft` space, the leader takes 32 bytes from its operating system for each call, and the log
  hands them to the other replicas. For an HTTP request, the node that took it does, as the app may
  [run again](#await-the-answer) with the same.
- In a `bft` space, a value is put together from what `f + 1` members keep to themselves until the
  call has its place in the order. No `f` members can know it earlier, or choose it.

That has a price in a `bft` space alone. A call that draws waits for one or two more messages between
the members, however many values it draws. With 40 ms for a message, a call took 180 ms that took
135 without. The members learn which procedures and paths draw, and the others do not wait, unless
one that does is applied with them. The first call that draws runs twice.

What `Math.random()` and `math/rand` give costs no wait, but whoever knows the call can work it out.

A call that writes on more than one shard of a `bft` space is given its value before it commits, as no
shard alone can have it run. The shard of the first key that it declares gives it one and keeps the
call until it ran. Whoever asked sees the value then, but cannot get another for the call, or stop
it: if they do not go on, the members of that shard run it. Giving the value takes one more order.

A call that only reads waits for nobody in a `bft` space either: the node that asks for it draws the
value, and tells the members with the call. It is new each time, but that node could ask until it
likes the reply. What others are to trust, such as who won, a call that writes has to draw.

Four things to mind:

- **A call can fail once it has drawn**, and then nothing that it wrote is kept. If a player can make
  that happen, they undo a draw that they lost. Take the stake in one call, and draw in another, such
  as that of a timer.
- **A call on several shards of a `bft` space runs a moment after its value is known.** Who asked for
  it, and who runs a member, may change what the call reads before it does. Settle who takes part,
  and with what, in a call before, and have the one that draws read only that. If it cannot run
  within five minutes, it never does.
- **A call that awaits an answer draws all of one value.** In a `bft` space that is known from when it
  first asks, also what the call draws only after the answer. If others could still gain by knowing
  it, draw in a call that awaits nothing.
- **What is drawn is no secret from who runs the nodes.** Every member of a `bft` space runs the call,
  so do not make keys or passwords there.

## Call out over HTTP

An app calls other servers in one of two ways. It [awaits the answer](#await-the-answer) as any
program does, or it [takes the answer in another call](#take-the-answer-in-another-call), which also
works where it cannot wait. Either way:

- Requests go only to the places that `outcalls` lists. A name that resolves to a private address
  is refused; to call one, list the address itself.
- Each request carries an `Idempotency-Key`. A new leader sends again what the last one may have
  sent, so the receiver should drop repeats by that key.
- A response has 10 seconds, and that of a [model](#ask-a-model) 5 minutes.

### Await the answer

In Go an app uses `net/http`, and so do the libraries built on it. In JavaScript it uses `fetch`.

```go
http.HandleFunc("POST /seats/{seat}", func(w http.ResponseWriter, r *http.Request) {
    seat := r.PathValue("seat")
    if _, taken := seats.Get(seat); taken {
        http.Error(w, "taken", http.StatusConflict)
        return
    }
    seats.Put(seat, r.FormValue("name")) // first take the seat, then pay for it
    paid, err := http.Post("https://pay.example/charges", "application/json", order(seat))
    if err != nil || paid.StatusCode != http.StatusOK {
        http.Error(w, "not paid", http.StatusBadGateway) // an answer of 500 to 599 writes nothing
        return
    }
    fmt.Fprintln(w, "yours")
})
```

```ts
app.post("/seats/:seat", async (c) => {
  const seat = c.req.param("seat");
  if (db.get(seats, seat) !== undefined) return c.text("taken", 409);
  db.put(seats, seat, await c.req.text()); // first take the seat, then pay for it
  const paid = await fetch("https://pay.example/charges", { method: "POST", body: order(seat) });
  return paid.ok ? c.text("yours") : c.text("not paid", 502);
});
```

The app stops where it waits. Once the answer is there, it runs again from its start, draws the same
random numbers and gets the answer at once. Nothing that it writes applies before it is done.

**Write first, then pay.** While a `POST`, `PUT`, `PATCH` or `DELETE` is under way, no other call
writes a key that this one read or wrote, and none that may write reads a key that this one wrote.
They wait. So of all who want the same seat above, one pays. An app that pays before it writes may
find the seat gone when it runs again. The logs warn of that.

The app can still find other data once it has paid, if the leader changed meanwhile, if two calls
wait for each other, or if another client or the graph is what changed. What it reads in its last run
is right, so check there, as the example does, and pay back if need be.

If the node that runs the call in a `cft` space stops while it waits, the request may have been sent
and the call wrote nothing. Set an `Idempotency-Key` of your own, such as the number of the order,
for whoever asks again not to pay twice. A payment that must never be lost track of belongs in
[another call](#take-the-answer-in-another-call).

- In a `cft` space it works only while the app answers an HTTP request. Elsewhere, as in a task, the
  call fails and says so. In a `bft` space a task, a message and the answer to another request can
  wait too.
- In a `bft` space a call that runs on one shard, and reaches data on another only after it paid,
  fails if an HTTP request or a client made it. Read that data before the call pays.
- In a `bft` space the members of the committee send the request, each with the same
  `Idempotency-Key`, and the app gets the response that `f + 1` of them agree on: its status, its
  body and its `content-type`. If they do not agree, the request fails. A server that ignores the
  key gets the request more than once, so pay only where the key is honoured. Every member sees the
  request: put no secret in it. The call goes on when a member stops.
- A call sends at most 16 requests, and waits at most 30 seconds in all. One that asks a
  [model](#ask-a-model) may wait longer. Those sent at once, by goroutines or `Promise.all`, are
  waited for at once.
- A request and its response may have 2 MiB each, and in a `bft` space a response 1 MiB.
- All runs of a call share the fuel of one.
- The app's clock goes on to when each answer came. A timer, such as the timeout of a library, fires
  in its turn among the answers. Nobody waits for one: when the app does nothing else, the clock goes
  on to it at once.
- A request that the app does not wait for is not sent.
- `net/http` goes where a redirect sends it. `fetch` in JavaScript does not: the app gets the `302`
  and can send a request to its `location` itself.

### Take the answer in another call

A procedure that writes can ask for an HTTP request to be sent. The request is stored together with
what the call writes, sent afterwards, and its response is handed to a procedure that the request
names. All replicas see the same response. In Go:

```go
var paid = oleaph.NewReply("paid", func(id string, res *http.Response, err error) {
    orders.Put(id, state(res, err))
})

req, _ := http.NewRequest("POST", "https://pay.example/charges", body)
paid.Send(req, id)
```

- A response has as many bytes as the request allows.
- In a `bft` space no single member is believed. `f + 1` members send the same request and the
  app gets the response that `f + 1` of them agree on, or `Disagreed` after 30 seconds. Only the
  status, the body and `content-type` are compared, so a response that holds the time or a random
  number never agrees. It may have 1 MiB. Every member sees the request: put no secret in it.

## Ask a model

An app asks the models that its nodes reach at `http://models.internal/v1`, in the formats of OpenAI
and Anthropic. So it can use any library that speaks them, or plain `fetch` and `net/http`.

```ts
import OpenAI from "openai";

const models = new OpenAI({ baseURL: "http://models.internal/v1", apiKey: "none" });

app.post("/tickets/:id/summary", async (c) => {
  const ticket = db.get(tickets, c.req.param("id"));
  if (ticket === undefined) return c.text("no such ticket", 404);
  const answer = await models.chat.completions.create({
    model: "qwen3-8b",
    messages: [{ role: "user", content: `Summarize this in a sentence:\n${ticket.text}` }],
  });
  const summary = answer.choices[0]?.message.content ?? "";
  db.put(tickets, c.req.param("id"), { ...ticket, summary });
  return c.text(summary);
});
```

Each node reads which models it reaches from the file that `--models <file>` names, one on each
line, with the URL at which the API of its server begins, and the key that the server wants, if any:

```text
# <name> <url> [<key>]
qwen3-8b http://10.0.0.5:8000/v1
claude-sonnet-5-6 https://api.anthropic.com/v1 sk-ant-…
```

That may be a server of your own, such as vLLM or llama.cpp, or a service on the web. Call the model
what its server calls it. Give every node that answers HTTP or holds the space the same file, and
then let the space ask with the console's `outcalls <name> models.internal`.

The node finds the server by the `model` in the body, and sends it its key in place of the app's.
One server is asked once, by one node, and all replicas keep what the app makes of the answer.

- It works in a `cft` space, and both ways of [calling out](#call-out-over-http) do. In a `bft` space
  the handler gets `Forbidden`. A request that is awaited there fails.
- Apps ask for `/chat/completions`, `/responses`, `/completions`, `/embeddings` and `/messages`, and
  `GET /models` lists the names. Nothing else of the server is open to them.
- A call that asks a model waits at most 5 minutes in all, and nothing else waits for it meanwhile.
  If what it asks the model about changed when the answer comes, it asks again.
- A call that also pays, as [above](#await-the-answer), holds others up from then on, so once it has
  sent another server a `POST` it waits at most 30 seconds more.
- The answer comes whole, also if the app asks for a stream.
- The questions and answers go over the network as the URL says: use `https://` where others could
  read them.

A daemon that calls such an app with `--app` takes `--models <file>` too.

## Ask a daemon

An app can also ask something of the program of a [daemon](daemons.md#taking-requests-from-apps) in
its space. The program may take minutes, use any library and keep files, none of which an app can.

```ts
db.callDaemon("mailer", { method: "post", path: "/welcome", body, handler: "sent" });
```

The request is stored together with what the call writes, so it is lost only if the call is. The
program gets it as an HTTP request, and its response is handed to the procedure `sent`. In Rust it is
`Update::call_daemon`, and in Go `AskDaemon`.

- The program handles each request once, and the handler runs once, whatever machine dies meanwhile.
- Leave `handler` out when the app does not need the response.
- The daemon need not run yet. A request waits for four days, or as many milliseconds as `within`
  says, and then the handler gets `expired`.
- A request may take 128 KiB with its headers, and a response 1 MiB.
- A shard keeps 10,000 unanswered requests, or 64 MiB of them. A call that would add more fails with
  `429` and writes nothing.
- In a `bft` space, a controller names the
  [daemons that take its apps' requests](daemons.md#requests-from-a-bft-space). For any other the
  handler gets `refused`. It gets `unknown` when no machine that runs the daemon reported back,
  up to an hour after the time was over: the program may have handled the request.
