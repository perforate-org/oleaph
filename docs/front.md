# Put protection in front of a node

A node [bounds what each client takes of it](protection.md), but an attack that fills its line, or
that comes from very many addresses, has to be stopped before it reaches the node. This page shows
what to set up for that, from what costs least on.

## Who reaches which port

Most of what a node listens on is not for the public. Decide that first, and give the node only the
ports that it needs:

| Port | Who has to reach it |
| --- | --- |
| `--listen` (UDP) | the other nodes, and clients that speak Oleaph's own protocol |
| `--https`, and `--http` that sends on to it | the public, or your proxy alone |
| `--s3`, `--postgres` | the programs that use them, best over a private network |
| `--redis` | programs of yours, with [a password and TLS](redis.md#say-who-may-connect) |
| `--console`, `--metrics` | whoever runs the node, over a private network |

To have only the node's own machine reach a port, listen at `127.0.0.1`.

## A firewall on the machine

These rules for nftables, which Linux comes with, let in what the table above says, and slow down
whoever opens new connections too fast: each address may open 50 a second to the web ports, and 200
at once after a rest. Put your own addresses in `nodes` and `admins` before you load them, or you
lock yourself out of the machine:

```text
table inet oleaph
delete table inet oleaph

table inet oleaph {
    # The other nodes, and clients that speak Oleaph's own protocol.
    set nodes {
        type ipv4_addr
        flags interval
        elements = { 203.0.113.2, 203.0.113.3 }
    }
    # From where the machine is run.
    set admins {
        type ipv4_addr
        flags interval
        elements = { 198.51.100.0/24 }
    }
    set blocked {
        type ipv4_addr
        flags timeout
    }
    set blocked6 {
        type ipv6_addr
        flags timeout
    }
    set pace {
        type ipv4_addr
        size 65536
        flags dynamic, timeout
        timeout 1m
    }
    set pace6 {
        type ipv6_addr
        size 65536
        flags dynamic, timeout
        timeout 1m
    }

    chain early {
        type filter hook prerouting priority raw; policy accept;
        ip saddr @blocked drop
        ip6 saddr and ffff:ffff:ffff:ffff:: @blocked6 drop
    }

    chain input {
        type filter hook input priority filter; policy drop;
        iif "lo" accept
        ct state established,related accept
        ct state invalid drop
        meta l4proto { icmp, ipv6-icmp } accept
        ip saddr @admins tcp dport 22 accept
        ip saddr @nodes udp dport 7001 accept
        tcp dport { 80, 443 } ct state new jump web
    }

    chain web {
        update @pace { ip saddr limit rate over 50/second burst 200 packets } drop
        update @pace6 { ip6 saddr and ffff:ffff:ffff:ffff:: limit rate over 50/second burst 200 packets } drop
        accept
    }
}
```

```sh
nft -c -f oleaph.nft    # only checks it
nft -f oleaph.nft       # sets it, in place of what it set before
```

- **All who come through one NAT count as one address,** such as an office or a mobile network.
  Raise the pace if yours are turned away.
- **Other ports** need a line of their own in `input`. For programs on a private network that is
  `ip saddr 10.0.0.0/8 tcp dport { 5432, 6379 } accept`.
- **A node that joins** has to be in the `nodes` of all the others.
- To have the rules after a restart of the machine, include the file in `/etc/nftables.conf`.
- Many hosting companies offer a firewall outside the machine too. Set the same ports there: what
  it drops takes nothing of the machine.

**Keep the kernel up to date, and do not rely on these rules alone.** Linux kernels before the end
of 2026 let crafted IPv6 fragments past a firewall's rules about ports
([CVE-2026-157642](https://security-tracker.debian.org/tracker/CVE-2026-157642)). It is fixed in
Linux 6.6.166, 6.12.123, 6.18.69, 7.3.10 and 7.4. Distributions bring the fix to kernels with other
numbers, so look for the CVE in the notices of yours. We have not tested whether the rules above can
be passed this way: take it that they can. On any kernel, have `--redis`, `--postgres`, `--s3`,
`--console` and `--metrics` listen at `127.0.0.1` or at an address of a private network, never at a
public one.

## An attack that fills the line

No rule on the machine helps against this, since the packets have come over the line already. Two
others can stop it.

**The company that hosts the machine.** Some filter large attacks for all their customers by
themselves, and some only if you pay for it. Ask which before you choose one, and whether that is
so for UDP: the nodes speak QUIC to one another.

**A service that takes the visitors in your place**, such as Cloudflare. It answers under your
domain, and only what it lets through reaches the node. This is for the web ports; for other
protocols such services mostly want a larger plan. Two things make it hold:

1. **Nobody else reaches the node's web port.** Otherwise an attacker who learns the machine's
   address goes around the service. The simplest way is a tunnel, a program beside the node that
   connects to the service from inside, so that no web port is open at all. With Cloudflare's,
   `cloudflared`:

   ```yaml
   # config.yml of cloudflared
   tunnel: <id>
   credentials-file: /etc/cloudflared/<id>.json
   ingress:
     - hostname: app.example.com
       service: http://127.0.0.1:8080
     - service: http_status:404
   ```

   ```sh
   oleaph run … --http 127.0.0.1:8080 --proxies 127.0.0.1
   ```

   Take the lines for ports 80 and 443 out of the firewall then. Without a tunnel, let only [the
   addresses of the service](https://www.cloudflare.com/ips/) reach the web port, and without the
   pace above, since each of them brings many visitors. Others who use the same service come from
   these addresses too, so have it [show a certificate to the
   node](https://developers.cloudflare.com/ssl/origin-configuration/authenticated-origin-pull/) as
   well, through a proxy of yours that asks for one.
2. **The address is not known.** What was once in the DNS stays in public archives. Change the
   address of the machine once the service is in front, and have no other name lead to it, nor mail
   leave from it.

The node has to know [that it is behind a proxy](protection.md#behind-a-proxy), as with `--proxies`
above. Otherwise all visitors count as one.

Such a service has [limits of its
own](https://developers.cloudflare.com/fundamentals/reference/connection-limits/): it gives up on
an answer that takes too long, and refuses a body that is too large. Send large files over S3 in
parts. What it can read, it could also change: it ends the encryption of the visitors. To have
clients check the answers of a `bft` space themselves, see [Byzantine fault tolerant
spaces](bft.md).

## Between the nodes

- **Give the nodes addresses of their own** for `--listen`, which no website of yours leads to, or
  a private network between them. An attack on the website then leaves the shards at work.
- **In a `bft` space, each operator does this for their own node.** The space goes on while more
  than two thirds of its members answer, so an attacker has to cut off a third of them at once.
  Members with different hosting companies, in different places, make that hard; members in one
  data center can fall together.
- The addresses of the members are in the space's charter, and others may read it. So count on the
  firewall, not on the addresses being secret.

## While an attack goes on

1. Look at who it is: `senders` in the [console](protection.md#who-asks-too-often) lists who asks
   too often, and the metrics page has how much.
2. If they are few, block them. The rule ends by itself:

   ```sh
   nft add element inet oleaph blocked '{ 198.51.100.7 timeout 1h }'
   nft add element inet oleaph blocked6 '{ 2001:db8:1:2:: timeout 1h }'   # all of this /64
   ```

   Behind a proxy or a tunnel, block them there: the machine sees the proxy's address alone.
3. If they are many but all ask for one thing, [pause it](apps.md#pause-an-app):
   `pause games shop POST /login for 30m`. The rest of the app goes on.
4. If it goes on, have the app [say how often each may ask](apps.md#limit-how-often-each-may-ask),
   or turn on the checks for visitors that the service in front has.
