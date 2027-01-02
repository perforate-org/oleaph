# Redis clients

Redis clients, `redis-cli` among them, reach the keys of one space over RESP2 or RESP3. There
are three ways in:

| Command | What it does |
| --- | --- |
| `oleaph run … --redis <addr>` | the node serves `default`; `--redis-db <n>=<name>` adds other spaces, for `SELECT <n>` |
| `oleaph run … --redis-cluster <addr>` | the node is one of a Redis Cluster, and sends clients to the leader of each slot |
| `oleaph redis …` | a gateway outside the nodes, which joins as a client and serves `--space` |

```sh
$K redis --dir client --peer $P1 --space default --listen 127.0.0.1:6379 &
redis-cli set apple red
redis-cli get apple
```

At an address that only this machine reaches, such as `127.0.0.1`, anyone may read and change
everything. A server that other machines reach does not start until you say who may connect.

## Say who may connect

```sh
# Makes a password, and below it the line that lets it in.
$ oleaph redis-password shop default write
qHk0mSxq4cY0…
shop default write 4b1f0c…

# Put the line into a file, and the password where the program finds it.
oleaph run … --redis 0.0.0.0:6379 --redis-passwords redis-passwords \
  --redis-cert cert.pem --redis-key key.pem

REDISCLI_AUTH=qHk0mSxq4cY0… redis-cli -h db.example --tls get apple
```

A program connects to `rediss://shop:<password>@db.example:6379`.

- Each line opens one space: `<name> <space> read|write <SHA-256 of the password>`. Give a password
  more lines to open more spaces. `read` lets it read, and change nothing. What it may not do
  answers `NOPERM`.
- The file holds no password, so whoever reads the file cannot connect. Make each password with
  `oleaph redis-password`: one that you think of yourself can be guessed from the file.
- The node looks at the file every ten seconds. Take a line out, and the connections that gave its
  password close at their next command. A file with a mistake in it changes nothing, and the node
  says so once.
- To replace a password, add a line for the new one with the same name, change the program, and take
  the old line out.
- A client that has not shown one is told `NOAUTH` to everything. It has a minute to show one, and
  may send no more than 32 KiB at once until then. After three in a row that are not good, its
  connection closes.
- Channels belong to no space. Who may read database 0 may listen to them, and who may write it may
  publish.

`--redis-anyone` lets anyone in instead, for a network that only your programs reach. All of these
options work with `--redis-cluster` and `oleaph redis` too.

### Passes

