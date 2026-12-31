# Which Redis commands work

How far a [Redis client](../redis.md) gets, compared with Redis 7.4. Commands that only Redis
servers send each other are left out. A test holds this page to the code. What a command does
otherwise than in Redis is told under [What differs from Redis](../redis.md#what-differs-from-redis).

An unknown command is refused with `ERR unknown command`, and an option that is not read with
`ERR syntax error`.

## Commands

| Kind | Works | Commands |
| --- | --- | --- |
| Strings | yes | `APPEND` `DECR` `DECRBY` `GET` `GETDEL` `GETEX` `GETSET` `INCR` `INCRBY` `MGET` `MSET` `PSETEX` `SET` `SETEX` `SETNX` `STRLEN` |
| Strings | no | `GETRANGE` `INCRBYFLOAT` `LCS` `MSETNX` `SETRANGE` `SUBSTR` |
| Keys | yes | `DEL` `EXISTS` `EXPIRE` `EXPIREAT` `EXPIRETIME` `KEYS` `PERSIST` `PEXPIRE` `PEXPIREAT` `PEXPIRETIME` `PTTL` `SCAN` `TTL` `TYPE` `UNLINK` |
| Keys | no | `COPY` `DUMP` `MIGRATE` `MOVE` `OBJECT` `RANDOMKEY` `RENAME` `RENAMENX` `RESTORE` `SORT` `SORT_RO` `TOUCH` `WAIT` `WAITAOF` |
| Hashes | yes | `HDEL` `HEXISTS` `HGET` `HGETALL` `HINCRBY` `HKEYS` `HLEN` `HMGET` `HMSET` `HSET` `HSETNX` `HSTRLEN` `HVALS` |
| Hashes | no | `HEXPIRE` `HEXPIREAT` `HEXPIRETIME` `HINCRBYFLOAT` `HPERSIST` `HPEXPIRE` `HPEXPIREAT` `HPEXPIRETIME` `HPTTL` `HRANDFIELD` `HSCAN` `HTTL` |
| Lists | yes | `BLMOVE` `BLPOP` `BRPOP` `BRPOPLPUSH` `LINDEX` `LINSERT` `LLEN` `LMOVE` `LPOP` `LPOS` `LPUSH` `LPUSHX` `LRANGE` `LREM` `LSET` `LTRIM` `RPOP` `RPOPLPUSH` `RPUSH` `RPUSHX` |
| Lists | no | `BLMPOP` `LMPOP` |
| Sets | yes | `SADD` `SCARD` `SDIFF` `SDIFFSTORE` `SINTER` `SINTERCARD` `SINTERSTORE` `SISMEMBER` `SMEMBERS` `SMISMEMBER` `SMOVE` `SPOP` `SRANDMEMBER` `SREM` `SSCAN` `SUNION` `SUNIONSTORE` |
| Sorted sets | yes | `ZADD` `ZCARD` `ZCOUNT` `ZINCRBY` `ZMSCORE` `ZRANGE` `ZRANGEBYSCORE` `ZRANK` `ZREM` `ZREVRANGE` `ZREVRANGEBYSCORE` `ZREVRANK` `ZSCORE` |
| Sorted sets | no | `BZMPOP` `BZPOPMAX` `BZPOPMIN` `ZDIFF` `ZDIFFSTORE` `ZINTER` `ZINTERCARD` `ZINTERSTORE` `ZLEXCOUNT` `ZMPOP` `ZPOPMAX` `ZPOPMIN` `ZRANDMEMBER` `ZRANGEBYLEX` `ZRANGESTORE` `ZREMRANGEBYLEX` `ZREMRANGEBYRANK` `ZREMRANGEBYSCORE` `ZREVRANGEBYLEX` `ZSCAN` `ZUNION` `ZUNIONSTORE` |
| Transactions | yes | `DISCARD` `EXEC` `MULTI` `UNWATCH` `WATCH` |
| Scripts and functions | yes | `EVAL` `EVALSHA` `EVALSHA_RO` `EVAL_RO` `FCALL` `FCALL_RO` `FUNCTION` `SCRIPT` |
| Channels | yes | `PSUBSCRIBE` `PUBLISH` `PUBSUB` `PUNSUBSCRIBE` `SUBSCRIBE` `UNSUBSCRIBE` |
| Channels | no | `SPUBLISH` `SSUBSCRIBE` `SUNSUBSCRIBE` |
| Connections and Redis Cluster | yes | `ASKING` `AUTH` `CLIENT` `CLUSTER` `ECHO` `HELLO` `PING` `QUIT` `READONLY` `READWRITE` `RESET` `SELECT` |
| Server | yes | `COMMAND` `CONFIG` `INFO` `TIME` |
| Server | no | `ACL` `BGREWRITEAOF` `BGSAVE` `DBSIZE` `DEBUG` `FAILOVER` `FLUSHALL` `FLUSHDB` `LASTSAVE` `LATENCY` `LOLWUT` `MEMORY` `MODULE` `MONITOR` `REPLICAOF` `ROLE` `SAVE` `SHUTDOWN` `SLOWLOG` `SWAPDB` |
| Bitmaps | no | `BITCOUNT` `BITFIELD` `BITFIELD_RO` `BITOP` `BITPOS` `GETBIT` `SETBIT` |
| HyperLogLog | no | `PFADD` `PFCOUNT` `PFMERGE` |
| Geography | no | `GEOADD` `GEODIST` `GEOHASH` `GEOPOS` `GEORADIUS` `GEORADIUSBYMEMBER` `GEORADIUSBYMEMBER_RO` `GEORADIUS_RO` `GEOSEARCH` `GEOSEARCHSTORE` |
| Streams | no | `XACK` `XADD` `XAUTOCLAIM` `XCLAIM` `XDEL` `XGROUP` `XINFO` `XLEN` `XPENDING` `XRANGE` `XREAD` `XREADGROUP` `XREVRANGE` `XSETID` `XTRIM` |

`INFO` and `COMMAND` answer what clients ask for when they connect, and not all that Redis tells.

## Options

| Feature | Works | Example |
| --- | --- | --- |
| Expiry in `SET`, and what was there before | yes | `SET k v NX EX 10` `SET k v XX PXAT 1800000000000` `SET k v KEEPTTL GET` |
| `EXPIRE` and its like only for some keys | yes | `EXPIRE k 10 NX` `EXPIRE k 10 XX` `PEXPIRE k 10 GT` `EXPIREAT k 1800000000 LT` |
| `GETEX` that changes the expiry | yes | `GETEX k EX 10` `GETEX k PERSIST` |
| Counters with bounds, which Redis does not have | yes | `INCRBY k 10 MAX 100` `DECRBY k 10 MIN 0` `HINCRBY h f 1 MIN 0 MAX 9` |
| `SCAN` with a pattern, a count and a type | yes | `SCAN 0 MATCH a* COUNT 100 TYPE hash` |
| `ZADD` with conditions | yes | `ZADD z NX 1 a` `ZADD z XX GT CH 2 a` `ZADD z LT 1 a` `ZADD z INCR 1 a` |
| `ZRANGE` by rank or score | yes | `ZRANGE z 0 -1 REV WITHSCORES` `ZRANGE z (1 +inf BYSCORE LIMIT 0 10` |
| `ZRANGE` by name | no | `ZRANGE z [a [b BYLEX` |
| `ZRANK` with the score | yes | `ZRANK z a WITHSCORE` |
| `LPOS` and `LMOVE` | yes | `LPOS l a RANK 2 COUNT 0 MAXLEN 100` `LMOVE a b LEFT RIGHT` |
| `LPOP` and `SPOP` of several | yes | `LPOP l 3` `SPOP s 3` `SRANDMEMBER s -3` |
| `HELLO` for RESP3 | yes | `HELLO 3 SETNAME me` |
| `CLIENT` | yes | `CLIENT SETNAME me` `CLIENT GETNAME` `CLIENT ID` `CLIENT SETINFO LIB-NAME me` |
| `CLIENT` for tracking, in RESP3 | yes | `CLIENT TRACKING ON` `CLIENT TRACKING ON OPTIN` `CLIENT TRACKING ON OPTOUT` `CLIENT TRACKING OFF` `CLIENT CACHING YES` `CLIENT TRACKINGINFO` `CLIENT GETREDIR` |
| `CLIENT TRACKING` of prefixes, or through another connection | no | `CLIENT TRACKING ON BCAST` `CLIENT TRACKING ON BCAST PREFIX a` `CLIENT TRACKING ON REDIRECT 4` `CLIENT TRACKING ON NOLOOP` |
| `CLIENT` for other connections | no | `CLIENT LIST` `CLIENT KILL ID 1` |
| `CONFIG GET`, which finds no setting | yes | `CONFIG GET maxmemory` |
| `CONFIG SET` | no | `CONFIG SET maxmemory 1` |
| `SCRIPT` and `FUNCTION` | yes | `SCRIPT LOAD x` `SCRIPT EXISTS a` `SCRIPT FLUSH` `FUNCTION LOAD REPLACE x` `FUNCTION LIST WITHCODE` `FUNCTION DELETE x` `FUNCTION FLUSH` |
| `SCRIPT KILL` and `FUNCTION DUMP` | no | `SCRIPT KILL` `FUNCTION DUMP` |
| `PUBSUB` | yes | `PUBSUB CHANNELS a*` `PUBSUB NUMSUB a` `PUBSUB NUMPAT` |
| `CLUSTER` for clients | yes | `CLUSTER SLOTS` `CLUSTER SHARDS` `CLUSTER NODES` `CLUSTER INFO` `CLUSTER MYID` `CLUSTER KEYSLOT a` |
| `CLUSTER` that changes the cluster | no | `CLUSTER MEET 127.0.0.1 1` `CLUSTER FAILOVER` `CLUSTER ADDSLOTS 1` |
