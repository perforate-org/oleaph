//! The command line.
//!
//! ```text
//! oleaph --version
//! oleaph key <dir> [--secret | --url <host>:<port> | --enrolment | --vote <shard>|standby | --caller | --caller-key | --publisher]
//! oleaph pass <dir> <database> [--for <time>]
//! oleaph console <dir> [--at <origin>]
//! oleaph run --id <n> --dir <dir> --listen <addr> [--peer <n>=<addr>,<key>]... [--client <key>]... [--guests <n>] [--connections-each <n>] [--unanswered <MiB>] [--proxies <address>,...] [--founding <n>] [--bft <charter>]... [--charter <charter>]... [--split-above <bytes>] [--split-above-in-pages <bytes>] [--split-busier <writes>,<reads>] [--memory <MiB>] [--lost-after <seconds>] [--keep-free <percent>] [--metrics <addr>] [--console <addr>] [(--redis <addr> [--redis-db <n>=<name>]... | --redis-cluster <addr> [--redis-cluster-name <host>]) [(--redis-anyone | [--redis-passwords <file>] [--redis-writer <principal>]...) [--redis-cert <pem> --redis-key <pem>]]] [(--http <addr> | --https <addr> [--https-cert <pem> --https-key <pem>] [--https-acme <authority> [--https-acme-root <pem>] [--https-acme-in <space> --https-acme-seal <file>]] [--http <addr>]) [--http-callers classical [--http-ic-root-key <key>]] [--http-apps <origin> [--http-domains <addr>]] [--http-pages <MiB>,<MiB>] [--http-publish-ca <pem>] [--http-gql <space>]... [--http-search <space>]...] [--postgres <addr> (--postgres-anyone | [--postgres-writer <principal>]... [--postgres-open <space>]...) [--postgres-cert <pem> --postgres-key <pem>]] [--s3 <addr> --s3-keys <file>] [--room <GiB> [--place <region>/<data center>]] [--embedder <sha256>=<path>] [--reranker <sha256>=<path>] [--judge <sha256>=<gguf> [--judge-server <program>]] [--awake <µs>] [--archive <archive> [--archive-days <n>]] [--archive-keys <file>] [--archive-seal <file>] [--found | --restore <backup> | --restore <archive> --at <moment>]
//! oleaph search --dir <dir> [--listen <addr>] [--admin-key <file>] [--sources <file>] [--embedder <sha256>=<path>] [--reranker <sha256>=<path>]
//! oleaph archive <archive> [--archive-keys <file>] [--archive-seal <file>]
//! oleaph seal <file>
//! oleaph recovery <file> --archive-seal <file> [--split <needed>/<all>]
//! oleaph recover <archive> --recovery <file>... --to <file> [--archive-keys <file>]
//! oleaph reseal <archive> --archive-seal <file> [--archive-keys <file>]
//! oleaph rewind <archive>... --charter <charter> [--shard <id>] --at <moment> --to <dir> [--archive-keys <file>] [--archive-seal <file>]
//! oleaph client --dir <dir> (--peer <n>=<addr>,<key> | --charter <charter>)... [--space <name>] ((get <key> | put <key> <value> | del <key> | search <query>) [in <name>])...
//! oleaph apps --dir <dir> (--peer <n>=<addr>,<key> | --charter <charter>)... [--space <name>] <change>
//! oleaph deploy <app> [--preview] [--from <folder>] --dir <dir> (--peer <n>=<addr>,<key> | --charter <charter>)... [--space <name>]
//! oleaph deploy <app> [--preview | --pr <number> [--close]] [--from <folder>] [--audience | --live | --key <dir> [--repository <name>] [--branch <name>]] [--to <https url> --publisher <number> [--space <name>]] [--after <turn>] [--older-go]
//! oleaph follow <app> --key <dir> --repository <url> --folder <dir> [--branch <name>] [--signers <file>] [--preview] [--settings <file>] [--every <minutes> | --once] -- <program>...
//! oleaph radicle <app> --key <dir> --settings <file> [--branch <name>] [--preview] [--storage <dir>] -- <adapter>...
//! oleaph link <app> --to <https url> [--repository <url>] [--branch <name>] [--candidate|--live] [--bucket <name>] [--build <command>] [--ca <pem>] --dir <dir> (--peer <n>=<addr>,<key> | --charter <charter>)... [--space <name>]
//! oleaph logs <app> [--follow] [--level <level>] [--since <15m|2h|7d|moment>] [--request <number>] [--where <field>=<value>]... [--text <text>] [--last <n>] --dir <dir> (--peer <n>=<addr>,<key> | --charter <charter>)... [--space <name>]
//! oleaph forward <places> [<app>]... [--once] --dir <dir> (--peer <n>=<addr>,<key> | --charter <charter>)... [--space <name>]
//! oleaph statements [--values <time>|off] [--since <15m|2h|7d|moment>] [--by total|count|mean|longest|failed] [--most <n>] --dir <dir> (--peer <n>=<addr>,<key> | --charter <charter>)... [--space <name>]
//! oleaph space --dir <dir> (--peer <n>=<addr>,<key> | --charter <charter>)... (open <name> | open-for <name> <principal> | move <name> <shard> | reserve <name> <shard> [like <shard>] | pay <name> <credits> | balance <name> | erase <name> | restore <name> (--at <moment> | --cancel))
//! oleaph redis --dir <dir> (--peer <n>=<addr>,<key> | --charter <charter>)... [--space <name>] [--listen <addr>] [(--redis-anyone | [--redis-passwords <file>] [--redis-writer <principal>]...) [--redis-cert <pem> --redis-key <pem>]]
//! oleaph redis-password <name> <space> read|write
//! oleaph mcp --dir <dir> (--peer <n>=<addr>,<key> | --charter <charter>)... [--space <name>]
//! oleaph operator (key <file> | sign <file> <statement>)
//! oleaph keep <bucket> [at <place>]... [nowhere] --dir <dir> (--peer <n>=<addr>,<key> | --charter <charter>)... [--space <name>]
//! oleaph keeper <places> --seal <file> [--every <minutes> | --once] --dir <dir> (--peer <n>=<addr>,<key> | --charter <charter>)... [--space <name>]
//! oleaph keeper <places> --seal <file> [--every <minutes> | --once] --archive <archive> --as <name> [--archive-keys <file>] [--archive-seal <file>]
//! oleaph kept <places> --seal <file> [--at <moment>]
//! oleaph bring <copy> from <places> --seal <file> [--at <moment>] to <bucket> --dir <dir> (--peer <n>=<addr>,<key> | --charter <charter>)... [--space <name>]
//! oleaph bring <copy> from <places> --seal <file> [--at <moment>] --archive <archive> [--archive-keys <file>] [--archive-seal <file>]
//! oleaph carry <places> from <place> to <place>
//! oleaph check <places> [at <place>]... [--mend]
//! oleaph prune <places> --seal <file> [at <place>]... [--days <n>]
//! oleaph daemon <daemon> --dir <dir> (--peer <n>=<addr>,<key> | --charter <charter>)... [--space <name>] (--discord-token <file> [--discord <gateway>,<api>] | --slack-tokens <file> [--slack <url>] | --telegram-token <file> [--telegram <url>] | --twitch-credentials <file> [--twitch <url>] | --serve | --serve-space <space>) [--serve] [--serve-space <space>]... [--redis <addr>] [--app <app>[.<space>]]... -- <program> [<argument>]...
//! ```
//!
//! A client's operations run as one transaction, across every shard they
//! touch. Each names a key of the space its `in` names, or else of
//! `--space`, or else of `default`. Spaces of different
//! assurances mix only where the meta shard gives them leave (the
//! console's `mix`).
//!
//! `search` stands outside the transaction: it shows the passages of a
//! searchable space that best match its query, one a line as
//! `<key> #<passage> <text>`, as each shard's leader finds them in the
//! index its node keeps.
//!
//! `oleaph apps` changes what a space installs, `--space` or else
//! `default`, as one of its controllers. The change is a line of the
//! [console](crate::console)'s without the space, such as
//! `install <app> <file>`, `config <app> <file>`, `try <app> <file>`, `rollback <app>`,
//! `uninstall <app>`, `reads <app> agreed|one-node` or `writers apps`; `versions <app>` changes nothing, and
//! tells which versions of an app the space keeps, a line each: `live`,
//! `before` or `tried`, and the 12 digits that `switch` takes, and `history <app>`
//! which versions a CFT space's app was given, when, and by whom. `rollout <app>`
//! tells how the version goes on that some people get first, and changes that
//! with `begin`, `next`, `hold`, `resume` or `abort`. `migrations <app>` tells how
//! far the shards are with a change of the format of the app's data. `pause <app> <path> for 1h`
//! has nobody ask it for the path for an hour, `unpause <app>` ends that, and
//! `pauses <app>` tells what nobody may ask it for. `publishers`
//! tells which jobs of CI services may put versions of a space's apps,
//! `publishers add` and `publishers remove` change that. A BFT
//! space's controllers are those its [charter](oleaph_charter) names:
//! one signs with its caller key. A CFT space's are the clients its
//! operator names with the console's `controllers`, by the keys they join
//! with; they change its apps, their grants and who writes it, and the
//! console the rest.
//!
//! `oleaph logs` shows what the calls of an app printed and came to, on every
//! node that ran them, as one of the space's controllers: the last 100, or as
//! many as `--last` says. `--request` takes the number that the header
//! `oleaph-request` of a response tells, `--where` a field of lines that are
//! JSON, and `--follow` goes on with what comes.
//!
//! `oleaph forward` sends what the apps of the space and its database log on
//! to where the file `<places>` says, a place on each line, until it is
//! stopped or, with `--once`, there is no more: `<name> otlp+<url> [<file>]`
//! is a collector of OpenTelemetry, which wants the headers in the file, and
//! the others are those of `oleaph keeper`, which get a file every five
//! minutes, or as many as `every <minutes>` says. It goes on from where it was
//! when it is started again with the same `--dir`.
//!
//! `oleaph statements` shows how often each statement in SQL and GQL was asked
//! of the space, on all nodes together, how long it took and how often it
//! failed, for the same controllers: those of the last day that took the
//! longest all in all, unless told otherwise. Statements that differ in values
//! alone are one, with a `?` for each value. `--values` has every node keep
//! the values of those that it logs, for an hour at most or until it is told
//! `off`.
//!
//! `oleaph deploy` puts an app in place with the files it answers from, as
//! one of the space's controllers too: what a build left in a folder,
//! `dist/oleaph` unless `--from` names another, whose shape
//! [`Built`](oleaph_deploy::Built) tells. The files go to a bucket of Oleaph
//! Storage first, those alone that are not there yet, compressed too. With
//! `--preview` the version that runs stays, and the new one is kept beside it
//! to be tried, as `try` does. With `--gradual` some people get it first, by the
//! steps that `rollout` in `oleaph.toml` says or else the default ones, as
//! `rollout begin` does, and without it too where the file says steps, unless
//! `--now` is there. `--leaving <n>` gives it to everybody at once though it
//! cannot write the format `n` that the data is in, so that no version before
//! can come back. A CI job puts it there as one of the app's
//! publishers: it asks the node at `--to`, or the one that `oleaph.toml` in
//! the folder it runs in says, and `--audience`
//! prints what its token is to be for.
//! `--live` prints what the live version was built with and from, for a job that
//! builds it again when Go has fixes: `--after` has that go live only while the
//! live version is of the turn that this told, and only if the space does not
//! have it already. A version of an older Go than the live one's is refused if
//! that has vulnerabilities which the newer does not, unless `--older-go` is
//! there.
//!
//! `oleaph link` has the CI jobs of a repository at GitHub or a GitLab do that
//! from then on: as one of the space's controllers it adds them to the app's
//! publishers, and it writes `oleaph.toml` and the service's file into the
//! folder it runs in.
//!
//! `oleaph space` opens a space that shares its shard with others,
//! or erases one with all it holds, as whoever owns it: it signs with its
//! caller key, and only the same key reads and writes the space. It
//! takes the charters of the directory that lists such spaces and of
//! the shards they are on, as does whoever uses one after. `open-for` opens
//! it for someone else, by the principal that `oleaph key <dir> --caller`
//! prints there: where the directory's charter has `opener` lines, only those
//! it names open any.
//!
//! `oleaph redis` joins the cluster as a client does, and serves the keys
//! of `--space`, or else of `default`, to Redis clients at
//! `--listen`, `127.0.0.1:6379` unless given: see [`oleaph_resp`]. It
//! writes to Byzantine fault tolerant shards as its own client, signing
//! with its caller key, so it is run by whoever owns the writes.
//!
//! `oleaph keep` has a bucket copied to the places it names, outside the
//! cluster, or `nowhere`, and says where it is copied and what the copies
//! hold. `oleaph keeper` makes the copies, every hour unless told: it knows
//! the places by the file `<places>`, a place on each line,
//! `<name> <directory>` or `<name> <url> <access key file>`, the URL being
//! that of a bucket of an S3 server and what its keys start with there. It
//! joins as a client does, so whoever owns the buckets runs it: only they
//! need the access keys and the file that `--seal` names, whose first key
//! seals what is copied (`oleaph seal` makes one). The access key needs no
//! leave to delete. `oleaph kept` lists the copies at the places, and
//! `oleaph bring` puts the objects of one, as of `--at` or as last copied,
//! into a bucket: neither needs the cluster they came from. See
//! [`oleaph_keeper`].
//!
//! With `--archive` they do the same for an archive that nodes send to with
//! that option, whose moments go back a week: a copy has what of it gives its
//! last moment back, with all that the cluster holds then, and stays until it
//! is pruned. The keeper copies it every day unless told, and needs to reach
//! the archive alone, not the cluster. `--as` tells it from other clusters', or
//! other members' where each sends to its own. `oleaph bring` puts the files of
//! a copy in an archive of its own, `--archive`, and says which moment `oleaph
//! run --restore`, or `oleaph rewind` for a BFT shard, gives back from there.
//!
//! The keeper reads a little of each copy back with every round, and puts
//! again what the place lost: all of a small one is read in a month. `oleaph
//! check` reads all that lies at the places, or at those it names, and with
//! `--mend` puts what is damaged there again, as another of them has it. What
//! is gone altogether it does not miss: `oleaph carry` puts at a place what
//! another has and it has not, with every moment the copies go back to. So
//! does a bucket move to another provider: `carry`, then `oleaph keep` with
//! the new place, then a round of the keeper, then `carry` once more for what
//! the old place got meanwhile, if its moments matter. Neither opens what it
//! reads, so neither needs `--seal`.
//!
//! `oleaph prune` removes from the places what is needed for no moment of the
//! last 90 days, or as many as `--days` says; what the bucket held last stays,
//! however long ago. It takes an access key that may delete, so its `<places>`
//! is another file than the keeper's, best kept elsewhere. Where there is
//! something to remove it first waits for four hours, during which and until
//! it ends the keeper leaves that copy alone, one place after the other.
//!
//! `oleaph daemon` runs a resident program, an unmodified Discord bot,
//! Slack app, Telegram or Twitch bot in Node.js, Bun or Python, whose state a CFT space keeps under
//! the name `<daemon>`: see [`oleaph_lenticel`]. Run it beside every node
//! that may run the program. One of them starts it; when that one dies, another
//! goes on within seconds, and each message is still handled. The bot's
//! token is in the file `--discord-token` or `--telegram-token` names, or those
//! of a Slack app that uses Socket Mode in the file `--slack-tokens` names: the
//! app's, which starts with `xapp-`, then the bot's. For Twitch the file
//! `--twitch-credentials` has the app's id, its secret and a refresh token of
//! the bot's user. The program itself never sees them. `--discord`, `--slack`,
//! `--telegram` and `--twitch` name another of these services, such as a
//! simulated one.
//! `--redis` keeps the program's data in the cluster too: the program finds
//! a Redis server at `<addr>`, port 0 standing for any free one, and its URL
//! in `REDIS_URL`. What it writes as it handles an event is stored once,
//! however often it starts over.
//! `--serve` hands the program what the apps of its space ask of it, one
//! request after the other. It takes them with an HTTP server of its own at
//! the port in `PORT`. A program that only does this needs no chat service.
//! `--serve-space` does so for the apps of a BFT space too. That space has to
//! let the daemon in with `daemons`, as for `--app` below.
//! `--app` lets the program call an app of the same space, by requests to
//! `http://<app>.oleaph.internal/`. What it changes there as it handles an
//! event is changed once, however often it starts over. `--app <app>.<space>`
//! is an app of a BFT space, at `http://<app>.<space>.oleaph.internal/`. That
//! space has to let the daemon in with `daemons`, by the principal that the
//! daemon prints as it starts.
//!
//! `--charter` names the [charter](oleaph_charter) of a BFT space, or
//! of the global registry. A client believes a BFT space's committee
//! only as its charter names it and as each committee since handed on, or
//! as the registry's committee proves it: what a `--peer` says of one is
//! only that it exists. With the registry's charter, a client also finds
//! spaces by their names there: a BFT space at its shard's
//! committee, a CFT one at its operator's region meta. With a charter it
//! needs no `--peer`. See [`oleaph_join::Anchors`].
//!
//! A node splits a shard it leads once the shard's state takes more than
//! `--split-above` bytes, [`Ceiling::DEFAULT`] unless given, or, for a
//! shard with keys its operator moved to pages, `--split-above-in-pages` bytes,
//! [`Ceiling::PAGED`] unless given. While its replica leads the meta
//! shard, it also has a shard busier than `--split-busier` writes or reads
//! a second over ten seconds, [`Heat::DEFAULT`] unless given, split where
//! its requests would fall on both sides, once another node could take
//! half of it.
//!
//! `oleaph key` prints the node's transport key, or with `--secret` the text
//! of its secret, which a client goes by as `OLEAPH_KEY`, or with `--url` the
//! URL that clients connect to it at, or with `--enrolment`
//! the key the registry of BFT shards records it under, or with `--vote
//! <shard>` the one it votes with as a member of a new shard's first
//! committee, for its charter, or with `--vote standby` the one it votes
//! with where it is seated next (see [`crate::charter::votes`]), or with
//! `--caller` the principal it signs BFT ingress as, for a charter's `writer` lines, or with
//! `--caller-key` the key behind that principal, which names the node's
//! operator in the global registry (see [`crate::charter::registration`]), or
//! with `--publisher` the principal that puts versions of apps with
//! `oleaph deploy --key <dir>`.
//!
//! `--bft` runs the node's replica of the BFT shard a
//! [charter](oleaph_charter) names. A node that serves clients from
//! inside starts from the same charters; `--charter` gives it those of
//! BFT spaces it keeps no replica of.
//!
//! `--client` names a client the node serves by its key: one that reads all
//! the node holds. With `--guests`, it also takes so many connections of
//! those whose keys it does not know, and each reads and writes what the
//! rules of a BFT shard let whoever it shows it speaks for: on a shard that
//! many spaces share, its own. No other shard shows a guest anything.
//!
//! `--connections-each` is how many connections over TCP the node takes at
//! once from one address, or from one network of the internet protocol's
//! sixth version: more than what it takes by itself ([`oleaph_doors`]) where
//! many clients share one, as behind a proxy on another machine.
//! `--unanswered` is how much memory it uses for what clients sent over TCP
//! and it has not answered: 512 MiB unless said otherwise. `--proxies` are
//! the addresses, or blocks of them such as `10.0.0.0/8`, of the proxies in
//! front of the node: it believes what they say in `X-Forwarded-For`, and
//! nobody else.
//!
//! `--founding` lets the node found so many shards beside those it keeps, that
//! many spaces share, as their directories ask it to: without it, none.
//!
//! `--metrics` serves the node's metrics over HTTP, at `/metrics`: also how far
//! the copies of the buckets are whose shards it leads.
//!
//! `--console` serves the node's console to browsers at `<addr>`: what the
//! node sees of itself and its cluster, for its operators alone
//! ([`oleaph_console`]). Whoever may write to the node's directory lets a
//! browser in: `oleaph console <dir>` prints a link to open in it, good
//! once and for ten minutes. A browser signs only at `https` or on the
//! machine itself, so one elsewhere reaches the console through SSH
//! (`ssh -L 7500:localhost:7500 …`), or through a proxy that speaks TLS,
//! whose origin `--at` names, such as `https://console.example`.
//!
//! `--redis` serves the default space to Redis clients from inside
//! the node, as `oleaph redis` does from outside: what the node leads it
//! answers without a round through the network. `--redis-cluster`
//! serves it as a node of a Redis Cluster whose nodes are the cluster's
//! nodes that serve Redis clients: a client that names a key whose shard
//! another such node leads is sent there with `MOVED`. With `--redis`,
//! each `--redis-db` names the space a client reaches once it selects
//! database `n`, from 1 on: database 0 is the default space, and the
//! only one a node of a Redis Cluster serves, as in Redis Cluster. Where
//! others than this machine reach it, whom it lets in is to be said, and
//! what they show is encrypted ([`Guarding`]).
//!
//! `--http` answers HTTP requests that call the apps spaces
//! installed, from inside the node: see [`oleaph_http`]. A request that
//! names its caller checks out only when every key of the caller's chain
//! stands against a quantum computer, unless `--http-callers classical`
//! lets classical keys sign too, as the P-256 keys of most passkeys do.
//! With it, `--http-ic-root-key` trusts the Internet Computer whose root
//! key it names (`mainnet`, or a local network's DER in hex), so that
//! users who sign in with Internet Identity call apps. The members of a
//! BFT space check callers by its charter instead, which has the same
//! two lines ([`oleaph_charter`]).
//! `--https` answers them over TLS, in HTTP/2 or HTTP/1.1, with no proxy in
//! front: `--https-cert` names the file of a certificate and those that vouch
//! for it, and `--https-key` that of its key, both in PEM, looked at every ten
//! seconds, so a renewed one needs no restart. `--https-acme <authority>`,
//! alone or beside them, has a certificate made for each other name that it
//! serves under `--http-apps`, when it is asked for first, and renewed, by
//! ACME ([`oleaph_acme`]), and agrees to that authority's terms:
//! `letsencrypt`, `letsencrypt-staging`, or the `https://` URL of another's
//! directory, for which the certificate in the file `--https-acme-root` may
//! vouch. The names have to lead to it, by port 443. Where they lead to several
//! nodes, `--https-acme-in <space>` has these share the certificates in a
//! crash fault tolerant space, sealed by the keys in the file
//! `--https-acme-seal`, which `oleaph seal` makes. `--http` beside it answers
//! nothing itself then, but sends whoever comes to the same over TLS.
//! `--http-apps <origin>` serves each app's handler at an origin of its
//! own, `<app>.<space>.<base>` below the origin
//! `<scheme>://<base>[:<port>]` ([`oleaph_http::Hosting`]), as
//! `http://localhost:8080` does with no DNS, and sends a browser that asks
//! for one at `/<space>/<app>/` there. `--http-domains <addr>` serves
//! apps at domains of their owners' own too, which the name server at
//! `<addr>`, such as the machine's own `127.0.0.53:53`, tells the apps of:
//! the domain names its app and the app its domain ([`oleaph_http::LISTED`]).
//! Whoever answers in that server's place could have a domain show another
//! app, so it is best one on the same machine. `--http-pages <MiB>,<MiB>`
//! says how much a node keeps, in memory and in files below `<dir>/pages`, of
//! the pages its apps draw and let it serve again: 64 and 1024 unless given,
//! and none on disk if that is 0. Those files can be removed at any time while
//! it is stopped. `--http-publish-ca <pem>` names a file of certificates in
//! PEM: a CI service whose own certificate they vouch for, such as a GitLab
//! inside a company, is asked for its keys as one that browsers trust is
//! ([`oleaph_publish`]). `--http-gql <space>`, once
//! for each, answers queries over a space's graph at
//! `/<space>/_gql` and `/<space>/_sql` too, whoever asks: a
//! query can read what `GRANT` let its signer see, or all of it where nobody
//! ever granted anything, and change nothing. `--http-search <space>`,
//! once for each, answers searches of a space's passages at
//! `/<space>/_search` and questions at `/<space>/_ask`, whoever asks:
//! they can show any passage it holds, whatever was granted.
//!
//! `--postgres` answers the clients of `PostgreSQL`, from inside the node,
//! in SQL over the graphs of spaces, each a database by its name: see
//! [`oleaph_postgres`]. A client shows who it is with a pass, which it gives
//! as its password and `oleaph pass` signs with the caller key of `<dir>`, for
//! an hour unless `--for` says otherwise, up to `7d`. It connects as the user
//! that is the key's principal, or as `public` and shows nothing. Those whom
//! a `--postgres-writer` names read and change every space. Others read
//! the spaces that a `--postgres-open` names, of each what `GRANT` let
//! them see, or all of it where nobody ever granted anything, and change
//! nothing. With `--postgres-anyone` instead, whoever connects, by any name,
//! reads and changes everything, for a network that only those reach who
//! may. Passes are taken over TLS, for which `--postgres-cert` names the file
//! of a certificate and those that vouch for it, and `--postgres-key` that of
//! its key, both in PEM, or from the same machine. The files are looked at
//! every ten seconds, so a renewed certificate needs no restart.
//!
//! `--s3` answers S3 requests for the buckets of spaces, from inside
//! the node: see [`oleaph_objects::s3`]. `--s3-keys` names the file of the
//! access keys it takes, a key on each line, `<id> <space> <secret>`
//! ([`oleaph_objects::s3::Keyring`]), read when the node starts.
//!
//! `--room` offers that many GiB of the node's disk for pieces of large
//! objects, whichever shards they are of ([`oleaph_meta::keepers`]). With
//! three nodes that do, or more, each piece of an object lies on another
//! one; with fewer, the replicas of its shard keep it whole. `--place` says
//! where the node stands, so that no more pieces lie in one region, or data
//! center, than may be lost.
//!
//! `--embedder` embeds the passages of searchable spaces, and the
//! queries that search them, with the model at `<path>`, once its bytes
//! hash to `<sha256>`, as `sha256sum` prints it. Unless given, search
//! matches words alone.
//!
//! `--reranker` reads the best of what a search that asks to be reranked
//! ([`oleaph_client::Quality::Reranked`]) finds in this node's indexes, with
//! the cross-encoder at `<path>` (such as hs-rerank-1), once its bytes hash
//! to `<sha256>`: on the node's CPU, all of it, for a fraction of a second.
//! Every node that leads a searchable shard needs it. Unless given, the node
//! fails such searches.
//!
//! `--judge` runs a judge beside the node, for searches that ask to be
//! judged ([`oleaph_client::Quality::Judged`]): llama.cpp's
//! `llama-server`, or `--judge-server`, serving the decision model at
//! `<gguf>` (a Clef-Flash-class model) on a local port, once its bytes
//! hash to `<sha256>`. The node starts it again whenever it stops, and
//! stops it as the node stops. Unless given, the node judges no search.
//!
//! `--memory` says how many MiB of memory the keys and the graphs of the
//! shards of this node may take together: past that, the shard that takes the
//! most keeps some on disk alone, what was read or written lately last. Unless
//! given, half the memory the node may use.
//!
//! `--lost-after` says how many seconds a node of a cluster of more than
//! three may be silent before others take over its shards: half an hour,
//! unless given. The node that leads the meta shard goes by its own.
//! `--keep-free` says how much of its disk this node keeps free, in percent:
//! it takes in no replica that would leave it less. A fifth, unless given.
//!
//! `--awake` keeps a task that awaits a CFT replica's answer awake for
//! up to that many microseconds, while no other task awaits one, before
//! it sleeps (see [`Waiting::Awake`]). It saves a lone client's write a
//! wake-up for a core kept busy meanwhile: for a node with cores of its
//! own. Unless given, tasks sleep at once.
//!
//! `search` runs a search engine on this machine alone: a node that needs
//! no other and founds what it needs in `<dir>`, and that puts, removes and
//! finds documents over HTTP at `--listen`, `127.0.0.1:7700` unless given
//! ([`oleaph_search`]). It asks nobody who they are, so it takes an address of
//! the machine's own only, unless `--admin-key` names the file of the key that
//! may do everything: then everyone shows one. `--embedder` and `--reranker` are as above, and a
//! reranker reads the best of what every search finds. It has no console, and
//! runs until it is told to end.
//!
//! `--restore` founds a new cluster from a backup the console's `backup`
//! wrote: the node holds every shard of it, as their only voter, and
//! other nodes join it as learners.
//!
//! `--archive` has the node send what the CFT shards it leads apply, and
//! images of them, to `<archive>`, which every node of the cluster names
//! and reaches ([`oleaph_raft::Archive`]): a directory, or a bucket of an
//! S3 server, `https://<host>/<bucket>[/<prefix>]`, that is there. The file
//! `--archive-keys` names holds the access key to a bucket: `<id> <secret>
//! [<region>]` ([`oleaph_objects::s3::Credentials`]). `--restore` with `--at` founds a new
//! cluster from such an archive, every shard as it was at `<moment>`, such
//! as `2026-12-23T15:00:00+09:00`; it archives, if at all, to another one.
//! `oleaph archive` shows which moments an archive gives back: at least
//! those of the last seven days, or as many as `--archive-days` says, which
//! is no more than any charter's `archive` line lets the node keep.
//!
//! `--archive-seal` names a file of keys that every file of the archive is
//! sealed with before it is sent ([`oleaph_seal`]): whoever keeps the
//! archive can then neither read it nor change it unseen, and whoever loses
//! the keys has lost it. An archive is sealed from its first file on, or
//! not at all. `oleaph seal` makes such a file, or adds a new key to it.
//! The first key seals and each opens, so a new one takes over once every
//! node has it and it is moved to the front; `oleaph reseal` then seals
//! with it what the others had sealed.
//!
//! `oleaph recovery` makes a key to keep offline, whole or, with `--split
//! 2/3`, in three files of which any two will do. It adds that key's closing
//! half to the file of `--archive-seal`, whose nodes then leave copies of
//! the sealing keys in the archive that the recovery key alone opens:
//! `oleaph recover` writes them to a new such file. The recovery key stays
//! the same as the sealing keys change.
//!
//! A member of a BFT shard's committee archives what the committee decided
//! too, for itself: no other member need archive, or be believed.
//! `oleaph rewind` checks such an archive against the shard's `--charter`,
//! writes the shard's state at the moment into the directory `--to` names,
//! and prints the `restored` line that has a new charter start from it
//! ([`charter`](crate::charter)). When the space lay in several shards by
//! then, the state is that of them all; those whose committees no one member
//! was in all of take the archives of several. A shard that spaces share is
//! taken back alone, and `--shard` takes back one that was founded beside it,
//! which has no charter, instead.

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::num::{NonZeroU32, NonZeroU64, NonZeroUsize};
use std::path::{Path, PathBuf};
use std::time::Duration;