For a person, or a program that can run a command, a **pass** is safer, since it stops working by
itself. It is the same as [for PostgreSQL](postgresql.md#say-who-may-connect): a text that your key
signed, for one space and for a time.

```sh
oleaph run … --redis 0.0.0.0:6379 --redis-writer <principal> \
  --redis-cert cert.pem --redis-key key.pem

REDISCLI_AUTH="$(oleaph pass ~/me default --for 1h)" redis-cli -h db.example --tls get apple
```

- `<principal>` is what `oleaph key ~/me --caller` shows. Name as many as you like, each with a
  `--redis-writer` of its own.
- A pass opens the one space that it was signed for, to read and write. To use several spaces, open a
  connection for each.
- A connection stays open after its pass expires. To connect again, the client needs a new one, so a
  program that runs for long is better off with a password.

## Encrypt the connections

With `--redis-cert <pem>` and `--redis-key <pem>` clients can connect over TLS. The same port takes
both, and the server tells them apart by what the client sends first. But from another machine, one
that is not encrypted is refused, as anyone on the way could read its password.

- The name that clients connect to has to be in the certificate.
- A client that knows Redis Cluster goes from node to node, and it is sent to the name that each node
  has in `--redis-cluster-name`, such as `n1.db.example`. Without one it is sent to the address, which
  few certificates name.
- The node looks at the certificate files every ten seconds, so a renewed one needs no restart. The
  key exchange is post-quantum if the client speaks X25519MLKEM768.

## Commands

Strings, hashes, lists, sets and sorted sets work, and so do expiry, transactions, Lua scripts,
functions and channels. Streams, bitmaps, HyperLogLog and geography are missing.
[Which Redis commands work](support/redis.md) lists every command.

A write to one shard is one command in its log. Commands that read before they write, such as
`INCR`, do both where the shard applies them, so no other write comes between.

## What differs from Redis

- An `MSET` over several shards commits all of its keys or none. A `DEL` over several shards
  removes each key on its own.
- `EXEC` and `WATCH` answer `CROSSSLOT` when their keys are on several shards.
- When a command inside `MULTI` fails, such as `INCR` on a value that is no number, `EXEC` fails
  and writes nothing. In Redis the other commands still take effect.
- `MULTI` takes only commands on keys. `HGETALL`, `ZRANGE` and others that read a range cannot be
  in one.
- `GET` of a hash answers nil. `SET NX` over a hash answers `WRONGTYPE`.
- `BYLEX` is missing. Scores come as strings in RESP3 too. One `ZRANGE` answers at most 65,536
  entries.
- A request holds at most 64 MiB in all, the most that a shard's log takes in one command. Redis
  allows 512 MiB in each argument.
- `SCAN` and `KEYS` show only keys that were written through Redis.

### Counters with bounds

`INCR`, `DECR`, `INCRBY`, `DECRBY` and `HINCRBY` take `MIN n` and `MAX n`, which Redis does not
have. If the sum would leave the bounds, nothing is written and the answer is nil.
`DECRBY stamina 10 MIN 0` spends only what is there, in one round trip, with neither `WATCH` nor
Lua. Inside `MULTI`, a sum out of bounds fails the whole `EXEC`.

## Copies that a client keeps

A client that keeps copies of what it reads, as the client-side caching of redis-py, Jedis,
node-redis and rueidis does, sends `CLIENT TRACKING ON` once it speaks RESP3. Whenever a key that it
read may hold another value, it is sent `invalidate` with the name of the key. It hears so once,
until it reads the key again.

- It hears of every write to a part of the key, whoever makes it and through whichever node, and of
  the end of its lifetime. It hears of its own writes too.
- A copy can be wrong for as long as the message takes. On a healthy cluster that is some
  milliseconds. When the leader of the shard fails, the message comes once the node learned of that.
- When the connection closes, the client has to drop all of its copies, as with Redis.
- `OPTIN` and `OPTOUT` work, with `CLIENT CACHING`. `BCAST`, `PREFIX`, `NOLOOP` and `REDIRECT` are
  missing, and so is tracking in RESP2.
- The first read of a key takes one more round trip to its shard. The reads of others share it.
- A node tracks up to 262,144 keys. Past that it says of one of the others that it may have changed.
- A shard watches some 180,000 keys for all nodes together if their names are of 30 bytes, and fewer
  of longer ones. What a client reads past that, it hears of right after, so it keeps no copy.
- In a space that [shares its shard](shared-shards.md) with others, a client hears of each key right
  after it read it, so its copies are of no use.

## Byzantine fault tolerant spaces

The gateway signs its writes with its caller key. A `GET` is answered by one member of the committee
with a proof that the gateway checks. The state it proves is at most 20 seconds old. It always
includes writes that went through the same gateway, and is never older than what the gateway
returned before. A write that someone else just made may be missing. To read the newest value, use
`SET … GET`, or a `MULTI` that also writes.

## Redis Cluster

A node with `--redis-cluster` records its address in the meta shard, and answers `CLUSTER SLOTS`,
`SHARDS`, `NODES`, `INFO`, `MYID` and `KEYSLOT` with the leader of each shard as the owner of its
slots. For a key that another node leads it answers `MOVED <slot> <addr>`, so clients that know
Redis Cluster go straight to the leader. If the leader serves no Redis, the node that was asked
passes the command on. The console's `split slot <n>` cuts `default` where slot `<n>` begins.

## How keys are stored

A Redis key is stored under a longer key in the space. That key is made of the byte `0xFF`, the
slot (two bytes, computed as in Redis Cluster, `{tag}` included), the name, and which part of the
value it holds. Shards of such keys split only between slots, so keys of one slot always share a
shard.
