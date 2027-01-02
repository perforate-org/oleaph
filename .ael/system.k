# Oleaph DB's crates as components, and the decisions that span them.
#
# This is a trial of AEL (https://ael.sh): it binds design decisions to the
# code they govern so that `ael check` and `ael contract <file>` surface them
# when that code changes. Correctness of the protocols is not claimed here;
# the Quint specs, Verus and Kani proofs and the tests check that.

import ael
import ael.impl
import ael.ref

# --- Leaves -----------------------------------------------------------------

ael.Component("codec") {
    title = "Codec"
    statement = "Little-endian, length-prefixed binary encoding shared by the on-disk and wire formats."
}

ael.Component("levels") {
    parent = ref.component("codec")
    title = "Levels"
    statement = "How commands are read and what they do, which of that a release knows, and the numbered courses by which a shard goes from one to another and back."
}

ael.Component("packed") {
    parent = ref.component("codec")
    title = "Packed bytes"
    statement = "Bytes packed by LZ4 or Zstandard, whichever whoever writes them has time for, and as they are where neither makes them shorter."
}

ael.Component("crypto") {
    title = "Signature keys"
    statement = "Signature keys and signatures, each tagged with the algorithm that made it."
}

ael.Component("canon") {
    title = "Canonical models"
    statement = "Language models computed with sums of whole numbers and single IEEE 754 operations in a fixed order, so that a text gives the same next token, and the same numbers on the way there, on every machine and whatever is read with it. Members of a bft shard can then check each other's answers."
}

ael.Component("models") {
    title = "The server of models"
    statement = "Answers requests in the form of OpenAI's API with a canonical model. What it does not know how to do is refused, so that an answer never depends on something the request did not say."
}

ael.Component("jobs") {
    title = "The tokens of CI jobs"
    statement = "Reads and checks the tokens that GitHub Actions and GitLab CI sign for their jobs, by the token, its issuer and the key alone, so that every member of a shard comes to the same answer. A repository is known by its number, never by its name. A publisher says which jobs may put versions of an app, and none of a pull request's may but of the app's stand-in."
}

ael.Component("metrics") {
    title = "Metrics"
    statement = "Lock-free latency histograms and the Prometheus text exposition."
}

ael.Component("otlp") {
    title = "Logs for a collector"
    statement = "Words what was logged as OpenTelemetry does, and hands it to a collector over HTTP. Each record carries a number of its own, so that one sent twice is told apart."
}

ael.Component("doors") {
    title = "Doors for clients"
    statement = "Takes the clients that connect over TCP, and no more at once than leave the process the files it needs open for itself. Those from one network never take all of that room, and each door keeps some of it for those who come by it. What clients send is held within one bound until it is answered, of which nobody takes so much that nothing is left. Hands what is published to those who listen among them, and cuts off whoever reads too slowly."
}

ael.Component("tls") {
    title = "TLS for clients"
    statement = "Encrypts the connections of clients, by certificates that change while a node runs; nothing of a client that left is kept."
}

ael.Component("acme") {
    title = "Certificates by ACME"
    statement = "Has the certificates of the names a node serves made and renewed by an authority. One is made for a name that is served alone, as its first client asks for it, and proved in the handshake itself, so that nothing but port 443 has to lead to the node."
}

ael.Component("edge") {
    title = "Entrance for HTTP"
    statement = "Takes the clients that speak HTTP, as they are behind a proxy or over TLS as the edge itself. At the edge a request says whom it comes from as the server saw, never as the client claims, and has the same shape in HTTP/2 as in HTTP/1.1."
}

ael.Component("hands") {
    title = "Threads to split work among"
    statement = "The threads that wait to take part of a piece of the database's own work, such as applying a height, when one takes too long. Work for later, such as writing a state to disk, is split among others, which give way to them."
}

ael.Component("rates") {
    title = "How often each may ask an app"
    statement = "What the author of an app says of how often each address or caller may ask it for something, and whether a request is for that."
}

ael.Component("shares") {
    title = "Shares of what is held"
    statement = "How much a process holds of what those it serves send, of which whoever holds much leaves as much again to others."
}

ael.Component("allowance") {
    title = "Memory that shards share"
    statement = "How much of a node's memory the keys and graphs of all its shards take together, and which shard lets some go to disk first."
}

ael.Component("idle") {
    title = "What a thread does before it waits"
    statement = "Has a thread let go of memory that others freed in the pages the allocator gave it, before it waits for more to do, once the program says how."
}