use oleaph_bft::Credits;
use oleaph_crypto::{KeyPurpose, Principal, ResistantKey, from_hex};
use oleaph_doors::Proxies;
use oleaph_infer::ModelFile;
use oleaph_join::{Entry, HostPort, peer};
use oleaph_judge::Launch;
use oleaph_lenticel::DaemonName;
use oleaph_meta::SpaceName;
use oleaph_meta::keepers::Keeper;
use oleaph_raft::Rate;
use oleaph_raft::{NodeId, Peer, Waiting};
use oleaph_shard::{Ceiling, Reading, ShardId};
use oleaph_storage::{End, Keeping, Medium, Span};

use crate::args::archival::moment::Moment;
use crate::args::archival::program::Fetching;
use crate::args::archival::recovery::{Making, Recovering};
use crate::args::archival::{Archival, Opening, Place, Told};
use crate::args::installation::Inquiry;
use crate::args::keeping::forwarding::Forwarding;
use crate::args::keeping::tending::{Carrying, Checking, Pruning};
use crate::args::keeping::{Assigning, Bringing, Offer, Rounds, Showing};
use crate::args::looking::{Counting, Looking, Tracing};
use crate::args::platform::Work;
pub use crate::args::platform::{BadCallee, Callee};
use crate::args::project::deploying::Deploying;
use crate::args::project::following::Following;
use crate::args::project::linking::Linking;
use crate::args::project::radicle::Radicle;
use crate::args::seating::Seating;
use crate::args::upkeep::Upkeep;

