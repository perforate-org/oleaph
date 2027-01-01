# The console in a browser

A node can show its operators what it sees of the cluster: which nodes answer, who leads each
shard, how far behind the replicas are, the committees, and the apps. It can also
[link a repository](#link-a-repository) to an app. Other commands are still typed into
[the node's console](cluster.md#the-console).

## Open it

The page is part of the binary, and a node that you [downloaded](install.md#download-it) has it. If
you build the node yourself, make the page first: a node built without it only says so in the
browser. This needs Node.js 22 or later, and fetches [NSH](https://nsh.dev), which draws the page,
on macOS and on Linux x86-64. Elsewhere, install NSH and set `NSH` to it.

```sh
crates/host/console/web/build.sh
cargo build -p oleaph-node
```

Start a node with `--console`. This one is a cluster of its own, to try it with. Add the option to
the command of a node that you already have:

```sh
target/debug/oleaph run --id 1 --dir n1 --listen 127.0.0.1:7001 --found --console 127.0.0.1:7600
```

Once it says `ready`, ask for a link in another terminal, in the same directory:

```sh
target/debug/oleaph console n1        # prints http://localhost:7600/#invite=…
```

The first browser that opens the link becomes an operator of that node. A link works once, within
ten minutes. The browser makes a key that cannot be copied out of it, and signs every request with
it, so there is no password. Signing out has the browser forget the key.

## What it shows

- **Overview**: whether a space runs, how busy this node is with it, and how programs connect to it.
- **Logs**: what the [apps](apps.md#read-its-logs) of the space printed and how their calls ended, on
  all nodes that answer, the last first, and the [statements](queries.md#see-each-one-that-is-slow-or-fails)
  of its database that were slow or failed. Press a call for all of its lines.
- **Committee**: for a BFT space, its members, whether each responds, and how many votes each gave
  in this epoch. How many of them may fail stands above.
- **Apps**: the apps of a space. Each has the version that is live, those kept to try or to go
  back to, its [publishers](apps.md#let-a-ci-service-publish-an-app), and its history: what was
  published, when, by whom, and from which commit. **Outdated Go** marks one in Go that [has to be
  built again](apps.md#take-the-fixes-of-go). While
  [some people get a new version first](apps.md#give-a-new-version-to-some-people-first), its page
  shows how far that is and whom it failed. For a BFT space it is the word of one member, the node
  you opened, which may be behind. [`oleaph apps`](apps.md#see-who-published-what) asks enough
  members to be sure.
- **Graph**: the nodes and edges of the space, drawn. Pick a label or ask in GQL or SQL, press a node
  for its properties, and **Expand** it to see what it is joined to. It changes nothing. You see only
  [what the space grants you](#who-can-sign-in).
- **Nodes**: every node, the shards it holds and leads, how many entries it lacks, and how full its
  disk is.
- **Shards**: which keys each shard holds, on which nodes, who leads it, and how busy and large it is.
- **Events**: [what happened to the nodes](cluster.md#what-happened-to-the-nodes), and what is wrong
  with them.
- **GitHub**: the GitHub App of this node, if it has one, and the repositories that it may see.

The node you opened asks the others how they fare every ten seconds. One that does not answer within
three seconds is shown as "No response", with what it said last and when. A shard may stop when too
many of its nodes do: "Can still lose" says how many more it bears. A node of another cluster that
sits on a committee with this one is only asked whether it runs.

## Link a repository

In a CFT space, **Link repository**, on the page **Apps** or on that of an app, does what
[`oleaph link`](apps.md#link-a-repository) does, without a checkout. Fill in the repository's URL, the
app's name, and the URL at which CI jobs reach the cluster over HTTPS. A field that is left empty
shows what is taken instead. The page then shows the files to add to the repository. Once they are
pushed, each push to the branch puts a version, and each pull request an app of its own. In a BFT
space a controller has to sign this, so use `oleaph link`.

A private repository needs an access token that may read it. The node asks the repository's service
with it and does not keep it. For repositories at GitHub, you can [connect GitHub](#connect-github)
instead: you then choose the repository from a list and need no token.

## Connect GitHub

The page **GitHub** makes a GitHub App for the node that you opened. Press **Connect GitHub**, confirm
the app's name at GitHub, and choose the repositories that it may see. They are then listed on this
page and on **Link repository**. Fill in **Organization** first to make the app in an organization's
account in place of your own.

- The app may only read a repository's metadata, such as its name and number. It cannot read code or
  change anything.
- Each node has an app of its own, and all operators of that node share it. The node keeps the app's
  private key in `github.json` in its directory.
- **Choose at GitHub** changes which repositories the app may see.
- **Disconnect** removes the app from the node. It still exists at GitHub until you delete it there.
  Repositories that are linked already stay linked.

## Steer a rollout

While some people get a new version of an app first, the app's page has the commands of
[`oleaph apps rollout`](apps.md#give-a-new-version-to-some-people-first): **Go to 25%** takes the next
step now, **Hold** and **Resume** stop and start the clock, and **Abort** gives everybody the version
from before.

## What it shows of the past

The charts go back a day. They show what the node you opened served as a leader: requests a second
for each minute, and the bytes stored. Each node writes down its own, in `console/history` in its
directory, and removes it after a day. A minute in which the node did not run stays empty.

## Who can sign in

- Anyone who can write to the node's directory can make a link, so guard the directory as you guard
  the node's secret in it.
- `console/operators` in that directory has a file for each browser that signed in, named after its
  key. Remove the file to shut the browser out at once.
- An operator reads the state of the whole cluster and the logs of its apps, but no data that it
  keeps, except the keys at which shards divide, what an app prints, and what a space grants them.
- An operator sees of a graph only what its space grants them, or everybody. The page **Graph** has
  the commands that grant it to you, for an owner of the space to type. From the
  [first `GRANT`](queries.md#permissions) on, others see only what they are granted, too. A space
  without any is shown only where [`--http-gql`](commands.md) opens it to everybody.
- An operator can link a repository to any app, and so decides whose code runs as that app.
- An operator can move a new version of an app on to more people, or take it back.

Each node has its own operators and asks nobody else about them. The page therefore opens on any
node that runs, even when the others are gone. It shows when it last heard from each of them.

## From another machine

Browsers sign only on `localhost` or over HTTPS. Either forward the port with
`ssh -L 7600:localhost:7600 <node>` and use the link as it is, or put a proxy that speaks HTTPS in
front and ask for a link to its address:

```sh
oleaph console n1 --at https://console.example.com
```
