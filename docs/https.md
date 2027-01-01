# HTTPS

A node can take browsers over HTTPS itself, with no proxy in front of it. It speaks HTTP/2 and
HTTP/1.1.

```sh
oleaph run --id 1 --dir node1 --listen 0.0.0.0:7001 \
  --https '[::]:443' --https-cert cert.pem --https-key key.pem --http '[::]:80' \
  --http-apps https://apps.example
```

- The certificate, followed by those that vouch for it, and its key are files in PEM. The node looks
  at them every 10 seconds, so replacing them needs no restart.
- `--http` beside `--https` answers nothing itself: it sends everyone to the HTTPS origin (308).
- An app sees who asks in `x-forwarded-for` and `x-forwarded-proto`, as the node saw them. What a
  client writes there itself is dropped.

## Certificates from an authority

Instead of bringing files, a node can have its certificates made by an authority such as Let's
Encrypt (ACME):

```sh
oleaph run --id 1 --dir node1 --listen 0.0.0.0:7001 \
  --https '[::]:443' --http '[::]:80' --http-apps https://apps.example --https-acme letsencrypt
```

- The names must lead to the node, on port 443. Nothing else is needed: no change of DNS records, and
  no other port.
- Each name gets a certificate of its own, when its first client comes: the base domain, the origins
  of the apps that are installed and of the versions kept beside them, and the apps' own domains.
  Nobody can have one made for a name that the node does not serve.
- Let's Encrypt makes at most 50 new certificates a week for a domain and all those below it. To try
  more versions than that, bring a wildcard certificate, `*.<space>.apps.example`, in a file.
- A certificate is renewed when the authority says, or once a third of its time is left.
- Certificates and keys are kept in `certificates` in the node's directory. A name then has to lead
  to that one node. Where it leads to several, [have them share](#nodes-that-share-certificates).
- After the authority refuses, the node asks it again in 5 minutes, and then after ever longer, up to
  an hour.
- `letsencrypt-staging` is for trying it out. Any other authority goes by the `https://` address of
  its ACME directory, and by `--https-acme-root <pem>` if browsers do not know who vouches for it.
- With `--https-cert` as well, only names that the certificate in the file does not cover get one.

## Nodes that share certificates

Where a name leads to several nodes of one cluster, they keep their certificates in a space that
all of them reach, sealed by a key that only they hold. Make the key once, and copy the file to each
node:

```sh
oleaph seal certificates.seal
```

Make a space for them, in the console of one node:

```text
space edge cft
```

Then start every node with these options beside the others:

```sh
--https-acme letsencrypt --https-acme-in edge --https-acme-seal certificates.seal
```

- One node has a certificate made, and all of them show it. The authority may come to any of them.
- Whoever reads the space learns the names, but not the keys. Do not lose the file, or give it to
  anyone: without it nothing there can be read, and new certificates have to be made.
- To change the key, run `oleaph seal certificates.seal` again, which adds one at the end, and give
  the file to every node, and start each again. Then move the new key to the top of the file, and do
  the same. The nodes seal what is there by the first key as they read it, within about an hour.
  After that, remove the old one.
- The space has to be crash fault tolerant (`cft`), of nodes that one operator runs. Operators who
  do not trust each other each have certificates of their own.

## Programs

A node that serves HTTP also answers the programs that hold a key which it was given by `--client`,
as [other clients](cluster.md#clients) do. They join `https://<node>/<space>` by
[`@oleaph/client/http`](../crates/access/napi/README.md#where-only-http-goes). That is for programs
which cannot open a connection of Oleaph's own, such as those on Cloudflare Workers.

- Such a program may read and write everything in the `cft` spaces of the cluster. In a
  [`bft` space](bft.md#over-https) it may do what the charter lets it.
- Its key is not sent. What it signs is good for the host in its URL alone, so a proxy in front has
  to pass on the `host` that it is asked for.
- Give no `--client`, and the node answers none.
- Every origin answers them, those of apps, `--http-apps`, included. What they ask goes to paths that
  begin with `/_db/`, which are the server's own, as [`/_live`](live.md#without-the-package) is.

[Web pages](queries.md#in-a-web-page) ask there too, for whoever looks at them: of the spaces that
`--http-gql` names, and as `GRANT` lets them. They need no `--client`.

## Compression

A node sends text, JSON, scripts and the like of 1 KiB or more compressed, in Zstandard or Brotli,
to clients that take that. It does so with `--http` as well.

- An answer with `cache-control: no-transform`, or with a `content-encoding` of its own, goes as the
  app made it.
- An answer goes uncompressed to a request with a cookie or an `authorization` header that another
  site has the browser make. Otherwise that site could learn secrets in the answer from its length
  (the BREACH attack). Requests that the page's own origin makes, and pages that the user opens
  themselves, are compressed.

## Behind a proxy

With Caddy, Cloudflare or another proxy in front, use `--http` alone, and have the proxy speak HTTPS.
Name the proxy with `--proxies <address>`, so that the node and its apps know
[whom a request is from](protection.md#behind-a-proxy). Without it, apps see all that the request says
of that, so nobody but the proxy should reach the port.