pub mod archival;
mod doors;
pub mod installation;
mod inviting;
pub mod keeping;
pub mod looking;
pub mod platform;
pub mod project;
pub mod seating;
pub mod upkeep;

use doors::Databases;
pub use doors::{
    Answering, Certificate, Entrances, Guarding, Http, Identity, Issued, LetIn, Listing, Numbered,
    Pages, Passing, Postgres, Redis, Served,
};
pub(crate) use doors::{Held, Kept};
pub use inviting::Inviting;

/// What the process was asked to do.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Invocation {
    /// Create the node secret in a directory, if there is none, and print
    /// the public key of one purpose: the transport's, the caller's or the
    /// one it is enrolled under.
    Key(PathBuf, KeyPurpose),
    /// Print the secret in this directory, creating it if there is none: the
    /// text that a client goes by in place of the directory.
    Secret(PathBuf),
    /// Print the URL that clients connect to the node of this directory at,
    /// which is there.
    Url(PathBuf, HostPort),
    /// Print the public key the node of a directory votes with in a seat
    /// it is to take, drawn if there is none yet.
    Vote(PathBuf, Seating),
    /// Print the version, which nodes and clients share to talk.
    Version,
    /// Create the node secret in a directory, if there is none, and print
    /// the principal of one purpose's: the one the node signs BFT ingress as,
    /// or the one it puts versions of apps as.
    Principal(PathBuf, KeyPurpose),
    /// Sign a pass that lets a client of `PostgreSQL` in as the principal of
    /// a directory, whose secret is created if there is none.
    Pass(Passing),
    /// Make a password for Redis clients.
    RedisPassword(Listing),
    /// Create an operator's secret in a file, if there is none, and print
    /// the pair of keys it signs registrations with.
    Operator(PathBuf),
    /// Sign a registration's statement, in hex as a node's console prints
    /// it, with the operator's secret in a file.
    OperatorSign(PathBuf, Vec<u8>),
    /// Show the moments the archive at a place gives back.
    Archive(Place),
    /// Show the programs that wrote an archive, or take one out of it.
    Program(Fetching),
    /// Add a new key to the file of those that seal an archive.
    Seal(PathBuf),
    /// Make a recovery key for the keys that seal an archive.
    Recovery(Making),
    /// Bring back the keys that seal an archive.
    Recover(Recovering),
    /// Seal the archive at a place with the first of its keys alone.
    Reseal(Place),
    /// Write a BFT shard's state at a moment, from what a member archived,
    /// for a new charter to start from.
    Rewind(Rewinding),
    /// Print a link that has a browser operate the node of a directory.
    Console(Inviting),
    /// Run a replica.
    Run(Box<Settings>),
    /// Run operations on a cluster as a client.
    Client(Session),
    /// Change what a space installs, as one of its controllers.
    Apps(Installing),
    /// Put an app and its files in place, as one of the controllers of its
    /// space or as a CI job.
    Deploy(Deploying),
    /// Put an app in place each time a branch of a git repository is at
    /// another commit.
    Follow(Following),
    /// Put an app in place each time a Radicle node's CI broker tells of new
    /// code: this is run by the broker.
    Radicle(Radicle),
    /// Have the CI jobs of a repository deploy an app.
    Link(Box<(Joining, Linking)>),
    /// Show what an app of a space logged, as one of the space's controllers.
    Logs(Looking),
    /// Tell what a space holds, and what changes in it.
    Changes(Tracing),
    /// Send what a space logs on to elsewhere, as one of its controllers.
    Forward(Forwarding),
    /// Show how often the statements that a space was asked were asked, as one
    /// of the space's controllers.
    Statements(Counting),
    /// Open or erase a space that shares its shard with others.
    Space(Lodger),
    /// Serve a space of a cluster to Redis clients.
    Redis(Gateway),
    /// Serve a space of a cluster to an AI as an MCP server, over
    /// standard input and output.
    Mcp(Joining),
    /// Say where a bucket is copied to.
    Keep(Assigning),
    /// Copy the buckets of a space to where they are to be copied.
    Keeper(Rounds),
    /// Show the copies at some places.
    Kept(Showing),
    /// Bring a bucket back from its copies.
    Bring(Bringing),
    /// Have a place hold the copies that another holds.
    Carry(Carrying),
    /// Read the copies at some places back, all of them.
    Check(Checking),
    /// Remove what is too old from the copies at some places.
    Prune(Pruning),
    /// Run a resident program whose state a space of a cluster keeps.
    Daemon(Resident),
}

