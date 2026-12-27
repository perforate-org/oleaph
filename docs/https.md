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

## Behind a proxy

With Caddy, Cloudflare or another proxy in front, use `--http` alone, and have the proxy speak HTTPS.
Apps then see what the proxy says of the client, so nobody else should reach that port.
