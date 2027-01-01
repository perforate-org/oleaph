# @oleaph/signer

Signs what a web page sends to Oleaph Apps, so that an app is told which
user sends it (`db.caller()` in JavaScript, `caller()` in Rust). No server
in between can change a signed request or make one up: on a Byzantine
fault tolerant space, the shard's members check each signature
themselves.

```ts
import { SessionKey, Signer, keep, recall } from "@oleaph/signer";

// The same caller each time this browser visits.
let signer = await recall("me");
if (signer === undefined) {
  signer = Signer.of(await SessionKey.generate());
  await keep("me", signer);
}

const notes = await signer.fetch("/ledger/notes/mine");
await signer.fetch("/ledger/notes/mine", { method: "POST", body: "hello" });

const room = signer.connect("/ledger/notes/room");
room.addEventListener("message", ({ data }) => console.log(data));
room.send("hello");
```

- `signer.fetch` takes what the browser's `fetch` does. It signs the
  method, the host, the path and query, the body and every header a script
  can set. An app on a Byzantine fault tolerant space sees no others.
- A signed request is taken for two and a half minutes, and one that
  writes is run once. It gets an `idempotency-key` header, unless it has
  one, so that two requests alike are not taken for one.
- A signed request does not follow redirects: its signature is of one URL.
- `signer.connect` opens a WebSocket (the subprotocol `oleaph.signed`),
  signs each message as it is sent, and sends them in order. It opens
  before the app accepts it; one the app refuses closes with `1008`.
- `forget("me")` signs out. `signer.principal` is whom the app is told of.
- The page has to be in a secure context: `https`, or `localhost`.

The page and the app share an origin. A node answers no cross-origin
preflight, which signed requests to another origin need.

At a domain of the app's own, a request is signed for the app's origin,
`<app>.<space>.<base>`, as the shard's members know the app by no other
host. The signer asks the node for that host once a page, at
`/.well-known/oleaph-host`.

## Passkeys

A key made in one browser is one caller, lost with the browser's data. A
passkey is the same caller on each device it is synced to, and signs in a
session key for a while:

```ts
import { Passkey } from "@oleaph/signer";

const passkey = await Passkey.create({ site: "Notes", user: "ann" });
const signer = await passkey.signIn(); // for a day
```

A browser tells a passkey's public key only as it is made. Keep
`passkey.id` and `passkey.key` where the user's other devices find them,
such as in the app, and make `new Passkey(id, key)` of them there. Neither
is secret.

Where the user is not known yet, `Passkey.choose(keyOf)` lets them pick any
passkey of theirs for the site, and asks `keyOf` for the key of the one picked.
`encodeKey` and `decodeKey` turn a key into the bytes that an app keeps, and
back.

A node takes only keys that stand against a quantum computer, unless it is
run with `--http-callers classical`, and few authenticators have such keys
yet: `create` then fails. On a node run so, pass
`algorithms: ["ecdsa-p256"]`, which every authenticator signs with.

## An app that signs people in

An app may give its word that a key of the page speaks for someone, which the
spaces whose setting `sign-ins` names that app take:

```ts
import { SessionKey, encodedKey, signOut, signedIn } from "@oleaph/signer";

const key = await SessionKey.generate();
// Hand `encodedKey(key)` to the app that signs people in, which answers:
const signer = signedIn(key, { issuer: "7/id", audience: "9", person, until });

await signer.fetch("/orders");
await signOut(signer); // the space takes the key no more
```

Make a new key for each word. A key that has two speaks for both at once, and
signing out ends one of them.

## Vouchers

A page puts or reads an app's objects in Oleaph Storage without the app
carrying them, by a voucher the app records:

```ts
import { newVoucher } from "@oleaph/signer";

const { id, secret } = newVoucher();
// Ask the app to record `id`, then:
await signer.fetch(`/_objects/pictures/${key}?voucher=${secret}`, { method: "PUT", body: file });
```

`@oleaph/app`'s `db.bucket` records one (`vouch`), for the page's principal
alone or for whoever knows the secret.

## Accounts

Do not key a user's data by the principal that signs. Number the accounts,
and keep which account each principal belongs to:

| Map | Key | Value |
| --- | --- | --- |
| `accounts` | principal | the account's number |
| `notes` | the account's number, the note's | the note |

A user then has several ways to sign in, a passkey beside a browser's own
key, say, and keeps the data when one is lost or replaced. To add a way, the
app gives the account, as it is signed in, a secret that is used once and soon
ends; the user signs in the new way and hands it in. Take no principal's word
that it belongs to an account without one.

## Keys

A session key is of ML-DSA-65. Where the browser makes such keys itself
(`key.secret.held` is `"browser"`), a script on the page can sign with
the key but never read it. Elsewhere `@noble/post-quantum` signs on the
page (`"page"`), and any script that runs there can read the key, so a
script injected into the page can take it away. Have users of such
browsers sign in with a passkey, for a short while.

## Tests

`npm test` checks what is signed against `../tests/signed.json`, which the
Rust signer's tests read too. `npm run test:browser` signs in Chromium
(`npx playwright-core install chromium`) what a node
(`cargo build -p oleaph-node`) checks.