/// How a BFT shard is taken back to a moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rewinding {
    from: Vec<Place>,
    charter: PathBuf,
    shard: Option<ShardId>,
    at: Moment,
    to: PathBuf,
}

impl Rewinding {
    /// The archives: one at least.
    #[must_use]
    pub fn from(&self) -> &[Place] {
        &self.from
    }

    /// The charter of the shard.
    #[must_use]
    pub fn charter(&self) -> &Path {
        &self.charter
    }

    /// The shard, if it is another than the charter's.
    #[must_use]
    pub const fn shard(&self) -> Option<ShardId> {
        self.shard
    }

    /// The moment.
    #[must_use]
    pub const fn at(&self) -> Moment {
        self.at
    }

    /// The directory the state goes to.
    #[must_use]
    pub fn to(&self) -> &Path {
        &self.to
    }
}

/// How a client joins a cluster: who it is, where it first asks, and the
/// space it works in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Joining {
    entry: Entry,
    space: SpaceName,
}

impl Joining {
    /// Who the client is, whom it first asks and whom it believes.
    #[must_use]
    pub const fn entry(&self) -> &Entry {
        &self.entry
    }

    /// The space it works in, unless told another.
    #[must_use]
    pub const fn space(&self) -> &SpaceName {
        &self.space
    }
}

/// The options of [`Joining`], read one at a time, as `client` and
/// `redis` share them.
#[derive(Debug, Default)]
struct Joins {
    dir: Option<PathBuf>,
    peers: Vec<(NodeId, Peer)>,
    charters: Vec<PathBuf>,
    space: Option<SpaceName>,
}

/// Whether an argument was one of the options that were asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Taken {
    Taken,
    Other,
}

impl Joins {
    /// Has it name the space that `verb` is given: one at a time, which
    /// only this names.
    fn name(&mut self, verb: &'static str, given: Option<String>) -> Result<(), UsageError> {
        let name = given.ok_or(UsageError::Missing(verb))?;
        let named = self.space.replace(space(verb, &name)?);
        if named.is_some() {
            return Err(UsageError::Option(format!("{verb} {name}")));
        }
        Ok(())
    }

    /// Takes `arg`, with its value from `args`, if it is one of the
    /// options.
    fn take(
        &mut self,
        arg: &str,
        args: &mut impl Iterator<Item = String>,
    ) -> Result<Taken, UsageError> {
        let mut value = |option: &'static str| args.next().ok_or(UsageError::Missing(option));
        match arg {
            "--dir" => self.dir = Some(PathBuf::from(value("--dir")?)),
            "--peer" => self.peers.push(read("--peer", &value("--peer")?, peer)?),
            "--space" => {
                self.space = Some(space("--space", &value("--space")?)?);
            }
            "--charter" => self.charters.push(PathBuf::from(value("--charter")?)),
            _ => return Ok(Taken::Other),
        }
        Ok(Taken::Taken)
    }

    /// An option that was given, if any was.
    fn named(&self) -> Option<&'static str> {
        [
            self.dir.as_ref().map(|_| "--dir"),
            self.peers.first().map(|_| "--peer"),
            self.charters.first().map(|_| "--charter"),
            self.space.as_ref().map(|_| "--space"),
        ]
        .into_iter()
        .flatten()
        .next()
    }

    /// The space they name, for `option`, which goes without the others.
    fn space_alone(mut self, option: &'static str) -> Result<SpaceName, UsageError> {
        let space = self.space.take().unwrap_or_else(SpaceName::default_name);
        self.named()
            .map_or(Ok(space), |other| Err(UsageError::Both(option, other)))
    }

    /// The joining the options describe: a directory, and a peer or a
    /// charter.
    fn joining(self) -> Result<Joining, UsageError> {
        if self.peers.is_empty() && self.charters.is_empty() {
            return Err(UsageError::Missing("--peer"));
        }
        Ok(Joining {
            entry: Entry::new(
                self.dir.ok_or(UsageError::Missing("--dir"))?,
                self.peers,
                self.charters,
            ),
            space: self.space.unwrap_or_else(SpaceName::default_name),
        })
    }
}

/// What a client does: how it joins its cluster, and the operations of
/// its transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    joining: Joining,
    ops: Vec<(Op, Option<SpaceName>)>,
}

impl Session {
    /// How the client joins its cluster.
    #[must_use]
    pub const fn joining(&self) -> &Joining {
        &self.joining
    }

