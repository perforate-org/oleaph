# Commands and options

Every command of `oleaph`, every option of `oleaph run`, and every command of a node's console, with
the page that explains it. A test compares this page with the program.

## Commands of `oleaph`

| Command | What it does |
| --- | --- |
| `oleaph run` | runs a node: see [below](#options-of-oleaph-run) and [Running a cluster](cluster.md) |
| `oleaph key <dir>` | prints the public key of a node or client, and makes its secret if there is none. `--secret` prints the secret itself, which a program takes as `OLEAPH_KEY`, and `--url <host>:<port>` the URL that programs connect to the node at, as `OLEAPH_URL`. `--caller` prints its principal, `--caller-key` the key behind that, `--enrolment` and `--vote` the keys for [committees](bft.md) |
| `oleaph client` | runs reads and writes as one transaction ([Clients](cluster.md#clients)) |
| `oleaph apps` | installs and changes [apps](apps.md#install-an-app) from another machine, and says with `daemons` which [daemons](daemons.md#apps-of-a-bft-space) a `bft` space lets in |
| `oleaph deploy` | puts [an app and its files](apps.md#deploy-a-site) in place |
| `oleaph logs <app>` | shows [what the calls of an app logged](apps.md#read-its-logs), on every node |
| `oleaph statements` | shows [how often each statement was asked](queries.md#see-what-costs-time) of a space, and how long it took |
| `oleaph changes` | prints [what a space holds and changes](changes.md), a line of JSON for each moment |
| `oleaph forward <places>` | sends [what a space logs on](apps.md#send-the-logs-elsewhere) to a collector or to files |
| `oleaph link <app>` | has [the CI jobs of a repository](apps.md#link-a-repository) deploy an app from then on |
| `oleaph follow <app>` | builds an app and puts it in place whenever [a branch](apps.md#follow-a-branch) has a new commit |
| `oleaph radicle <app>` | puts what [a Radicle node's CI broker](apps.md#publish-from-radicle) tells of in place |
| `oleaph daemon` | runs [a program that stays up](daemons.md) |
| `oleaph redis` | serves a space to [Redis clients](redis.md) from outside the nodes |
| `oleaph redis-password <name> <space> read\|write` | makes a password for [Redis clients](redis.md#say-who-may-connect) |
| `oleaph pass <dir> <database>` | signs a password for [PostgreSQL](postgresql.md#say-who-may-connect) and [Redis clients](redis.md#passes) |
| `oleaph mcp` | serves a space to [AI assistants](assistants.md) |
| `oleaph search` | runs [a search engine](search-engine.md) on this machine alone |
| `oleaph console <dir>` | prints a link that opens the [console in a browser](browser.md) |
| `oleaph space` | opens, moves, pays for or erases a space that [shares a shard](shared-shards.md) |
| `oleaph archive <archive>` | shows the moments an [archive](backup.md) gives back |
| `oleaph program <archive>` | shows the programs that [wrote an archive](backup.md#restore-what-another-release-wrote), or takes one out |
| `oleaph seal <file>` | makes a key file that [seals an archive](backup.md#seal-the-archive), or adds a key to it |
| `oleaph reseal <archive>` | seals an archive with [the first key](backup.md#change-the-sealing-key) alone |
| `oleaph recovery <file>` | makes a [recovery key](backup.md#a-recovery-key) |
| `oleaph recover <archive>` | brings lost sealing keys back with it |
| `oleaph replay <archive>` | does all in an archive again, to [try a release](backup.md#try-a-new-release-on-the-archive) |
| `oleaph rewind <archive>` | takes a [`bft` shard](backup.md#restore-a-bft-space) back to a moment |
| `oleaph keep <bucket>` | says where a bucket is [copied to](copies.md) |
| `oleaph keeper <places>` | makes those copies |
| `oleaph kept <places>` | lists the copies |
| `oleaph bring <copy>` | brings a bucket back from a copy |
| `oleaph carry <places>` | has one place hold what another holds |
| `oleaph check <places>` | reads copies back and mends them |
| `oleaph prune <places>` | removes what is too old from the copies |
| `oleaph operator key <file>` | makes a secret for an operator, in a file of its own, and prints its public keys |
| `oleaph operator sign <file> <statement>` | signs with it what `vouch` prints for a [registration](bft.md#record-something) |
| `oleaph --version` | prints the release, which nodes and clients [have to share](install.md#which-versions-go-together) |

A command that joins a cluster takes `--dir <dir>`, the directory of the client's secret, then
`--peer <id>=<addr>,<key>` or `--charter <file>` to say where to start, and `--space <name>`
(`default` unless given).

## Options of `oleaph run`

An option marked “repeat” may be given several times.

| Option | What it does |
| --- | --- |
| `--id <n>` | the number of the node |
| `--dir <dir>` | where it keeps its secret and its data |
| `--listen <addr>` | where other nodes and clients reach it |
| `--peer <n>=<addr>,<key>` | a node of the cluster (repeat) |
| `--found` | makes a new cluster of this node and its peers |
| `--restore <backup>` | makes a new cluster from a directory that the console's `backup` wrote, or, with `--at <moment>`, from an [archive](backup.md) |

### Who may connect

| Option | What it does |
| --- | --- |
| `--client <key>` | a client that may read everything the node holds, also [over HTTPS](https.md#programs) (repeat) |
| `--guests <n>` | how many connections it takes from clients it does not know ([Sharing a shard](shared-shards.md)) |
| `--connections-each <n>` | how many connections over TCP it takes from one address ([Protection](protection.md#connections)) |
| `--unanswered <MiB>` | how much memory it uses for what clients sent over TCP and it has not answered (512; [Protection](protection.md#memory-for-requests)) |
| `--proxies <address>,…` | the proxies in front of it, as addresses or blocks such as `10.0.0.0/8`: it believes whom they say a request is from ([Protection](protection.md#behind-a-proxy)) |
| `--redis <addr>` | serves [Redis clients](redis.md). `--redis-db <n>=<name>` adds a space (repeat) |
| `--redis-cluster <addr>` | serves them as one node of a Redis Cluster, instead of `--redis` |
| `--redis-cluster-name <host>` | the name by which the others send clients to it, [where a certificate asks for one](redis.md#encrypt-the-connections) |
| `--redis-passwords <file>` | lets in who gives a password that the file [lists](redis.md#say-who-may-connect) |
| `--redis-writer <principal>` | lets in who shows a [pass](redis.md#passes) of theirs, to read and write its space (repeat) |
| `--redis-anyone` | lets anyone in, to read and change everything, where other machines reach it too |
| `--redis-cert <pem>`, `--redis-key <pem>` | its certificate and key |
| `--postgres <addr>` | serves [PostgreSQL clients](postgresql.md) |
| `--postgres-anyone` | lets anyone in, to read and change everything |
| `--postgres-writer <principal>` | who reads and writes every space (repeat) |
| `--postgres-open <space>` | a space that others may read (repeat) |
| `--postgres-cert <pem>`, `--postgres-key <pem>` | its certificate and key |
| `--s3 <addr>`, `--s3-keys <file>` | serves [S3 clients](storage.md) with these access keys |
| `--http <addr>` | answers HTTP: [apps](apps.md#call-an-app-over-http), queries and searches |
| `--https <addr>` | answers it over [TLS](https.md) |
| `--https-cert <pem>`, `--https-key <pem>` | its certificate and key |
| `--https-acme <authority>` | has certificates made by an [authority](https.md#certificates-from-an-authority). `--https-acme-root <pem>` says who vouches for it |
| `--https-acme-in <space>`, `--https-acme-seal <file>` | [shares the certificates](https.md#nodes-that-share-certificates) between nodes |
| `--http-apps <origin>` | serves each app at an origin of its own |
| `--http-domains <addr>` | serves apps at your own domains too, as the name server at `<addr>` tells |
| `--http-pages <MiB>,<MiB>` | how many [kept pages](apps.md#kept-pages) it holds in memory and on disk (64 and 1024) |
| `--http-gql <space>` | answers [queries](queries.md#over-http) on this space from anyone, [web pages](queries.md#in-a-web-page) included (repeat) |
| `--http-search <space>` | answers [searches](search.md#over-http) of this space from anyone (repeat) |
| `--http-publish-ca <pem>` | trusts a [CI service](apps.md#let-a-ci-service-publish-an-app) whose certificate these vouch for |
| `--http-callers classical` | also takes requests signed with keys that a quantum computer could break, such as the P-256 keys of most passkeys |
| `--http-ic-root-key <key>` | with that, also takes callers whom the Internet Computer vouches for, which a quantum computer could forge: `mainnet`, or the root key of a local network in hex |

In a `bft` space the charter says which callers are taken, not the last two options.

### Shards and disks

| Option | What it does |
| --- | --- |
| `--split-above <bytes>` | the size at which a shard splits (512 MiB) |
| `--split-above-in-pages <bytes>` | the same for a shard with keys that were [moved to pages](#move-keys) (8 GiB) |
| `--split-busier <writes>,<reads>` | the requests a second above which a shard splits (5000 and 20000) |
| `--lost-after <seconds>` | how long a node may be silent before [others take its replicas over](cluster.md#where-replicas-are) (1800) |
| `--keep-free <percent>` | how much of its disk the node keeps free: it takes in no replica that would leave less (20) |
| `--memory <MiB>` | how much [memory the keys and graphs of its shards](cluster.md#memory) take together before some stay on disk alone (half of what the node may use) |
| `--room <GiB>` | disk space to offer for the pieces of [large files](storage.md) |
| `--place <region>/<data center>` | where the node stands |
| `--archive <archive>` | sends what is committed to an [archive](backup.md). `--archive-days <n>` says how far it goes back (7) |
| `--archive-keys <file>` | the access key of the bucket that holds the archive |
| `--archive-seal <file>` | the keys that [seal](backup.md#seal-the-archive) it |
| `--awake <µs>` | has a task that waits for consensus stay awake for so long before it sleeps. A client that writes alone waits less, and one core is kept busy: only for a node with cores to spare |
| `--bft <charter>` | runs a member of a [`bft` shard](bft.md) (repeat) |
| `--charter <charter>` | a `bft` space, a registry or a directory that the node keeps no replica of (repeat) |
| `--founding <n>` | how many shards a [directory](shared-shards.md#give-a-space-a-shard-of-its-own) may have the node start |

### Models, metrics and the console

| Option | What it does |
| --- | --- |
| `--models <file>` | the models that [apps may ask](apps.md#ask-a-model), one on each line: `<name> <url> [<key>]` |
| `--embedder <sha256>=<path>` | the model that finds passages [by meaning](search.md), and nodes of a graph [by their texts](queries.md#what-is-nearest-to-something) |
| `--reranker <sha256>=<path>` | the model that orders the best results again |
| `--judge <sha256>=<path>` | the decision model, a GGUF file, for searches that are `judged` |
| `--judge-server <program>` | the program that runs it (`llama-server`, of llama.cpp) |
| `--metrics <addr>` | serves metrics for Prometheus, at `/metrics` |
| `--console <addr>` | serves the [console in a browser](browser.md) |

## The console

A node reads these from its standard input, one a line. `<name>` is a space, `<id>` a node or a
shard. Ranges of keys are written `<start>..<end>`, or `<start>..` for all that follow.

### Keys and shards

| Command | What it does |
| --- | --- |
| `put <key> <value>`, `del <key>`, `get <key>` | write, remove and read a key. Each may end with `in <name>` |
| `split <key>` | splits the shard that holds a key, there. It may end with `in <name>` |
| `split slot <n>` | splits `default` where a slot of [Redis Cluster](redis.md#redis-cluster) begins |
| `logs @node [<option>…]` | shows [what happened to the nodes](cluster.md#what-happened-to-the-nodes) |
| `shards` | lists every shard: its keys, epoch, space and replicas |
| `load` | shows how busy each shard is, and where it would split evenly |
| `collect` | forgets old decisions on transactions across shards at once |
| `reap` | removes expired values at once |
| `gql <name> <statement>` | asks the graph of a space ([GQL and SQL](queries.md)) |
| `statements <name> [<option>…]` | shows [how often each statement was asked](queries.md#see-what-costs-time) of a space, on every node, and how long it took |
| `logs <name> @database [<option>…]` | shows [the statements that were slow or failed](queries.md#see-each-one-that-is-slow-or-fails) |
| `searchable <name> text` | indexes a space for [search](search.md): `text`, `reranked`, `judged` or `none` |
| `search <name> <query>` | searches it |

### Nodes

| Command | What it does |
| --- | --- |
| `status` | shows the role, the leader and the log of each replica here |
| `members` | lists the voters and learners of each shard |
| `add <id> <addr> <key>`, `promote <id>`, `remove <id>` | [change the nodes](cluster.md#add-and-remove-nodes) of the cluster |
| `drain <id>`, `undrain <id>` | [moves every shard off a node](cluster.md#add-and-remove-nodes) before it is removed, or lets it hold shards again |
| `level` | shows which [level](cluster.md#levels) the shards of `cft` spaces are on, what comes next, and which nodes may stop now |
| `level raise`, `level settle`, `level lower` | try the next level now, keep it for good, or go back to the one before |
| `level hold`, `level resume` | keep the level from going up by itself, or let it again |
| `lead <shard> <id>` | has the leader of a shard, on this node, hand its lead to another voter |
| `forfeit <shard>` | has the replica of a shard on this node [go on without what its disk lost](cluster.md#when-a-disk-loses-data) |
| `senders` | lists [who asks too often](protection.md#who-asks-too-often) of this node |
| `gateways` | lists where each node serves Redis clients, and its name if it has one |
| `rooms`, `dismiss <id>` | show and give up the nodes that keep [pieces of files](storage.md) |
| `backup <dir>` | writes every `cft` shard that this node holds, and its files, to a new directory, for `--restore` |
| `after <chore>` | answers once the next round of a background task is done, for scripts and tests |
| `quit` | stops the node |

### Spaces

| Command | What it does |
| --- | --- |
| `space <name> cft`, `spaces` | make a [space](cluster.md#spaces), and list them |
| `durability <name> …` | says [when a write is safe](cluster.md#durability): `sync`, `interval <ms>`, `leader <ms>` or `fast` |
| `protection <name> …` | says how a `cft` space protects its logs. `checksummed`, the default, finds damage. `signed` also chains the entries and signs them with the node's key, so that a log changed on disk is found when it is opened |
| `mix <name> <name>` | lets [one transaction span](cluster.md#transactions-across-spaces) a `cft` and a `bft` space |

### Move keys

A `cft` space keeps its keys in memory as far as [there is room](cluster.md#memory). Its operator can
keep a range on disk alone, or move a range to another space:

| Command | What it does |
| --- | --- |
| `operator` | makes this node's caller key the operator, whose node signs the moves. With a key, hands that to someone else |
| `move <name> <range> to pages` | keeps the range on disk alone, in pages. `to memory` lets it back into memory |
| `move <name> <range> into <name>` | moves the range into a `bft` space |
| `move <name> <range> flush <name>` | writes the range into another `cft` space now and then: `every <ms>` or `above <bytes>` |
| `flush <serial>`, `stop <serial>` | run a round of that now, and stop it |
| `moves` | lists the moves, and how far they are |

### Apps

[Install an app](apps.md#install-an-app) and [Limits](apps.md#limits) explain these.

| Command | What it does |
| --- | --- |
| `install`, `try`, `switch`, `rollback`, `uninstall` | change the version that an app runs |
| `apps` | lists the apps of every space, their limits and what they used |
| `logs <name> <app> [<option>…]` | shows [what the calls of an app logged](apps.md#read-its-logs), on every node |
| `rollout <name> <app>` | tells how far a version is that [some people get first](apps.md#give-a-new-version-to-some-people-first). `begin`, `next`, `hold`, `resume` and `abort` after it steer it |
| `errors <name> <app>`, `pages <name> <app>` | show [why it failed, and how its pages were answered](apps.md#watch-an-app) |
| `config <name> <app> <file>` | gives an app's [setup](apps.md#set-an-app-up-once) what it reads, or `none` |
| `migrations <name> <app>` | tells how far [the app's data](apps.md#change-the-data-an-app-keeps) is with a change of its format |
| `history <name> <app>` | tells [who published which version, and when](apps.md#see-who-published-what) |
| `controllers <name>` | lists or sets the keys that may change the apps from elsewhere |
| `publishers <name>` | lists, adds or removes the [CI jobs](apps.md#let-a-ci-service-publish-an-app) that may |
| `grant <name> <app> <grant>…` | what an app may reach beside its own keys: `read:<prefix>`, `write:<prefix>`, `read-graph`, `write-graph` or `none` |
| `reads <name> <app> agreed\|one-node` | how many nodes [answer the reads](apps.md#let-one-node-answer-reads) of an app in a `bft` space |
| `outcalls <name> <place>…` | where the apps may [call out to](apps.md#call-out-over-http) |
| `sign-ins <name> <app>…` | the apps whose word the space takes for who signed in, each as `<space number>/<app>`, or `none` |
| `writers <name> apps` | lets only apps write the space, or `anyone` |
| `fuel`, `read-fuel`, `memory`, `http`, `sizes`, `limit` | set [limits](apps.md#limits) |
| `pause <name> <app> [<METHOD>] [<path>] for <time>` | [lets nobody ask an app](apps.md#pause-an-app) for this for a while |
| `unpause <name> <app>`, `pauses <name> <app>` | let it be asked again, and list what is paused |

### Committees

[Byzantine fault tolerant spaces](bft.md) explains these.

| Command | What it does |
| --- | --- |
| `committees` | shows the epoch, the [level](bft.md#levels) and the members of each `bft` shard here |
| `turns` | shows how many of its last turns to lead each member missed |
| `renew <id>`, `endorse <file>`, `change <file>` | [change a committee](bft.md#change-the-committee) |
| `replacements <id>`, `replace <id>` | show and replace [members that stopped](bft.md#replacing-members-automatically) |
| `divide <id>` | votes to split a shard that grew too large, as the node does on its own |
| `registry <id>`, `find <charter> <name>` | look into [the registry](bft.md#the-registry) |
| `vouch <file>`, `register <file>` | sign and submit [a record](bft.md#record-something) |
| `list <id>` | hands a shard proofs of what the registry lists for it |
| `terms`, `vouchers` | show whom each shard believes about transactions across shards, and the lines that have another shard believe it |
| `consent <file>`, `amend <file>` | sign and submit a change of that |
| `convey <id> <id> …`, `carry <name> <id>` | agree that one `bft` shard hands keys to another, and carry them |
| `tenants <id>`, `tenant <id> …` | manage [shared shards](shared-shards.md) |