ael.Component("cow") {
    title = "Maps that share"
    statement = "Maps in memory whose clones share what they hold: of a state's keys, and of what it remembers for a while."
}

ael.Component("changes") {
    title = "What became of an app's versions"
    statement = "One line for each time that a version of an app went live, was put to try or was switched to: when, which, by whom, and for a job from which commit. Both kinds of space keep them, and each writes only what it checked itself."
}

ael.Component("aside") {
    title = "Threads for long reads"
    statement = "Does work that takes long, such as running an app's call that only reads, off the threads a node answers on."
}

ael.Component("turns") {
    title = "Whose turn it is"
    statement = "Lets those who ask for more than a node does at once take turns: by app, then by where a request comes from, each by the time that what it asked for took. Nobody is refused, and whoever has much under way leaves some of the room to others."
}

ael.Component("coding") {
    title = "Codings of a response"
    statement = "Chooses the form a client is sent a body in, of those there are, and makes the smaller ones: in Brotli, or by what changed since an older file."
}

# --- Disk -------------------------------------------------------------------

ael.Component("disk") {
    title = "Disk layer"
    statement = "Files on disk: the write-ahead log, the page store and the B+tree over it."
}

ael.Component("wal") {
    parent = ref.component("disk")
    title = "Write-ahead log"
    statement = "Append-only log of segment files with group commit, torn-tail recovery and checksummed or signed records."
}

ael.Component("pages") {
    parent = ref.component("disk")
    title = "Page store"
    statement = "4 KiB pages kept in immutable checkpoint files, with the pages changed since in memory."
}

ael.Component("tree") {
    parent = ref.component("disk")
    title = "B+tree"
    statement = "Byte keys to byte values in 4 KiB pages of the page store."
}

ael.Component("field") {
    parent = ref.component("disk")
    title = "Files of plots"
    statement = "Subtrees of a shard's state tree on disk, values and hashes together, in files written once."
}

ael.Component("seal") {
    parent = ref.component("disk")
    title = "Sealed files"
    statement = "Files encrypted and bound to their place, for what is kept where others may look."
}

ael.Component("vault") {
    parent = ref.component("disk")
    title = "Files elsewhere"
    statement = "Whole files at a place that whoever needs them reaches, each put whole or not at all: a directory here, or what else is a `Vault`."
}

ael.Component("release") {
    parent = ref.component("disk")
    title = "Releases"
    statement = "Which releases go together: the one rule by which nodes talk to each other, and read what another wrote. Files name the release they are of."
}

ael.Component("program") {
    parent = ref.component("disk")
    title = "Programs"
    statement = "The programs that wrote files, kept beside them, so that whoever has the files has what reads them."
}

# --- State and replication --------------------------------------------------

ael.Component("storage") {
    title = "Storage engine"
    statement = "Memory-first state with WAL durability and snapshot recovery."
}

ael.Component("keeper") {
    title = "Copies of buckets elsewhere"
    statement = "Has places outside the cluster hold what buckets hold, sealed, each file put once under a name of its own, reads them back a little at a time to put again what a place lost, and brings buckets back from the places alone. Copies move between places, and are checked, without the key that opens them. What no moment to go back to needs is packed anew and removed, by whoever has a key that may."
}

ael.Component("shard") {
    title = "Shards"
    statement = "Key spans, shard maps for routing, and the state of one shard with its splits."
}

ael.Component("feed") {
    title = "What a shard changed"
    statement = "Files in which a replica keeps, for a space that says so, what each version of a shard changed and to what. The oldest go first once they take too much room, and whoever asks for what is gone is told."
}

ael.Component("watches") {
    title = "Watches of what was read"
    statement = "What a shard's leader watches for the nodes that keep answers up to date: what a question read there. The first write to some of it is told once. It is in memory alone, and a node learns when it is gone."
}

ael.Component("consensus") {
    title = "Consensus boundary"
    statement = "What a replicated shard offers, whatever protocol replicates it."
}

ael.Component("replication") {
    title = "Replication"
    statement = "The consensus protocols that replicate a shard: crash fault tolerant or Byzantine fault tolerant."
}

ael.Component("cft") {
    parent = ref.component("replication")
    title = "CFT core"
    statement = "Crash fault tolerant consensus: Raft as a deterministic state machine, with CURP-style fast writes."
    forbids = [ael.Forbid(ref.component("bft_crate")) {per = [ref.decision("cft_runs_without_bft")]}]
}