    /// The operations, in order, each with the space whose key it
    /// names.
    pub fn ops(&self) -> impl Iterator<Item = (&SpaceName, &Op)> {
        self.ops
            .iter()
            .map(|(op, within)| (within.as_ref().unwrap_or(&self.joining.space), op))
    }
}

/// What a controller changes of the apps of a space, and how it joins
/// the space's cluster.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installing {
    joining: Joining,
    inquiry: Inquiry,
}

impl Installing {
    /// How the controller joins its cluster, and what it asks.
    #[must_use]
    pub fn into_parts(self) -> (Joining, Inquiry) {
        (self.joining, self.inquiry)
    }
}

/// Who opens, moves, pays for or erases a space that shares its shard with
/// others: how it joins the cluster, to work in that space, and which of
/// these.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lodger {
    joining: Joining,
    lodges: Lodges,
}

impl Lodger {
    /// How it joins its cluster, and the space it is about.
    #[must_use]
    pub const fn joining(&self) -> &Joining {
        &self.joining
    }

    /// What it does with the space.
    #[must_use]
    pub const fn lodges(&self) -> Lodges {
        self.lodges
    }
}

/// What becomes of a space that shares its shard with others.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Lodges {
    /// It is opened.
    Open,
    /// It is opened for this principal, whose it then is.
    OpenFor(Principal),
    /// It is moved to this shard, which others share too.
    Move(ShardId),
    /// It is moved to this shard, which holds it alone from then on.
    Reserve(ShardId),
    /// The committee of the second shard is asked to found the first, which
    /// is not there yet, for it to move to and be held there alone.
    Found(ShardId, ShardId),
    /// Its shard is told that so much was paid for it in all.
    Pay(Credits),
    /// What is left of that is shown.
    Balance,
    /// It is erased, with all it holds.
    Erase,
    /// It is brought back as it was at the moment.
    Restore(Moment),
    /// It stays as it is, though it was to be brought back.
    Keep,
}

/// A gateway that serves one space of a cluster to Redis clients:
/// how it joins the cluster, and where it listens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gateway {
    joining: Joining,
    listen: SocketAddr,
    guarding: Guarding,
}

impl Gateway {
    /// Where Redis listens unless told otherwise: its own port, on this
    /// host alone.
    pub const DEFAULT_LISTEN: SocketAddr =
        SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 6379);

    /// How the gateway joins its cluster, and the space it serves.
    #[must_use]
    pub const fn joining(&self) -> &Joining {
        &self.joining
    }

    /// Whom it lets in.
    #[must_use]
    pub const fn guarding(&self) -> &Guarding {
        &self.guarding
    }

    /// Where it takes Redis clients.
    #[must_use]
    pub const fn listen(&self) -> SocketAddr {
        self.listen
    }
}

/// A resident program, such as a bot in a chat, and how it joins the cluster
/// that keeps its state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resident {
    joining: Joining,
    daemon: DaemonName,
    work: Work,
    redis: Option<SocketAddr>,
    apps: BTreeSet<Callee>,
    program: String,
    args: Vec<String>,
}

impl Resident {
    /// How it joins its cluster, and the space that keeps its state.
    #[must_use]
    pub const fn joining(&self) -> &Joining {
        &self.joining
    }

    /// The name its state is under.
    #[must_use]
    pub const fn daemon(&self) -> &DaemonName {
        &self.daemon
    }

    /// What the program handles.
    #[must_use]
    pub const fn work(&self) -> &Work {
        &self.work
    }

    /// Where the program finds a Redis server that keeps its data in the
    /// cluster, if it is to have one.
    #[must_use]
    pub const fn redis(&self) -> Option<SocketAddr> {
        self.redis
    }

    /// The apps that the program calls, each at a host of its own.
    pub fn apps(&self) -> impl Iterator<Item = &Callee> {
        self.apps.iter()
    }

    /// The program, and its arguments.
    #[must_use]
    pub fn program(&self) -> (&str, &[String]) {
        (&self.program, &self.args)
    }
}

/// One operation of a client's transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Op {
    /// Read a key.
    Get(Vec<u8>),
    /// Set a key.
    Put(Vec<u8>, Vec<u8>),
    /// Remove a key.
    Delete(Vec<u8>),
    /// Search a space's passages.
    Search(String),
}

/// How a replica runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    id: NodeId,
    dir: PathBuf,
    listen: SocketAddr,
    peers: Vec<(NodeId, Peer)>,
    callers: Callers,
    founding: usize,
    /// The files of the charters of the BFT shards it is seated at.
    charters: Vec<PathBuf>,
    trusted: Vec<PathBuf>,
    ceilings: Ceilings,
    upkeep: Upkeep,
    shown: Shown,
    redis: Option<Redis>,
    http: Option<Http>,
    postgres: Option<Postgres>,
    s3: Option<S3>,
    keeper: Option<Keeper>,
    embedder: Option<ModelFile>,
    reranker: Option<ModelFile>,
    judge: Option<Launch>,
    waiting: Waiting,
    archive: Option<Archival>,
    start: Start,
    searches: Option<Answering>,
}

/// Where a node answers S3 requests, and the file of the access keys it
/// takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct S3 {
    addr: SocketAddr,
    keys: PathBuf,
}

impl S3 {
    /// Where it answers them.
    #[must_use]
    pub const fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// The file of the access keys it takes.
    #[must_use]
    pub fn keys(&self) -> &Path {
        &self.keys
    }

    /// What `--s3` (`addr`) and `--s3-keys` (`keys`) ask, given both or
    /// neither.
    fn of(addr: Option<SocketAddr>, keys: Option<PathBuf>) -> Result<Option<Self>, UsageError> {
        match (addr, keys) {
            (Some(addr), Some(keys)) => Ok(Some(Self { addr, keys })),
            (None, None) => Ok(None),
            (Some(_), None) => Err(UsageError::Without("--s3", "--s3-keys")),
            (None, Some(_)) => Err(UsageError::Without("--s3-keys", "--s3")),
        }
    }
}

/// Whom a node serves besides other nodes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Callers {
    /// Those it knows, by their keys.
    clients: Vec<ResistantKey>,
    /// How many connections it takes of those it does not, if any.
    guests: Option<NonZeroU32>,
    /// How many connections over TCP it takes of those from one network, if
    /// not as many as by itself.
    each: Option<NonZeroUsize>,
    /// How many MiB of what they sent it holds until it answers, if not as
    /// many as by itself.
    unanswered: Option<NonZeroUsize>,
    /// The proxies in front of it.
    proxies: Proxies,
}

impl Callers {
    /// Notes the `value` of `option`, `--client`, `--guests`,
    /// `--connections-each`, `--unanswered` or `--proxies`.
    fn note(
        &mut self,
        option: &str,
        value: impl FnOnce(&'static str) -> Result<String, UsageError>,
    ) -> Result<(), UsageError> {
        match option {
            "--client" => {
                self.clients
                    .push(read("--client", &value("--client")?, key)?);
            }
            "--guests" => {
                let most = read("--guests", &value("--guests")?, |text| text.parse().ok())?;
                self.guests = Some(most);
            }
            "--connections-each" => {
                let most = value("--connections-each")?;
                let most = read("--connections-each", &most, |text| text.parse().ok())?;
                self.each = Some(most);
            }
            "--unanswered" => {
                let most = read("--unanswered", &value("--unanswered")?, |text| {
                    text.parse().ok()
                })?;
                self.unanswered = Some(most);
            }
            "--proxies" => {
                self.proxies = read("--proxies", &value("--proxies")?, |text| text.parse().ok())?;
            }
            other => return Err(UsageError::Option(other.to_owned())),
        }
        Ok(())
    }
}

/// Where a node shows its operators how it fares.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Shown {
    /// To what gathers its metrics.
    metrics: Option<SocketAddr>,
    /// To browsers.
    console: Option<SocketAddr>,
}

impl Shown {
    /// Notes the `value` of `option`, `--metrics` or `--console`.
    fn note(
        &mut self,
        option: &str,
        value: impl FnOnce(&'static str) -> Result<String, UsageError>,
    ) -> Result<(), UsageError> {
        match option {
            "--metrics" => self.metrics = Some(read("--metrics", &value("--metrics")?, addr)?),
            "--console" => self.console = Some(read("--console", &value("--console")?, addr)?),
            other => return Err(UsageError::Option(other.to_owned())),
        }
        Ok(())
    }
}

/// How a replica comes into its cluster.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Start {
    /// Wait: the cluster exists, or another node founds it, and a leader
    /// adds this one. Also how a replica restarts.
    Wait,
    /// Found the cluster, with this node and its peers as voters.
    Found,
    /// Found the cluster from the backup in this directory, with this node
    /// as the only voter.
    Restore(PathBuf),
    /// Found the cluster from the archive in this directory, as it was at
    /// this moment, with this node as the only voter.
    Rewind(Place, Moment),
}

impl Settings {
    /// The replica's id.
    #[must_use]
    pub const fn id(&self) -> NodeId {
        self.id
    }

    /// Where it keeps its secret, log and snapshot.
    #[must_use]
    pub const fn dir(&self) -> &PathBuf {
        &self.dir
    }

    /// Where the cluster's archive is, if it keeps one.
    #[must_use]
    pub const fn archive(&self) -> Option<&Archival> {
        self.archive.as_ref()
    }

    /// Where it listens.
    #[must_use]
    pub const fn listen(&self) -> SocketAddr {
        self.listen
    }

    /// The peers it trusts before it knows a membership.
    #[must_use]
    pub fn peers(&self) -> &[(NodeId, Peer)] {
        &self.peers
    }

    /// The keys of the clients it serves.
    #[must_use]
    pub fn clients(&self) -> &[ResistantKey] {
        &self.callers.clients
    }

    /// How many connections it takes of guests, whose keys it does not know,
    /// if it takes any.
    #[must_use]
    pub const fn guests(&self) -> Option<NonZeroU32> {
        self.callers.guests
    }

    /// How many connections over TCP it takes of those from one network, if
    /// not as many as by itself.
    #[must_use]
    pub const fn connections_each(&self) -> Option<NonZeroUsize> {
        self.callers.each
    }

    /// How many bytes of what clients sent over TCP the node holds until it
    /// answers, unless as many as by itself.
    #[must_use]
    pub fn unanswered(&self) -> Option<NonZeroUsize> {
        let mib = NonZeroUsize::MIN.saturating_add((1 << 20) - 1);
        self.callers.unanswered.map(|most| most.saturating_mul(mib))
    }

