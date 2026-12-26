# @oleaph/signer

Signs what a web page sends to Oleaph Apps, so that an app is told which
user sends it (`db.caller()` in JavaScript, `caller()` in Rust). No server
in between can change a signed request or make one up: on a Byzantine
fault tolerant namespace, the shard's members check each signature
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
  can set. An app on a Byzantine fault tolerant namespace sees no others.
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
`<app>.<namespace>.<base>`, as the shard's members know the app by no other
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

A node takes only keys that stand against a quantum computer, unless it is
run with `--http-callers classical`, and few authenticators have such keys
yet: `create` then fails. On a node run so, pass
`algorithms: ["ecdsa-p256"]`, which every authenticator signs with.

## Internet Identity

A user who has an [Internet Identity](https://id.ai) signs in with it, and
the app keeps no passkeys:

```ts
import { InternetIdentity } from "@oleaph/signer";

const identity = new InternetIdentity();
button.addEventListener("click", async () => {
  const signer = await identity.signIn(); // for a day, at most thirty
});
```

- It opens a window, which a browser allows only from a click: await
  nothing before `signIn`. It throws an `AbortError` if the user closes the
  window or refuses.
- The node has to trust the Internet Computer. Run it with
  `--http-callers classical --http-ic-root-key mainnet`; the charter of a
  Byzantine fault tolerant namespace has the lines `callers classical` and
  `ic-root-key mainnet`. A quantum computer could forge what the Internet
  Computer signs, though not what the page's session key does.
- Only signing in needs the Internet Computer to be up. A node checks what
  it signed by the root key alone.

Internet Identity knows a user by another principal at each origin, so
**an app that moves to another domain sees each of its users as someone
new**. Settle the domain before the first user signs in. Or have
`derivationOrigin` name the origin of a canister of yours on the Internet
Computer from the first day on: it has to list the app's origins, at most a
hundred, at `/.well-known/ii-alternative-origins`, and the app can then move
between them. An app on Oleaph alone cannot serve that file itself, as
Internet Identity takes it only from a canister.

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

A user then has several ways to sign in, a passkey beside Internet
Identity, say, and keeps the data when one is lost or replaced. To add a
way, the app gives the account, as it is signed in, a secret that is used
once and soon ends; the user signs in the new way and hands it in. Take no
principal's word that it belongs to an account without one.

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
