# Oleaph ID

Oleaph ID signs people in for the [apps](apps.md) of your spaces, with a passkey and without a
password. It is an app itself: you run it in a space of your own, and it keeps its accounts there.

The apps of a space know each person by a number of that space's own. No two spaces can tell by
their numbers that they share a visitor.

## Run it

It needs an origin of its own, as passkeys belong to the host of the page that makes them. Decide on
that host before anybody makes an account: a passkey does not follow it to another one.

```sh
apps/id/build.sh   # needs Node 22 and the wasm32-wasip2 target
oleaph run --id 1 --dir data --listen 127.0.0.1:7100 --found \
  --http 127.0.0.1:8080 --http-apps http://localhost:8080
```

Then, at its console:

```text
space accounts cft
install accounts id apps/id/app/target/oleaph-id.wasm
```

Its page is now at `http://id.accounts.localhost:8080`. Outside your own machine it has to be
[HTTPS](https.md), and it signs nobody in to a page that is not.

Most passkeys still sign with P-256, which a quantum computer could break. Oleaph ID asks for an
ML-DSA one first, and takes the others where its nodes run with `--http-callers classical`.

## Let it sign people in to a space

The space says that it takes the word of the app, by the name that the app's origin tells:

```sh
curl http://id.accounts.localhost:8080/.well-known/oleaph-place   # 1/id
oleaph --connect 127.0.0.1:7100 --execute 'sign-ins shop 1/id'
```

Its pages open the window with [`@oleaph/id`](../apps/id/js/README.md), and send requests as
whoever signed in. The app then sees a [caller](apps.md#who-calls). The window can have the colour and
the logo of your service, and always shows the domain that people sign in to.

Somebody who comes from another domain of the same space is asked whether to go on as the same
person or as a new one, so a space does not connect its domains without them. A domain within the
other is not asked about.

## What people do on its page

| To | They |
| --- | --- |
| see where they are signed in, and sign out | find it under the browser or passkey that they used |
| add a passkey or another device | use a passkey, and open the link on the other device within ten minutes |
| prepare for the loss of every device | create a recovery code, and write it down |
| come back with the code | add a passkey, and choose which of the others stay |

- The browser remembers the account, so that signing in takes one press. It cannot change the
  account: that takes a passkey.
- A sign-in lasts a day. Signing out on the page of Oleaph ID reaches the nodes of the space within
  seconds.
- Whoever recovers an account signs out everywhere, and what they do not keep is removed.
- The last passkey cannot be removed.

## What it does not do yet

- Sign in with Google, or by e-mail.
- Renew a sign-in without a press when its day ends.
- Show itself on a page of yours, without a window.