    /// The proxies in front of it, whom it believes when they say whom a
    /// request comes from.
    #[must_use]
    pub const fn proxies(&self) -> &Proxies {
        &self.callers.proxies
    }

    /// How many shards it founds beside those it keeps, as the directories of
    /// the spaces there ask it to.
    #[must_use]
    pub const fn founding(&self) -> usize {
        self.founding
    }

    /// The charters of the BFT spaces, or of the global registry, its
    /// clients start from besides those it holds a replica of.
    #[must_use]
    pub fn trusted(&self) -> &[PathBuf] {
        &self.trusted
    }

    /// The charters of the BFT shards it holds a replica of.
    #[must_use]
    pub fn charters(&self) -> &[PathBuf] {
        &self.charters
    }

    /// How large a shard it leads grows before it splits it.
    #[must_use]
    pub const fn ceilings(&self) -> Ceilings {
        self.ceilings
    }

    /// Where it serves its metrics, if anywhere.
    #[must_use]
    pub const fn metrics(&self) -> Option<SocketAddr> {
        self.shown.metrics
    }

    /// Where it serves its console to browsers, if anywhere.
    #[must_use]
    pub const fn console(&self) -> Option<SocketAddr> {
        self.shown.console
    }

    /// How it serves the default space to Redis clients, if it does.
    #[must_use]
    pub const fn redis(&self) -> Option<&Redis> {
        self.redis.as_ref()
    }

    /// How it answers HTTP requests, if it does.
    #[must_use]
    pub const fn http(&self) -> Option<&Http> {
        self.http.as_ref()
    }

    /// How it answers the clients of `PostgreSQL`, if it does.
    #[must_use]
    pub const fn postgres(&self) -> Option<&Postgres> {
        self.postgres.as_ref()
    }

    /// Where it answers S3 requests, and with which keys, if it does.
    #[must_use]
    pub const fn s3(&self) -> Option<&S3> {
        self.s3.as_ref()
    }

    /// The model that embeds passages and queries for search, if any.
    #[must_use]
    pub const fn embedder(&self) -> Option<&ModelFile> {
        self.embedder.as_ref()
    }

    /// The model that reads what a reranked search finds, if any.
    #[must_use]
    pub const fn reranker(&self) -> Option<&ModelFile> {
        self.reranker.as_ref()
    }

    /// What the node offers to keep of large objects, if anything.
    #[must_use]
    pub const fn keeper(&self) -> Option<&Keeper> {
        self.keeper.as_ref()
    }

    /// How the node runs its judge, if it does.
    #[must_use]
    pub const fn judge(&self) -> Option<&Launch> {
        self.judge.as_ref()
    }

    /// When it moves replicas, and takes them in.
    #[must_use]
    pub const fn upkeep(&self) -> Upkeep {
        self.upkeep
    }

    /// How a task that awaits a CFT replica's answer waits.
    #[must_use]
    pub const fn waiting(&self) -> Waiting {
        self.waiting
    }

    /// How it comes into its cluster.
    #[must_use]
    pub const fn start(&self) -> &Start {
        &self.start
    }

    /// Where it serves indexes and their documents as a search engine of its
    /// own, if it does: it then has no console.
    #[must_use]
    pub const fn searches(&self) -> Option<&Answering> {
        self.searches.as_ref()
    }
}

/// What is wrong with the command line.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum UsageError {
    /// No command, or one this build does not know.
    #[error(
        "expected `--version`, `key <dir> [--secret | --url <host>:<port> | --enrolment | --vote <shard>|standby | --caller | --caller-key | --publisher]`, `pass <dir> <database> [--for <time>]`, `console <dir> [--at <origin>]`, `run --id <n> --dir <dir> --listen <addr> ...`, `search --dir <dir> [--listen <addr>] [--admin-key <file>] [--sources <file>]`, `client --dir <dir> --peer ... <op>...`, `apps --dir <dir> --charter ... <change>`, `space --dir <dir> --charter ... (open <name> | open-for <name> <principal> | move <name> <shard> | reserve <name> <shard> [like <shard>] | pay <name> <credits> | balance <name> | erase <name> | restore <name> (--at <moment> | --cancel))`, `redis --dir <dir> --peer ... [--listen <addr>] [--redis-passwords <file>]`, `redis-password <name> <space> read|write` or `daemon <daemon> --dir <dir> --peer ... (--discord-token <file> | --slack-tokens <file> | --telegram-token <file> | --twitch-credentials <file> | --serve) -- <program>`"
    )]
    Command,
    /// A client with nothing to do.
    #[error("a client needs at least one operation: get <key>, put <key> <value> or del <key>")]
    Nothing,
    /// An option this build does not know.
    #[error("unknown option {0}")]
    Option(String),
    /// An option without its value.
    #[error("{0} needs a value")]
    Missing(&'static str),
    /// An option without the other it goes with.
    #[error("{0} goes only with {1}")]
    Without(&'static str, &'static str),
    /// Two options of which only one goes.
    #[error("{0} and {1} do not go together")]
    Both(&'static str, &'static str),
    /// A search engine that others than this machine would reach.
    #[error(
        "--listen {0}: without --admin-key it asks nobody who they are, so it listens on this machine alone, such as at 127.0.0.1:7700"
    )]
    Exposed(SocketAddr),
    /// A server that others than this machine reach, and that does not say who
    /// may.
    #[error(
        "{0} {1}: others than this machine reach it, so say who may: --redis-passwords, --redis-writer or --redis-anyone"
    )]
    Open(&'static str, SocketAddr),
    /// A value that does not parse.
    #[error("{option}: cannot read {value:?}")]
    Value {
        /// The option.
        option: &'static str,
        /// The value given.
        value: String,
    },
}

/// Reads the arguments after the program name.
///
/// # Errors
///
/// When they are not a valid command line.
pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Invocation, UsageError> {
    let mut args = args.into_iter();
    match args.next().as_deref() {
        Some("key") => {
            let dir = args.next().ok_or(UsageError::Missing("key"))?;
            let invocation = match args.next().as_deref() {
                None => Invocation::Key(dir.into(), KeyPurpose::Transport),
                Some("--secret") => Invocation::Secret(dir.into()),
                Some("--url") => {
                    let at = args.next().ok_or(UsageError::Missing("--url"))?;
                    Invocation::Url(dir.into(), read("--url", &at, |s| s.parse().ok())?)
                }
                Some("--enrolment") => Invocation::Key(dir.into(), KeyPurpose::Enrolment),
                Some("--vote") => {
                    let seating = args.next().ok_or(UsageError::Missing("--vote"))?;
                    Invocation::Vote(dir.into(), read("--vote", &seating, |s| s.parse().ok())?)
                }
                Some("--caller") => Invocation::Principal(dir.into(), KeyPurpose::Caller),
                Some("--publisher") => Invocation::Principal(dir.into(), KeyPurpose::Publishing),
                Some("--caller-key") => Invocation::Key(dir.into(), KeyPurpose::Caller),
                Some(other) => return Err(UsageError::Option(other.to_owned())),
            };
            args.next()
                .map_or(Ok(invocation), |extra| Err(UsageError::Option(extra)))
        }
        Some("--version" | "-V") => args.next().map_or(Ok(Invocation::Version), |extra| {
            Err(UsageError::Option(extra))
        }),
        Some("pass") => Passing::parse(args).map(Invocation::Pass),
        Some("operator") => {
            let invocation = match (args.next().as_deref(), args.next(), args.next()) {
                (Some("key"), Some(path), None) => Invocation::Operator(path.into()),
                (Some("sign"), Some(path), Some(statement)) => Invocation::OperatorSign(
                    path.into(),
                    read("operator sign", &statement, from_hex)?,
                ),
                _ => {
                    return Err(UsageError::Missing(
                        "operator key <secret> | sign <secret> <statement>",
                    ));
                }
            };
            args.next()
                .map_or(Ok(invocation), |extra| Err(UsageError::Option(extra)))
        }
        Some("archive") => alone("archive", args).map(Invocation::Archive),
        Some("program") => Fetching::parse(args).map(Invocation::Program),
        Some("seal") => {
            let path = args.next().ok_or(UsageError::Missing("seal"))?;
            let invocation = Invocation::Seal(path.into());
            args.next()
                .map_or(Ok(invocation), |extra| Err(UsageError::Option(extra)))
        }
        Some("recovery") => Making::parse(args).map(Invocation::Recovery),
        Some("recover") => Recovering::parse(args).map(Invocation::Recover),
        Some("reseal") => match alone("reseal", args)? {
            place @ Place::Sealed(..) => Ok(Invocation::Reseal(place)),
            Place::Directory(_) | Place::Bucket(..) => {
                Err(UsageError::Without("reseal", "--archive-seal"))
            }
        },
        Some("rewind") => rewind(args).map(Invocation::Rewind),
        Some("console") => Inviting::parse(args).map(Invocation::Console),
        Some("run") => run(args).map(|settings| Invocation::Run(Box::new(settings))),
        Some("search") => {
            doors::standalone::search(args).map(|settings| Invocation::Run(Box::new(settings)))
        }
        Some("client") => client(args).map(Invocation::Client),
        Some("apps") => apps(args).map(Invocation::Apps),
        Some("deploy") => Deploying::parse(args).map(Invocation::Deploy),
        Some("follow") => Following::parse(args).map(Invocation::Follow),
        Some("radicle") => Radicle::parse(args).map(Invocation::Radicle),
        Some("link") => Linking::parse(args).map(|asked| Invocation::Link(Box::new(asked))),
        Some("logs") => Looking::parse(args).map(Invocation::Logs),
        Some("changes") => Tracing::parse(args).map(Invocation::Changes),
        Some("forward") => Forwarding::parse(args).map(Invocation::Forward),
        Some("statements") => Counting::parse(args).map(Invocation::Statements),
        Some("space") => lodger(args).map(Invocation::Space),
        Some("redis-password") => Listing::parse(args).map(Invocation::RedisPassword),
        Some("redis") => doors::gateway(args).map(Invocation::Redis),
        Some("mcp") => mcp(args).map(Invocation::Mcp),
        Some("keep") => Assigning::parse(args).map(Invocation::Keep),
        Some("keeper") => Rounds::parse(args).map(Invocation::Keeper),
        Some("kept") => Showing::parse(args).map(Invocation::Kept),
        Some("bring") => Bringing::parse(args).map(Invocation::Bring),
        Some("carry") => Carrying::parse(args).map(Invocation::Carry),
        Some("check") => Checking::parse(args).map(Invocation::Check),
        Some("prune") => Pruning::parse(args).map(Invocation::Prune),
        Some("daemon") => daemon(args).map(Invocation::Daemon),
        Some(_) | None => Err(UsageError::Command),
    }
}