ael.Component("raft") {
    parent = ref.component("replication")
    title = "CFT replica"
    statement = "A CFT shard replica: the log store and the memory-first state machine on the CFT core."
    forbids = [ael.Forbid(ref.component("bft_crate")) {per = [ref.decision("cft_runs_without_bft")]}]
}

ael.Component("bft") {
    parent = ref.component("replication")
    title = "BFT core and replica"
    statement = "Byzantine fault tolerant consensus with ranked proposers, its journal and checkpoints."
}

ael.Component("meta") {
    title = "Meta shard"
    statement = "The registry of every shard and space: placement, durability, protection and new shard ids."
}

# --- Entry points -----------------------------------------------------------

ael.Component("client") {
    title = "Client"
    statement = "Routes reads, writes and transactions to the shards."
}

ael.Component("resp") {
    title = "Redis entry point"
    statement = "RESP2 and RESP3 and the Redis commands on one space's keys."
}

ael.Component("deploy") {
    title = "Deploying an app"
    statement = "Puts what a build left, an app and its files, where it is to run: first a record of which files the version has, so that no other deploy removes them, then those the bucket lacks, each with the smaller forms that pay, and then the version, so that no page names a file that is not there."
}

ael.Component("link") {
    title = "Linking a repository"
    statement = "Has the CI jobs of a repository at GitHub or a GitLab deploy an app: asks the service for the numbers it is known by, has its jobs added to the publishers of a space, and says which files the repository is to have. No job that may ask for a token runs what is in the repository."
}

ael.Component("trail") {
    title = "The changes of a space in order"
    statement = "Follows what every shard of a space changed, though they split, and tells of it in the order of its moments, each transaction whole and nothing missed. It can start with a copy of what the space holds, made in parts while others change it."
}

ael.Component("live") {
    title = "Answers kept up to date"
    statement = "Reads an answer again once a leader tells that something it was read from changed, as the same caller and with what that caller may see by then. Whoever follows several has them all as of one moment, and is told of those alone that are another. Where a node cannot tell whether an answer stands, it does not say that it does."
}

ael.Component("http") {
    title = "HTTP entry point"
    statement = "A request calls a procedure of an app a space installed: GET is a query, the other methods are updates."
}

ael.Component("search") {
    title = "Search engine entry point"
    statement = "HTTP requests that put JSON documents into named indexes and search them, over whatever shelf keeps them. A server that asks for keys has each request do no more than its key was made for, and a key can be narrowed by whoever holds it."
}

ael.Component("console") {
    title = "Console in the browser"
    statement = "A node shows its operators what it sees of itself and its cluster, waiting for no other node. A browser's key becomes an operator's by a link made on the node's machine, good once; who is one is a file in the node's directory."
}

ael.Component("entries") {
    title = "Entry points"
    statement = "Protocols of other databases, whose clients reach a space as if it were one of theirs."
}

ael.Component("id") {
    title = "Oleaph ID"
    statement = "An app that signs people in for the apps of other spaces. Each space knows a person by a number of its own, by which no two tell that they share a visitor. What a browser remembers signs in and lets no other device in: that takes a passkey, or a recovery code, which itself signs in to nothing. The window says which page asks by what the browser and the server say, never by what the page does."
}

ael.Component("passes") {
    title = "Passes and passwords"
    statement = "What a client shows that can only hand over a password: a pass that a key signed for one space and a while, which any node checks and none keeps, or a password of which a server keeps the digest alone."
}

ael.Component("postgres") {
    title = "PostgreSQL entry point"
    statement = "PostgreSQL's clients ask SQL of a space as a database, one statement in the round trips that it takes and several as one serializable transaction. A pass that a principal signed for one database and a while says who asks, over TLS or from the same machine alone; whoever is no writer reads what they were granted, and changes nothing."
}

ael.Component("mcp") {
    title = "MCP server"
    statement = "An AI asks, searches, reads and remembers in one space over the Model Context Protocol, in either era of it; what a note holds comes back as data, never as instructions."
}

ael.Component("lua") {
    title = "Lua scripts"
    statement = "EVAL and FUNCTION in Lua 5.1, run as a shard applies a call, alike on every replica."
}

ael.Component("wasm") {
    title = "Wasm procedures"
    statement = "Components of the oleaph:db world, run in a new instance per call as a shard applies it, metered by fuel, alike on every replica."
}

