# Protect a node from crowds and attacks

A node bounds what those who connect to it can take, so that some of them cannot keep the others
out. These are the limits, and what to set up around them.

## Connections

Redis, PostgreSQL, HTTP, HTTPS, S3, search and console clients connect over TCP. The node takes as
many of them at once as three quarters of the files it may have open (`ulimit -n`).

- **One address has a share.** An IPv4 address, or an IPv6 network (`/64`), has at most an eighth of
  those connections: 32 at least and 1,024 at most. One more is closed at once. Change it with
  `--connections-each <n>`.
- **A proxy on the same machine has no such limit,** nor has any other connection from there. For a
  proxy on another machine, [say where it is](#behind-a-proxy). For a NAT, raise the limit: all who
  come through count as one address.
- **Every port keeps some connections for its own clients**, 64 at most, so a crowd at the HTTPS port
  leaves room at the console's.
- **Clients that stand still are let go.** A client has 60 seconds to send the head of a request over
  HTTPS and 180 over plain HTTP, 60 seconds for each next piece of a request over Redis, and as long
  to take some of what it is sent. One that is gone without a word is noticed in some three minutes.

## Memory for requests

What clients send is in memory until it is answered. HTTP, HTTPS, search, console, Redis and
PostgreSQL clients share 512 MiB for that; change it with `--unanswered <MiB>`.

- **Who holds much leaves as much again.** Those from one address or network hold at most half of
  what is left: one alone gets a third of it all, and the next a third of the rest. Those from the
  same machine as the node, as behind a proxy, together hold at most half of it all.
- **A request that finds no room is refused**, with `503` over HTTP and `OOM` over Redis, and the
  client may try again. A PostgreSQL client whose message finds none is told `53200` and loses its
  connection.
- **Replies count until they are sent.** Commands sent together that read more than there is room for
  are answered a few at a time. One command that reads more than there is room for is refused with
  `OOM`. A statement of PostgreSQL that finds more rows than there is room for fails with `53200`,
  unless it has changed something for good.
- **So does what a connection keeps between its requests**: the commands of a `MULTI`, the channels
  that it listens on, prepared statements, cursors, temporary tables, and the rows of a `COPY` that
  are on the way.
- **What a query holds while it runs counts too**: its rows, what it read, and what its transaction
  changed so far. One query holds at most 512 MiB, and so does one transaction. The edges that a
  query goes along count as well, and it reads at most 256 MiB of them at a time. One that finds no
  room fails with `53200` over PostgreSQL and `503` over HTTP, and the others go on. What a node
  works out for the queries of other nodes has 512 MiB of its own, and one space takes at most half
  of it.
- **Large rows are read a few at a time.** What a query reads next comes to 64 MiB at most, unless
  one row alone is larger.
- **So it is as an index is made of what is there**, a column is added or a table is dropped. What
  there is room for goes on at once, and the rest after it.
- **Scripts of Redis clients do not pile up.** A shard keeps the newest of each slot, up to 1 MiB. An
  older one works as before: it is sent there again when it is called.
- **Nobody works for a client that is gone.** A query that only reads stops when the client that
  asked closes its connection, on every node that reads for it. One that changes something goes on.
- **To read a query takes memory as well**: 512 bytes for each word and sign, and 12 KiB more for
  each query within it. One that finds no room for that is refused in the same way, before it is
  read. An `INSERT` of a hundred thousand values fits; send more in several, or with `COPY`.
- **A short query does not take long to plan.** One in SQL has at most 1,664 columns, and joins at
  most 256 tables. One in GQL has at most 256 path patterns and `FOR` statements, at most 1,024 other
  statements, edge patterns and `LET` bindings, and at most 1,664 columns in a result. What one
  `INSERT` adds does not count. One whose queries within each other make more work than its length
  allows is refused with `54001` over PostgreSQL. `EXPLAIN` tells of a query of at most 2,048 steps.
- **A request has to keep coming.** It may stop for 60 seconds, and what comes buys time at the pace
  of 4 KiB a second. One that comes more slowly than that is given up, with `408` over HTTP. Between
  requests a Redis or PostgreSQL client may say nothing for as long as it likes.
- **What the head of an HTTP request shows to be in vain is refused without its body**: one that says
  it is too long, one to a space that is not there, and one whose signature expired.
- **[Answers that are followed](live.md) count too**, once for all who share one. An answer that
  finds no room comes as a `503`, and is tried again.
- **A client that is refused while it is still sending** may go on for up to 30 seconds, of which the
  node keeps nothing, so that it gets to read the answer.

## Writes that wait for a committee

A write to a space of consistency `bft` waits until its committee runs it. A node holds 256 MiB of
those that wait, for all the shards it is a member of.

- **Who holds much leaves as much again.** Those who write to one space hold at most as much as they
  leave to others, and so do all whom no space knows, together. What the committee decides about
  itself has a part of its own.
- **A write that finds no room is refused at once.** A client hands it to another member of the
  committee, or tries again until its own deadline.
- **A write that expired as it waited is dropped**, and takes no room in a block.

## Calls of apps

A node runs as many calls of apps at once as its processors and memory carry. The others wait for
room, and none is refused for that. So a crowd at one app makes that app slow, and not the rest.

- **Apps take turns.** However many wait at one app, a call of another comes next as soon as there is
  room.
- **So do those who ask one app, by where they come from**: an address, or an IPv6 network (`/64`).
  Those whose address the node does not know count as one: they are on the same machine, or do not
  ask over HTTP. For a proxy, [say where it is](#behind-a-proxy).
- **What counts is how long the calls took, not how many they were.** Whoever asks for much waits
  while others get as much.
- **Whoever has much under way leaves room to others.** The calls of one app take two thirds of the
  room at most, and those of them that come from one address or network three fifths.
- **What is being written has a quarter of the room to itself.** A call that writes runs there with
  its shard, and once before, like one that only reads.

A crowd that comes from many networks still fills the turns of the app it asks. For that,
[limit how often each may ask](apps.md#limit-how-often-each-may-ask), or
[pause the app](apps.md#pause-an-app).

## Handshakes between nodes

Nodes, and clients that speak Oleaph's own protocol, connect over QUIC. A node shakes hands with
1,024 of them at once, before it knows whether it trusts their keys.

- **Who has many under way leaves twice as much to others**: those from one address or network have
  a third of them at most. One more is not answered, and asks again by itself.
- **While 64 or more shake hands, each has to show first that it is at the address it says**, so
  made-up addresses take no room.
- **A handshake has 10 seconds.** One whose key the node does not trust ends there, unless the node
  takes [guests](shared-shards.md).

## Who asks too often

A node counts what those from each address or network do, and remembers who does more than this:

- **Requests: 100 a second, and 3,000 at once after a rest.** That is over HTTP and HTTPS, to S3,
  search and the console, and those of [guests](shared-shards.md).
- **Failures to prove who they are: 1 a second, and 60 at once after a rest.** A signature that is
  wrong or has expired is one, and so is a key, a token or a password that does not hold, over any
  of these or PostgreSQL, or as a node or client connects over QUIC.

`senders` in the node's console lists who did, how many times and when. On the `--metrics` page,
`oleaph_sender_acts_total` is how often anyone did either, and
`oleaph_sender_acts_beyond_pace_total` how much of that was too much.

- **It stops nobody.** It shows whom to look into, and to block in front of the node.
- **All who come through a proxy count as one,** unless the node [knows it](#behind-a-proxy). Those
  from the same machine as the node, as behind a proxy there, are in the metrics alone.
- **What it remembers is bounded.** The node counts for 16,384 senders at once, and remembers the
  last 256 who did too much, until it stops.
- Redis commands and PostgreSQL statements are not counted.

An app can say how often each may ask it, and the node then turns away whoever asks more often. See
[how often each may ask](apps.md#limit-how-often-each-may-ask). An operator can also
[pause an app](apps.md#pause-an-app), or one path of it, for a while.

## Behind a proxy

With a proxy in front, every request comes from the proxy's address. Tell the node which addresses
are proxies of yours, and it takes whom a request is from out of what they say:

```sh
oleaph run … --http 127.0.0.1:8080 --proxies 127.0.0.1,10.0.0.0/8
```

- **The proxy has to add the address it sees to `X-Forwarded-For`.** Caddy, Cloudflare and most
  others do so by themselves; nginx needs
  `proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;`.
- **What a client writes there itself is not believed.** It goes back from the last address in
  `X-Forwarded-For`, past those of proxies on the list, and takes the first that is not on it.
- **What this page says of one address then holds for that one:** its share of the memory for
  requests, how often it asks, and the
  [limits of an app](apps.md#limit-how-often-each-may-ask). An app then sees that one address in
  `x-forwarded-for`. Without `--proxies`, a server at `--http` leaves the header as it came.
- The number of connections from one address is not limited for a proxy on the list. Let the proxy
  limit how many its own clients open.
- List every proxy on the way, and only proxies: whoever is on the list can say to be anyone. For
  Cloudflare, these are [its published ranges](https://www.cloudflare.com/ips/).

This is for HTTP, HTTPS, S3, search and the console.

## Around the node

- Redis clients that come over a network should [show a password and encrypt](redis.md#say-who-may-connect)
  what they send. Do not use `--redis-anyone` where strangers reach the port.
- Keep the console on a private address.
- An attack that fills the line itself has to be stopped before it reaches the node. [Put protection
  in front of a node](front.md) shows how: a firewall, a service that takes the visitors in the
  node's place, addresses of their own for the traffic between nodes, and what to do while an attack
  goes on.