/// How many, in decimal.
fn count(text: &str) -> Option<usize> {
    text.parse().ok()
}

fn run(mut args: impl Iterator<Item = String>) -> Result<Settings, UsageError> {
    let (mut id, mut dir, mut listen) = (None, None, None);
    let mut peers = Vec::new();
    let mut callers = Callers::default();
    let mut founding = 0;
    let mut charters = Vec::new();
    let mut trusted = Vec::new();
    let mut ceilings = Ceilings::DEFAULT;
    let mut shown = Shown::default();
    let mut databases = Databases::default();
    let mut http = doors::http::Asked::default();
    let mut postgres = doors::postgres::Asked::default();
    let (mut s3, mut s3_keys) = (None, None);
    let mut offer = Offer::default();
    let (mut embedder, mut reranker) = (None, None);
    let (mut judge, mut judge_server) = (None, None);
    let mut waiting = Waiting::Asleep;
    let mut upkeep = Upkeep::DEFAULT;
    let mut archive = Told::default();
    let mut moment = None;
    let mut start = Start::Wait;
    while let Some(arg) = args.next() {
        let mut value = |option: &'static str| args.next().ok_or(UsageError::Missing(option));
        match arg.as_str() {
            "--id" => id = Some(read("--id", &value("--id")?, |text| text.parse().ok())?),
            "--dir" => dir = Some(PathBuf::from(value("--dir")?)),
            "--listen" => listen = Some(read("--listen", &value("--listen")?, addr)?),
            "--peer" => peers.push(read("--peer", &value("--peer")?, peer)?),
            "--client" | "--guests" | "--connections-each" | "--unanswered" | "--proxies" => {
                callers.note(&arg, value)?;
            }
            "--founding" => founding = read("--founding", &value("--founding")?, count)?,
            "--bft" => charters.push(PathBuf::from(value("--bft")?)),
            "--charter" => trusted.push(PathBuf::from(value("--charter")?)),
            "--split-above" | "--split-above-in-pages" | "--split-busier" => {
                ceilings.note(&arg, value)?;
            }
            "--lost-after" | "--keep-free" | "--memory" => upkeep.note(&arg, value)?,
            "--metrics" | "--console" => shown.note(&arg, value)?,
            option if option.starts_with("--redis") => databases.note(option, value)?,
            option if option.starts_with("--http") => http.note(option, value)?,
            option if option.starts_with("--postgres") => postgres.note(option, value)?,
            "--s3" => s3 = Some(read("--s3", &value("--s3")?, addr)?),
            "--s3-keys" => s3_keys = Some(PathBuf::from(value("--s3-keys")?)),
            "--room" => offer.room(&value("--room")?)?,
            "--place" => offer.stand(&value("--place")?)?,
            "--embedder" => embedder = Some(read("--embedder", &value("--embedder")?, model)?),
            "--reranker" => reranker = Some(read("--reranker", &value("--reranker")?, model)?),
            "--judge" => judge = Some(read("--judge", &value("--judge")?, model)?),
            "--judge-server" => judge_server = Some(PathBuf::from(value("--judge-server")?)),
            "--awake" => waiting = read("--awake", &value("--awake")?, awake)?,
            "--archive" => archive.at(value("--archive")?),
            "--archive-keys" | "--archive-seal" => archive.opening().note(&arg, value)?,
            "--archive-days" => {
                let option = "--archive-days";
                archive.keeping(read(option, &value(option)?, |text| text.parse().ok())?);
            }
            "--at" => moment = Some(read("--at", &value("--at")?, |text| text.parse().ok())?),
            "--found" => start = Start::Found,
            "--restore" => start = Start::Restore(PathBuf::from(value("--restore")?)),
            _ => return Err(UsageError::Option(arg)),
        }
    }
    let start = started(start, moment, archive.opening())?;
    let id = id.ok_or(UsageError::Missing("--id"))?;
    Ok(Settings {
        id,
        dir: dir.ok_or(UsageError::Missing("--dir"))?,
        listen: listen.ok_or(UsageError::Missing("--listen"))?,
        peers,
        callers,
        founding,
        charters,
        trusted,
        ceilings,
        upkeep,
        shown,
        redis: databases.settled()?,
        http: http.settled()?,
        postgres: postgres.settled()?,
        s3: S3::of(s3, s3_keys)?,
        keeper: offer.of(id)?,
        embedder,
        reranker,
        judge: judged(judge, judge_server)?,
        waiting,
        archive: archive.archival(rewound(&start))?,
        start,
        searches: None,
    })
}

/// The archive that `command` is about, and nothing else.
fn alone(
    command: &'static str,
    mut args: impl Iterator<Item = String>,
) -> Result<Place, UsageError> {
    let place = args.next().ok_or(UsageError::Missing(command))?;
    let mut opening = Opening::default();
    while let Some(option) = args.next() {
        opening.note(&option, |of| args.next().ok_or(UsageError::Missing(of)))?;
    }
    Place::of(command, place, &opening)
}

/// What `oleaph rewind` is to do.
fn rewind(mut args: impl Iterator<Item = String>) -> Result<Rewinding, UsageError> {
    let mut from = Vec::new();
    let mut opening = Opening::default();
    let (mut charter, mut shard, mut at, mut to) = (None, None, None, None);
    while let Some(option) = args.next() {
        let mut value = |of| args.next().ok_or(UsageError::Missing(of));
        match option.as_str() {
            "--archive-keys" | "--archive-seal" => opening.note(&option, value)?,
            "--charter" => charter = Some(value("--charter")?.into()),
            "--shard" => {
                let id = |id: &str| id.parse().ok().map(ShardId::new);
                shard = Some(read("--shard", &value("--shard")?, id)?);
            }
            "--at" => at = Some(read("--at", &value("--at")?, |text| text.parse().ok())?),
            "--to" => to = Some(value("--to")?.into()),
            _ if !option.starts_with("--") => from.push(option),
            _ => return Err(UsageError::Option(option)),
        }
    }
    if from.is_empty() {
        return Err(UsageError::Missing("archive"));
    }
    let place = |name| Place::of("archive", name, &opening);
    Ok(Rewinding {
        from: from.into_iter().map(place).collect::<Result<_, _>>()?,
        charter: charter.ok_or(UsageError::Missing("--charter"))?,
        shard,
        at: at.ok_or(UsageError::Missing("--at"))?,
        to: to.ok_or(UsageError::Missing("--to"))?,
    })
}

/// The archive a node starts from as `start` says, if any.
const fn rewound(start: &Start) -> Option<&Place> {
    match start {
        Start::Rewind(from, _) => Some(from),
        Start::Wait | Start::Found | Start::Restore(_) => None,
    }
}

/// How a node comes into its cluster as `start` says, as of `moment`,
/// which only a restored one takes, from an archive that the files of
/// `opening` open.
fn started(start: Start, moment: Option<Moment>, opening: &Opening) -> Result<Start, UsageError> {
    match (start, moment) {
        (Start::Restore(from), Some(moment)) => {
            let from = from.to_string_lossy().into_owned();
            Ok(Start::Rewind(
                Place::of("--restore", from, opening)?,
                moment,
            ))
        }
        (_, Some(_)) => Err(UsageError::Without("--at", "--restore")),
        (start, None) => Ok(start),
    }
}

/// How the node launches the judge of `model` with `server`, the default
/// one unless given, which means nothing without a model.
fn judged(model: Option<ModelFile>, server: Option<PathBuf>) -> Result<Option<Launch>, UsageError> {
    match (model, server) {
        (Some(model), server) => Ok(Some(Launch::new(
            server.unwrap_or_else(|| PathBuf::from(JUDGE_SERVER)),
            model,
        ))),
        (None, None) => Ok(None),
        (None, Some(_)) => Err(UsageError::Without("--judge-server", "--judge")),
    }
}

/// The program that serves a judge unless `--judge-server` names
/// another: llama.cpp's server, found on the path.
const JUDGE_SERVER: &str = "llama-server";

fn client(args: impl Iterator<Item = String>) -> Result<Session, UsageError> {
    let mut args = args.peekable();
    let mut joins = Joins::default();
    let mut ops = Vec::new();
    while let Some(arg) = args.next() {
        if joins.take(&arg, &mut args)? == Taken::Taken {
            continue;
        }
        let mut value = |option: &'static str| args.next().ok_or(UsageError::Missing(option));
        let op = match arg.as_str() {
            "get" => Op::Get(value("get")?.into_bytes()),
            "put" => {
                let key = value("put")?.into_bytes();
                Op::Put(key, value("put")?.into_bytes())
            }
            "del" => Op::Delete(value("del")?.into_bytes()),
            "search" => Op::Search(value("search")?),
            _ => return Err(UsageError::Option(arg)),
        };
        let within = match args.next_if(|next| next == "in") {
            Some(_) => Some(space("in", &args.next().ok_or(UsageError::Missing("in"))?)?),
            None => None,
        };
        ops.push((op, within));
    }
    let joining = joins.joining()?;
    if ops.is_empty() {
        return Err(UsageError::Nothing);
    }
    Ok(Session { joining, ops })
}

fn apps(mut args: impl Iterator<Item = String>) -> Result<Installing, UsageError> {
    let mut joins = Joins::default();
    while let Some(verb) = args.next() {
        if joins.take(&verb, &mut args)? == Taken::Taken {
            continue;
        }
        let words: Vec<String> = args.collect();
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        let inquiry = Inquiry::parse(&verb, &words).ok_or_else(|| {
            UsageError::Option([&[verb.as_str()], words.as_slice()].concat().join(" "))
        })?;
        return Ok(Installing {
            joining: joins.joining()?,
            inquiry,
        });
    }
    Err(UsageError::Missing("apps <change>"))
}