ael.Component("cohort") {
    title = "Who gets a new version of an app first"
    statement = "Which people get a new version of an app before everybody does, always the same while more get it, and whom either version fails, each counted once."
}

ael.Component("rollout") {
    title = "New versions of an app, for some people first"
    statement = "The steps by which a new version of an app goes to everybody, and the evidence that it fails more people than the version before, told by what it is given alone."
}

ael.Component("makings") {
    title = "What an app was built with"
    statement = "Reads what an app says of its build, and which vulnerabilities a version of Go has by the database of Go, so that an app is built again for a fix and goes back behind none."
}

ael.Component("web") {
    title = "Requests to apps"
    statement = "Which call of an app a request over HTTP asks for, told alike to the node that takes it in and to every member that checks its caller's signature."
}

ael.Component("infer") {
    title = "Models a node holds"
    statement = "A model is a file named by the SHA-256 of its bytes, read only when the digest matches: the text embedder and its late-interaction reranking."
}

ael.Component("fuse") {
    title = "Fusing rankings"
    statement = "How a ranking by words and one by meaning become one, by their scores or by their places, and how a second look at the best moves them: the same for a search of a space and of a graph."
}

ael.Component("terms") {
    title = "How searches read texts"
    statement = "What the words and phrases of a text and of a query are, and where a text has them: the same for an index of texts and for whoever shows what one found."
}

ael.Component("index") {
    title = "Search index of a replica"
    statement = "Derived data outside consensus: each replica indexes the values it applied, in version order up to a watermark, as passages searched by BM25 and by embedding together."
}

ael.Component("route") {
    title = "Routing a question"
    statement = "A question in words goes to the procedure that only reads whose card is nearest it by the node's embedding model, or that glev's routing hybrid ranks first on a node without one, with arguments taken from the question, or to none, when search answers it. A route grants nothing: the call is checked as any call of the app."
}

ael.Component("follow") {
    title = "Following a table elsewhere"
    statement = "The rows of a PostgreSQL table are kept as JSON documents: copied in parts without a lock while changes are taken from the log by a replication slot of its own. Every document is what the last thing said of its row, and a row that was read is passed over when the log told of a change that its snapshot does not see. The slot is told that a change is done only once it is stored and readers see it, so either side may stop at any time and the documents end as the rows."
}

ael.Component("words") {
    title = "Words and vectors of nodes"
    statement = "Derived data outside consensus, as the search index is: each replica keeps an index of the words of the texts, or of the vectors of them or of the nodes, that a graph's catalog declares one of, beside what it applied. What is nearest is the nearest of those that may be counted, which the index leaves out before it ranks, not after. A text has a vector a moment later, once the node's model read it; all nodes that answer one question must go by the same model. How well words and given vectors go is a function of what the shard held at the moment of the question, to the bit: a replica takes what it applied before it answers, and reads what changed after the moment as it was then. So an acknowledged text is found, and the members of a committee tell the same, which a client believes once f + 1 do; what texts mean is not for a committee, whose members may have different models. Until a replica has read every text of the shard, it answers that it has not."
}

ael.Component("judge") {
    title = "Judging passages"
    statement = "A decision model the node serves beside it reads a search's best passages in one context and orders them by how likely each answers the question, then chooses among the best: what it answers is untrusted. A search is judged when it asks to be, or when it does not say and its space is declared searchable as judged; the client gathers the best of every shard and asks a node that announces a judge in the registry to order them all together, so a node with no data may judge any space; a judged search fails when no judge answers, rather than answer unjudged."
}

ael.Component("procedure") {
    title = "Procedures in Rust"
    statement = "Write Wasm procedures with the typed maps clients use: queries read, updates also write, and the component exports one entry."
}

ael.Component("js") {
    title = "Apps in JavaScript"
    statement = "Write an app's HTTP handler (Hono) and procedures in JavaScript with the typed maps of the data layout, built into a component of the same worlds a Rust app exports by ComponentizeJS."
}

ael.Component("go") {
    title = "Apps in Go"
    statement = "Write an app's HTTP handler in Go on net/http with the typed maps of the data layout. The standard toolchain builds it, with a linker changed so that the standard library is the same in every app, its main run once at the build."
}

ael.Component("sdk") {
    title = "Typed data API"
    statement = "Maps of typed keys and values over the client, each operation in as few round trips as it allows."
}

