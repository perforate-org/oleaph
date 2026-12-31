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

What clients send is in memory until it is answered. HTTP, HTTPS, search, console and Redis clients
share 512 MiB for that; change it with `--unanswered <MiB>`.

- **Who holds much leaves as much again.** Those from one address or network hold at most half of
  what is left: one alone gets a third of it all, and the next a third of the rest. Those from the
  same machine as the node, as behind a proxy, together hold at most half of it all.
- **A request that finds no room is refused**, with `503` over HTTP and `OOM` over Redis, and the
  client may try again.
- **A request has to keep coming.** It may stop for 60 seconds, and what comes buys time at the pace
  of 4 KiB a second. One that comes more slowly than that is given up, with `408` over HTTP.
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

- Do not open the Redis port to the internet: it has no passwords and no encryption. Clients that
  come over a network should reach it by a private one.
- Keep the console on a private address.
- An attack that fills the line itself has to be stopped before it reaches the node. Put a service
  that absorbs such attacks in front of public web ports, and give the traffic between nodes an
  address of its own that is not published.