fn lodger(mut args: impl Iterator<Item = String>) -> Result<Lodger, UsageError> {
    let mut joins = Joins::default();
    let mut told = None;
    while let Some(arg) = args.next() {
        if joins.take(&arg, &mut args)? == Taken::Taken {
            continue;
        }
        told = Some(match arg.as_str() {
            "open" => {
                joins.name("open", args.next())?;
                Lodges::Open
            }
            "open-for" => {
                joins.name("open-for", args.next())?;
                let owner = args.next().ok_or(UsageError::Missing("open-for <name>"))?;
                Lodges::OpenFor(read("open-for", &owner, |owner| owner.parse().ok())?)
            }
            "move" => {
                joins.name("move", args.next())?;
                let to = args.next().ok_or(UsageError::Missing("move <name>"))?;
                Lodges::Move(read("move", &to, |to| to.parse().ok().map(ShardId::new))?)
            }
            "reserve" => {
                joins.name("reserve", args.next())?;
                let to = args.next().ok_or(UsageError::Missing("reserve <name>"))?;
                Lodges::Reserve(read("reserve", &to, |to| {
                    to.parse().ok().map(ShardId::new)
                })?)
            }
            "like" => {
                let Some(Lodges::Reserve(new)) = told else {
                    return Err(UsageError::Option(arg));
                };
                let beside = args.next().ok_or(UsageError::Missing("like"))?;
                let beside = read("like", &beside, |beside| {
                    beside.parse().ok().map(ShardId::new)
                })?;
                Lodges::Found(new, beside)
            }
            "pay" => {
                joins.name("pay", args.next())?;
                let paid = args.next().ok_or(UsageError::Missing("pay <name>"))?;
                Lodges::Pay(read("pay", &paid, |paid| paid.parse().ok())?)
            }
            "balance" => {
                joins.name("balance", args.next())?;
                Lodges::Balance
            }
            "erase" => {
                joins.name("erase", args.next())?;
                Lodges::Erase
            }
            "restore" => {
                joins.name("restore", args.next())?;
                match args.next().as_deref() {
                    Some("--at") => {
                        let at = args.next().ok_or(UsageError::Missing("--at"))?;
                        Lodges::Restore(read("--at", &at, |at| at.parse().ok())?)
                    }
                    Some("--cancel") => Lodges::Keep,
                    _ => return Err(UsageError::Missing("restore <name> (--at | --cancel)")),
                }
            }
            _ => return Err(UsageError::Option(arg)),
        });
    }
    Ok(Lodger {
        lodges: told.ok_or(UsageError::Missing(
            "space (open | open-for | move | reserve | pay | balance | erase | restore)",
        ))?,
        joining: joins.joining()?,
    })
}

fn mcp(mut args: impl Iterator<Item = String>) -> Result<Joining, UsageError> {
    let mut joins = Joins::default();
    while let Some(arg) = args.next() {
        if joins.take(&arg, &mut args)? != Taken::Taken {
            return Err(UsageError::Option(arg));
        }
    }
    joins.joining()
}

fn daemon(mut args: impl Iterator<Item = String>) -> Result<Resident, UsageError> {
    let name = args.next().ok_or(UsageError::Missing("daemon"))?;
    let daemon = read("daemon", &name, |name| name.parse().ok())?;
    let mut joins = Joins::default();
    let mut given = platform::Given::default();
    let mut redis = None;
    let mut apps = BTreeSet::new();
    while let Some(arg) = args.next() {
        if joins.take(&arg, &mut args)? == Taken::Taken
            || given.take(&arg, &mut args)? == Taken::Taken
        {
            continue;
        }
        let mut value = |option: &'static str| args.next().ok_or(UsageError::Missing(option));
        match arg.as_str() {
            "--redis" => {
                let addr = value("--redis")?;
                redis = Some(read("--redis", &addr, |addr| addr.parse().ok())?);
            }
            "--app" => {
                let app = value("--app")?;
                let _new = apps.insert(read("--app", &app, |app| app.parse().ok())?);
            }
            "--" => break,
            _ => return Err(UsageError::Option(arg)),
        }
    }
    Ok(Resident {
        joining: joins.joining()?,
        daemon,
        work: given.work()?,
        redis,
        apps,
        program: args.next().ok_or(UsageError::Missing("--"))?,
        args: args.collect(),
    })
}

/// A space's name, the value of `option`.
fn space(option: &'static str, text: &str) -> Result<SpaceName, UsageError> {
    read(option, text, |name| name.parse().ok())
}

fn read<T>(
    option: &'static str,
    value: &str,
    parse: impl FnOnce(&str) -> Option<T>,
) -> Result<T, UsageError> {
    parse(value).ok_or_else(|| UsageError::Value {
        option,
        value: value.to_owned(),
    })
}

pub(crate) fn addr(text: &str) -> Option<SocketAddr> {
    text.parse().ok()
}

/// Some MiB, one at least, in bytes.
fn mib(text: &str) -> Option<NonZeroU64> {
    let mib: NonZeroU64 = text.parse().ok()?;
    mib.checked_mul(NonZeroU64::new(1 << 20)?)
}

/// Microseconds to stay awake for.
fn awake(text: &str) -> Option<Waiting> {
    text.parse()
        .ok()
        .map(|micros| Waiting::Awake(Duration::from_micros(micros)))
}

/// `<writes>,<reads>`: a shard's heat, in requests a second.
fn busier(text: &str) -> Option<Heat> {
    let (writes, reads) = text.split_once(',')?;
    Some(Heat::new(writes.parse().ok()?, reads.parse().ok()?))
}

/// A ceiling: a positive number of bytes.
fn bytes(text: &str) -> Option<Ceiling> {
    text.parse().ok().map(Ceiling::new)
}

/// `<sha256>=<path>`.
fn model(text: &str) -> Option<ModelFile> {
    let (digest, path) = text.split_once('=')?;
    Some(ModelFile::new(path, digest.parse().ok()?))
}

/// The span `start..end` or `start..` spells.
pub(crate) fn span(text: &str) -> Option<Span> {
    let (start, end) = text.split_once("..")?;
    let end = if end.is_empty() {
        End::Unbounded
    } else {
        End::Before(end.as_bytes().to_vec())
    };
    Span::new(start, end)
}

/// A key as `oleaph key` prints it: its algorithm's name, a colon and
/// the key in hex. One of a classical algorithm does not read.
pub(crate) fn key(text: &str) -> Option<ResistantKey> {
    text.parse().ok()
}

/// How busy a shard may be before it splits: writes or reads a second,
/// over the ten seconds a [`Rate`] averages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Heat {
    writes: NonZeroU64,
    reads: NonZeroU64,
}

impl Heat {
    /// 5000 writes or 20 000 reads a second: a leader applies about 50 000
    /// writes a second, so a shard this busy takes a tenth of what one
    /// leader can, and splitting it lets another leader take half.
    pub const DEFAULT: Self = match (NonZeroU64::new(5000), NonZeroU64::new(20_000)) {
        (Some(writes), Some(reads)) => Self { writes, reads },
        _ => Self {
            writes: NonZeroU64::MIN,
            reads: NonZeroU64::MIN,
        },
    };

    /// More than any shard is asked.
    pub(crate) const NEVER: Self = Self::new(NonZeroU64::MAX, NonZeroU64::MAX);

    /// A shard splits at `writes` or `reads` a second.
    #[must_use]
    pub const fn new(writes: NonZeroU64, reads: NonZeroU64) -> Self {
        Self { writes, reads }
    }

    /// Whether a shard as busy as `rate` is busy enough to split.
    #[must_use]
    pub const fn reached(self, rate: Rate) -> bool {
        rate.writes() >= self.writes.get() || rate.reads() >= self.reads.get()
    }
}

impl Default for Heat {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// The ceilings of CFT shards: how large one grows, by where it keeps
/// its keys, in memory or in pages, and how busy, before it splits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Ceilings {
    memory: Ceiling,
    pages: Ceiling,
    heat: Heat,
}

impl Ceilings {
    /// [`Ceiling::DEFAULT`] in memory, [`Ceiling::PAGED`] in pages, and
    /// [`Heat::DEFAULT`].
    pub const DEFAULT: Self = Self {
        memory: Ceiling::DEFAULT,
        pages: Ceiling::PAGED,
        heat: Heat::DEFAULT,
    };

    /// `memory` for shards that keep their keys in memory, `pages` for
    /// those that keep them in pages.
    #[must_use]
    pub const fn new(memory: Ceiling, pages: Ceiling) -> Self {
        Self {
            memory,
            pages,
            heat: Heat::DEFAULT,
        }
    }

    /// These ceilings, with a shard splitting once it is busier than
    /// `heat`.
    #[must_use]
    pub const fn heated(self, heat: Heat) -> Self {
        Self { heat, ..self }
    }

    /// Notes the `value` of `option`, `--split-above`,
    /// `--split-above-in-pages` or `--split-busier`.
    fn note(
        &mut self,
        option: &str,
        value: impl FnOnce(&'static str) -> Result<String, UsageError>,
    ) -> Result<(), UsageError> {
        match option {
            "--split-above" => {
                self.memory = read("--split-above", &value("--split-above")?, bytes)?;
            }
            "--split-above-in-pages" => {
                let paged = "--split-above-in-pages";
                self.pages = read(paged, &value(paged)?, bytes)?;
            }
            "--split-busier" => {
                self.heat = read("--split-busier", &value("--split-busier")?, busier)?;
            }
            other => return Err(UsageError::Option(other.to_owned())),
        }
        Ok(())
    }

    /// How busy a shard gets before it may split, once another node could
    /// take half of it.
    #[must_use]
    pub const fn heat(self) -> Heat {
        self.heat
    }

    /// The ceiling of a shard that keeps its keys as `keeping` says.
    #[must_use]
    pub const fn of(self, keeping: Keeping) -> Ceiling {
        match keeping {
            Keeping::InPages => self.pages,
            Keeping::InMemory | _ => self.memory,
        }
    }

    /// Where a shard whose state is `reading` should split, as
    /// [`Ceiling::split_point`] says under the ceiling of where it keeps its
    /// keys.
    ///
    /// # Errors
    ///
    /// When the medium of its keys fails.
    pub fn split_point<M: Medium>(
        self,
        reading: Reading<'_, M>,
    ) -> Result<Option<Vec<u8>>, M::Error> {
        self.of(reading.kv().keeping()).split_point(reading)
    }
}

impl Default for Ceilings {
    fn default() -> Self {
        Self::DEFAULT
    }
}

#[cfg(test)]
mod tests;