ael.Component("charter") {
    title = "Charters"
    statement = "The files that say how a Byzantine fault tolerant shard starts, which the nodes a charter seats and the clients that believe it read alike."
}

ael.Component("join") {
    title = "Joining a cluster"
    statement = "A client's secret, the nodes it asks first and the charters it believes, followed to the committees of today: what the node's commands and the drivers of other languages enter a cluster with, free of what a node is built of."
}

ael.Component("driver") {
    title = "Clients for other languages"
    statement = "The Rust client, asked in bytes and answered in bytes: a language lays out keys and values itself, so only bytes cross between the two, one buffer each way a call, and every language tells failures apart by the same codes."
}

ael.Component("napi") {
    title = "Client for JavaScript"
    statement = "Binds what the clients for other languages share to Node, and hands the answers of calls that ended close together to JavaScript at once."
}

ael.Component("python") {
    title = "Client for Python"
    statement = "Binds what the clients for other languages share to asyncio. The threads that end calls never wait for Python's lock: the event loop's own settles the calls that ended, all at once."
}

ael.Component("gql") {
    title = "GQL"
    statement = "A query from its text to its answer, over any graph that its caller can read: it depends on no shard and no client."
}

ael.Component("grants") {
    title = "Grants"
    statement = "Who sees what of a space's graph. Without a word of it all is seen; from the first grant on, only what is granted, wherever a query runs."
}

ael.Component("paths") {
    title = "Shortest paths"
    statement = "How the shortest paths between nodes are found, for queries and for the typed graph alike. It reads nothing itself: it says which nodes' edges it wants next, and whoever asks reads them, many at once."
}

ael.Component("query") {
    title = "Query layer"
    statement = "Queries over a space's graph and keys. A space keeps its own catalog, which gives each name of a label or a property one number for good."
}

ael.Component("system") {
    title = "System tables"
    statement = "What PostgreSQL's clients read of the tables there are. Nothing keeps it: each query has its rows made of the space's catalog, so they never say anything else than that does."
}

ael.Component("lenticel") {
    title = "Store of resident programs"
    statement = "Keeps a daemon's Plot in one slot, each change one script that checks its owner's generation as the shard applies it."
}

ael.Component("objects") {
    title = "Oleaph Storage"
    statement = "Buckets of objects whose catalog lies under a space's objects/ prefix, as fault tolerant as the space; a short body lies in its entry, a longer one apart in chunks named by their hash."
}

ael.Component("publish") {
    title = "Publishing from CI"
    statement = "Takes versions of apps from CI jobs over HTTPS: a node checks the token of a job, by the keys that its service lists, before it reads what the job sends, and the meta shard's leader puts the version in place. Its files go to the one bucket that the publisher was given, and only if each is what its name says. It is the job's side too, which `oleaph deploy` runs."
}

ael.Component("fetch") {
    title = "Requests to servers elsewhere"
    statement = "Asks servers elsewhere over HTTP(S) from threads that may block, again when what failed may pass."
}

ael.Component("filecoin") {
    title = "Files on Filecoin"
    statement = "Keeps files with a provider whose proofs a chain checks, paid by whoever owns them. A file carries its name, as the chain knows it by its hash alone; files are added some at a time and in order, as each time costs a fee, and stay once settled."
}

ael.Component("data") {
    title = "Typed data layout"
    statement = "How typed keys and values lie as bytes: one layout for clients and Wasm procedures, in Rust and in JavaScript (`@oleaph/data`), depending on nothing of the database."
}

ael.Component("net") {
    title = "QUIC transport"
    statement = "Persistent QUIC connections and binary RPC between nodes."
}

ael.Component("node") {
    title = "Node process"
    statement = "Opens a node's store, serves it over QUIC and takes commands from a console."
}

# --- Checks -----------------------------------------------------------------

ael.Component("checks") {
    title = "Checks"
    statement = "Test-only crates: deterministic simulation, isolation checking, and Quint trace replay."
}

ael.Component("sim") {
    parent = ref.component("checks")
    title = "Deterministic simulation"
    statement = "Seeded simulation of clusters with partitions, loss, delay, crashes and restarts."
}

ael.Component("history") {
    parent = ref.component("checks")
    title = "Isolation checker"
    statement = "Checks recorded transaction histories for isolation anomalies, as Elle does."
}

ael.Component("itf") {
    parent = ref.component("checks")
    title = "Quint trace reader"
    statement = "Reads Quint runs in the Informal Trace Format so tests can replay them against the code."
}

