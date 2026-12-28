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

## Commands

| Kind | Commands |
| --- | --- |
| Strings | `GET` `SET` `SETNX` `SETEX` `PSETEX` `GETSET` `GETDEL` `GETEX` `MGET` `MSET` `INCR` `INCRBY` `DECR` `DECRBY` `APPEND` `STRLEN` |
| Keys | `DEL` `UNLINK` `EXISTS` `TYPE` `SCAN` `KEYS` `EXPIRE` `PEXPIRE` `EXPIREAT` `PEXPIREAT` `TTL` `PTTL` `EXPIRETIME` `PEXPIRETIME` `PERSIST` |
| Hashes | `HSET` `HMSET` `HSETNX` `HGET` `HMGET` `HEXISTS` `HSTRLEN` `HLEN` `HDEL` `HINCRBY` `HGETALL` `HKEYS` `HVALS` |
| Lists | `LPUSH` `RPUSH` `LPUSHX` `RPUSHX` `LPOP` `RPOP` `LLEN` `LINDEX` `LRANGE` `LSET` `LINSERT` `LREM` `LTRIM` `LPOS` `LMOVE` `RPOPLPUSH` `BLPOP` `BRPOP` `BLMOVE` `BRPOPLPUSH` |
| Sets | `SADD` `SREM` `SISMEMBER` `SMISMEMBER` `SCARD` `SMEMBERS` `SSCAN` `SINTER` `SUNION` `SDIFF` `SINTERCARD` `SINTERSTORE` `SUNIONSTORE` `SDIFFSTORE` `SPOP` `SRANDMEMBER` `SMOVE` |
| Sorted sets | `ZADD` `ZINCRBY` `ZREM` `ZSCORE` `ZMSCORE` `ZCARD` `ZCOUNT` `ZRANK` `ZREVRANK` `ZRANGE` `ZREVRANGE` `ZRANGEBYSCORE` `ZREVRANGEBYSCORE` |
| Transactions and scripts | `MULTI` `EXEC` `DISCARD` `WATCH` `UNWATCH` `EVAL` `EVAL_RO` `EVALSHA` `EVALSHA_RO` `SCRIPT` `FCALL` `FCALL_RO` `FUNCTION` |
| Channels | `SUBSCRIBE` `PSUBSCRIBE` `UNSUBSCRIBE` `PUNSUBSCRIBE` `PUBLISH` `PUBSUB` |
| Connections | `PING` `ECHO` `HELLO` `AUTH` `SELECT` `CLIENT` `COMMAND` `CONFIG` `INFO` `TIME` `CLUSTER` `QUIT` `RESET` |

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