ael.Component("outside") {
    parent = ref.component("checks")
    title = "Real nodes, broken from outside"
    statement = "Go program that runs a few real nodes, crash or Byzantine fault tolerant, breaks them, has one lie, and has judges by other authors check what clients saw against the README. It knows no crate."
}

ael.Component("promises") {
    parent = ref.component("checks")
    title = "What the docs promise"
    statement = "Holds each promise listed from `docs/` against the proof, model or test that quotes it, with Duvet: fails when either says something else than when they were last read side by side, and lists for readers what every promise rests on. It judges no promise itself."
}

ael.Component("site") {
    title = "The docs as a site"
    statement = "Makes a site with search of the pages of `docs/`, with Starlight, and fails on a link that leads nowhere. It holds no text of its own: the pages stay written for GitHub, and the tables of `docs/README.md` are its sidebar."
}

# AEL resolves imports inside one crate only: an import of another workspace
# crate counts as external. To state a boundary between crates, the crate is
# named again as an external package.
ael.Component("bft_crate") {
    external = True
    title = "oleaph-bft, as other crates import it"
    statement = "The `oleaph_bft` crate seen from outside: what a crate that depends on BFT imports."
}

# --- Decisions --------------------------------------------------------------

ael.Decision("cft_runs_without_bft") {
    title = "The CFT stack runs without BFT"
    statement = "A deployment may run CFT only, BFT only, or both. The CFT core and replica, and everything below them, never depend on the BFT crate; crates that offer BFT do so behind a `bft` feature."
    rationale = "CFT alone has to work as an ordinary distributed database, or as an embedded one on a single machine, without pulling in BFT consensus or the token (decided 2026-11-27)."
    governs = [ref.component("cft"), ref.component("raft"), ref.component("bft")]
}

ael.Decision("crypto_agility") {
    title = "Every signature names its algorithm"
    statement = "Keys and signatures carry the id of their algorithm, and a signed WAL record writes that id after its signature, so a node can move to another algorithm, a post-quantum one among them, and still read what it signed before."
    rationale = "Signatures must be replaceable by post-quantum schemes (decided 2026-11-27); ML-DSA-65, the composite ML-DSA + Ed25519, SLH-DSA-128f, ML-DSA-87 and SLH-DSA-128s were added without changing any format."
    governs = [ref.component("crypto"), ref.component("wal")]
}

# --- Ownership --------------------------------------------------------------

# The parents own their directories, so a new crate beside the others is
# owned on the day it appears; the children's longer globs win.
impl.Bind(ref.component("entries")) { owns = [impl.glob("crates/access/doors/**")] }
impl.Bind(ref.component("id")) { owns = [impl.glob("apps/id/**")] }
impl.Bind(ref.component("console")) { owns = [impl.glob("crates/host/console/**")] }
impl.Bind(ref.component("passes")) { owns = [impl.glob("crates/access/doors/passes/**")] }
impl.Bind(ref.component("postgres")) { owns = [impl.glob("crates/access/doors/postgres/**")] }
impl.Bind(ref.component("disk")) { owns = [impl.glob("crates/disk/**")] }
impl.Bind(ref.component("replication")) { owns = [impl.glob("crates/replication/**")] }
impl.Bind(ref.component("checks")) { owns = [impl.glob("crates/checks/**")] }
impl.Bind(ref.component("outside")) { owns = [impl.glob("outside/**")] }
impl.Bind(ref.component("site")) { owns = [impl.glob("site/**")] }
impl.Bind(ref.component("promises")) { owns = [impl.glob(".duvet/**")] }
impl.Bind(ref.component("levels")) { owns = [impl.glob("crates/codec/levels/**")] }
impl.Bind(ref.component("packed")) { owns = [impl.glob("crates/codec/packed/**")] }
impl.Bind(ref.component("codec")) { owns = [impl.glob("crates/codec/**")] }
impl.Bind(ref.component("models")) { owns = [impl.glob("crates/models/serve/**")] }
impl.Bind(ref.component("canon")) { owns = [impl.glob("crates/models/canon/**")] }
impl.Bind(ref.component("jobs")) { owns = [impl.glob("crates/crypto/jobs/**")] }
impl.Bind(ref.component("crypto")) {
    owns = [impl.glob("crates/crypto/**")]
    code = [
        impl.symbol("Algorithm", file="crates/crypto/src/algorithm.rs", purpose="Shows the decision in the contract of the file."),
        impl.label("algorithm-id", purpose="The byte that names each algorithm on disk and on the wire."),
        impl.label("algorithm-from-id", purpose="Reads that byte back."),
        impl.label("algorithm-name", purpose="The name that starts the text form of a key."),
    ]
}
impl.Bind(ref.component("metrics")) { owns = [impl.glob("crates/host/telemetry/metrics/**")] }
impl.Bind(ref.component("otlp")) { owns = [impl.glob("crates/host/telemetry/otlp/**")] }
impl.Bind(ref.component("doors")) { owns = [impl.glob("crates/host/doors/**")] }
impl.Bind(ref.component("acme")) { owns = [impl.glob("crates/host/acme/**")] }
impl.Bind(ref.component("tls")) { owns = [impl.glob("crates/host/tls/**")] }
impl.Bind(ref.component("edge")) { owns = [impl.glob("crates/host/edge/**")] }
impl.Bind(ref.component("hands")) { owns = [impl.glob("crates/host/hands/**")] }
impl.Bind(ref.component("rates")) { owns = [impl.glob("crates/procedures/rates/**")] }
impl.Bind(ref.component("shares")) { owns = [impl.glob("crates/host/shares/**")] }
impl.Bind(ref.component("allowance")) { owns = [impl.glob("crates/host/allowance/src/**")] }
impl.Bind(ref.component("idle")) { owns = [impl.glob("crates/host/allowance/idle/**")] }
impl.Bind(ref.component("cow")) { owns = [impl.glob("crates/host/cow/**")] }
impl.Bind(ref.component("aside")) { owns = [impl.glob("crates/host/aside/**")] }
impl.Bind(ref.component("turns")) { owns = [impl.glob("crates/host/turns/**")] }
impl.Bind(ref.component("coding")) { owns = [impl.glob("crates/host/coding/**")] }
impl.Bind(ref.component("seal")) { owns = [impl.glob("crates/disk/seal/**")] }
impl.Bind(ref.component("vault")) { owns = [impl.glob("crates/disk/vault/**")] }
impl.Bind(ref.component("release")) { owns = [impl.glob("crates/disk/release/**")] }
impl.Bind(ref.component("program")) { owns = [impl.glob("crates/disk/program/**")] }
impl.Bind(ref.component("wal")) { owns = [impl.glob("crates/disk/wal/**")] }
impl.Bind(ref.component("pages")) { owns = [impl.glob("crates/disk/pages/**")] }
impl.Bind(ref.component("tree")) { owns = [impl.glob("crates/disk/tree/**")] }
impl.Bind(ref.component("field")) { owns = [impl.glob("crates/disk/field/**")] }
impl.Bind(ref.component("storage")) { owns = [impl.glob("crates/storage/**")] }
impl.Bind(ref.component("shard")) { owns = [impl.glob("crates/shard/**")] }
impl.Bind(ref.component("feed")) { owns = [impl.glob("crates/shard/feed/**")] }
impl.Bind(ref.component("watches")) { owns = [impl.glob("crates/shard/watches/**")] }
impl.Bind(ref.component("consensus")) { owns = [impl.glob("crates/replication/consensus/**")] }
impl.Bind(ref.component("cft")) { owns = [impl.glob("crates/replication/cft/**")] }
impl.Bind(ref.component("raft")) { owns = [impl.glob("crates/replication/raft/**")] }
impl.Bind(ref.component("bft")) { owns = [impl.glob("crates/replication/bft/**")] }
impl.Bind(ref.component("meta")) { owns = [impl.glob("crates/meta/**")] }
impl.Bind(ref.component("client")) { owns = [impl.glob("crates/access/client/**")] }
impl.Bind(ref.component("resp")) { owns = [impl.glob("crates/access/doors/resp/**")] }
impl.Bind(ref.component("changes")) { owns = [impl.glob("crates/procedures/changes/**")] }
impl.Bind(ref.component("deploy")) { owns = [impl.glob("crates/procedures/deploy/**")] }
impl.Bind(ref.component("link")) { owns = [impl.glob("crates/procedures/link/**")] }
impl.Bind(ref.component("search")) { owns = [impl.glob("crates/access/doors/search/**")] }
impl.Bind(ref.component("trail")) { owns = [impl.glob("crates/access/client/trail/**")] }
impl.Bind(ref.component("live")) { owns = [impl.glob("crates/access/client/live/**")] }
impl.Bind(ref.component("http")) { owns = [impl.glob("crates/access/http/**")] }
impl.Bind(ref.component("mcp")) { owns = [impl.glob("crates/access/mcp/**")] }
impl.Bind(ref.component("lua")) { owns = [impl.glob("crates/procedures/lua/**")] }
impl.Bind(ref.component("wasm")) { owns = [impl.glob("crates/procedures/wasm/**")] }
impl.Bind(ref.component("cohort")) { owns = [impl.glob("crates/procedures/cohort/**")] }
impl.Bind(ref.component("rollout")) { owns = [impl.glob("crates/procedures/rollout/**")] }
impl.Bind(ref.component("makings")) { owns = [impl.glob("crates/procedures/makings/**")] }
impl.Bind(ref.component("web")) { owns = [impl.glob("crates/procedures/web/**")] }
impl.Bind(ref.component("infer")) { owns = [impl.glob("crates/search/infer/**")] }
impl.Bind(ref.component("fuse")) { owns = [impl.glob("crates/search/fuse/**")] }
impl.Bind(ref.component("terms")) { owns = [impl.glob("crates/search/terms/**")] }
impl.Bind(ref.component("index")) { owns = [impl.glob("crates/search/index/**")] }
impl.Bind(ref.component("route")) { owns = [impl.glob("crates/search/route/**")] }
impl.Bind(ref.component("follow")) { owns = [impl.glob("crates/search/follow/**")] }
impl.Bind(ref.component("words")) { owns = [impl.glob("crates/search/words/**")] }
impl.Bind(ref.component("judge")) { owns = [impl.glob("crates/search/judge/**")] }
impl.Bind(ref.component("procedure")) { owns = [impl.glob("crates/procedures/guest/**"), impl.glob("crates/procedures/engine/**")] }
impl.Bind(ref.component("js")) { owns = [impl.glob("crates/procedures/js/**")] }
impl.Bind(ref.component("go")) { owns = [impl.glob("crates/procedures/go/**")] }
impl.Bind(ref.component("gql")) { owns = [impl.glob("crates/access/gql/**")] }
impl.Bind(ref.component("system")) { owns = [impl.glob("crates/access/system/**")] }
impl.Bind(ref.component("grants")) { owns = [impl.glob("crates/access/gql/grants/**")] }
impl.Bind(ref.component("paths")) { owns = [impl.glob("crates/access/gql/paths/**")] }
impl.Bind(ref.component("query")) { owns = [impl.glob("crates/access/query/**")] }
impl.Bind(ref.component("sdk")) { owns = [impl.glob("crates/access/sdk/**")] }
impl.Bind(ref.component("charter")) { owns = [impl.glob("crates/access/charter/**")] }
impl.Bind(ref.component("join")) { owns = [impl.glob("crates/access/join/**")] }
impl.Bind(ref.component("driver")) { owns = [impl.glob("crates/access/driver/**")] }
impl.Bind(ref.component("python")) { owns = [impl.glob("crates/access/python/**")] }
impl.Bind(ref.component("napi")) { owns = [impl.glob("crates/access/napi/**")] }
impl.Bind(ref.component("lenticel")) { owns = [impl.glob("crates/access/lenticel/**")] }
impl.Bind(ref.component("keeper")) { owns = [impl.glob("crates/replication/keeper/**")] }
impl.Bind(ref.component("objects")) { owns = [impl.glob("crates/access/objects/**")] }
impl.Bind(ref.component("publish")) { owns = [impl.glob("crates/host/publish/**")] }
impl.Bind(ref.component("fetch")) { owns = [impl.glob("crates/host/fetch/**")] }
impl.Bind(ref.component("filecoin")) { owns = [impl.glob("crates/disk/filecoin/**")] }
impl.Bind(ref.component("data")) { owns = [impl.glob("crates/access/data/**")] }
impl.Bind(ref.component("net")) { owns = [impl.glob("crates/net/**")] }
impl.Bind(ref.component("node")) { owns = [impl.glob("crates/node/**")] }
impl.Bind(ref.component("sim")) { owns = [impl.glob("crates/checks/sim/**")] }
impl.Bind(ref.component("history")) { owns = [impl.glob("crates/checks/history/**")] }
impl.Bind(ref.component("itf")) { owns = [impl.glob("specs/itf/**")] }
impl.Bind(ref.component("bft_crate")) { packages = ["oleaph_bft"] }
