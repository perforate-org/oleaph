# Oleaph Daemons

`oleaph daemon` runs a program that stays up, such as a Discord bot, and keeps its state in a `cft`
space. The program needs no changes. Start the same daemon, by the same name, on every machine
that may run it: one of them runs the program and the others wait. When that machine dies, another
continues from the same point within seconds.

```sh
$K daemon support-bot --dir client --peer $P1 --discord-token token.txt -- node bot.js
$K daemon support-app --dir client --peer $P1 --slack-tokens tokens.txt -- bun app.ts
$K daemon telegram-bot --dir client --peer $P1 --telegram-token token.txt -- python3 bot.py
$K daemon twitch-bot --dir client --peer $P1 --twitch-credentials credentials.txt -- node bot.js
```

`$K` and `$P1` are those of [Running a cluster](cluster.md). The nodes must allow the key in
`--dir` with `--client`. The program never sees the real tokens.
`--discord`, `--slack`, `--telegram` and `--twitch` name another server of the service, such as a
simulated one for tests.

Programs run in Node.js, Python, or Bun 1.5 and later. Executables that `bun build --compile` made
and programs that call `Bun.fetch` or `Bun.connect` do not work; plain `fetch` does.

## What each service needs

Every message is handled to the end, even if the machine dies half way. Whether an answer can
arrive twice depends on the service.

| Service | Works with | The file | If the machine dies while it answers |
| --- | --- | --- | --- |
| Discord | bots on the gateway | the bot's token | the answer is posted once |
| Slack | apps in Socket Mode | the `xapp-` token, then the `xoxb-` token, a line each | that one answer may be posted twice |
| Telegram | bots that poll with `getUpdates`, as libraries do by default | the bot's token | that one answer may be posted twice |
| Twitch | bots that take EventSub over WebSocket, such as Twurple and TwitchIO | the client id, the client secret and the bot user's refresh token, a line each | see below |

- Slack and Telegram have no public way to recognise a message that was sent before, hence the
  possible second one.
- Give a Telegram program a placeholder token with the real number in front, such as
  `123456:placeholder`.
- Twitch sends each event once. The waiting machines listen too, and hand over what the running one
  missed, so start two or three of them. Twitch allows three connections for each user.

## The program's own data

With `--redis 127.0.0.1:0` the program's data lives in the space as well. The program connects
to the Redis server that the environment variable `REDIS_URL` names, with a
password in it that is made anew each time. What it writes while it
handles one message is stored once, when it is done, so a counter does not count twice after a
crash. `oleaph redis` shows the data under names such as `{support-bot}:kv:<key>`.

## Calling an app

A program can call the [apps](apps.md) of its space with a plain HTTP request, as it would call
any web service. Name each app it may call with `--app`:

```sh
$K daemon support-bot --dir client --peer $P1 --app shop --discord-token token.txt -- node bot.js
```

```js
const order = await fetch("http://shop.oleaph.internal/orders", { method: "POST", body });
```

The address is `http://`, the app's name, then `.oleaph.internal`. The request never leaves the
runner and its cluster, and needs no token or port. The app sees which daemon called: `db.caller()`
is `{ kind: "daemon", daemon: "support-bot" }`, and a program cannot claim another name.

**A call runs once.** When the machine dies in the middle of a message, another machine handles that
message again and the program makes the same call again. The app does not run it a second time: the
program gets the first reply. The app needs no idempotency key for this.

- This holds for calls that the program makes while it handles a message. One that it makes while it
  starts, or from a timer, may run twice when the machine dies.
- It also needs the program to make the same calls again. A call whose path, query or body differs
  the second time, for example because it holds the current time, is another call and runs too.
- A call that only reads is not kept, and reads again.
- The replies of the calls that write may take 16 MiB for one message. The call that would go beyond
  answers `507`, and writes nothing.
- A call waits up to a minute for a shard that has no leader, and then answers as an app does over
  HTTP.
- The app can [await an answer](apps.md#await-the-answer) of another server here too. The machine
  that runs the daemon sends the request then, not a node. For an app of a `bft` space its committee
  does.
- WebSockets cannot be opened this way yet.

### Apps of a `bft` space

A program can also call the apps of a [`bft`](bft.md) space. The daemon itself stays in a `cft`
space, and the `bft` space has to let it in, since its nodes believe nobody about who calls.

1. Name the app and its space, `--app <app>.<space>`, and give the charter of the space with
   `--charter`, beside `--peer`. The daemon prints the principal it signs as when it starts. Every
   machine that runs the daemon signs as the same one:

   ```sh
   $K daemon support-bot --dir client --peer $P1 --charter market.charter --app shop.market \
     --discord-token token.txt -- node bot.js
   # support-bot signs as <principal>
   ```

2. A controller of the space lets that principal in under the daemon's name:

   ```sh
   $K apps --dir controller --charter market.charter --space market \
     daemons support-bot=<principal>
   ```

3. The program calls `http://shop.market.oleaph.internal/orders`.

Calls run once here too, and the app sees the daemon by its name. Until the daemon is let in, the
app's space refuses its calls.

- `daemons` replaces the whole list, of 64 at most. `daemons none` empties it.
- A name is one daemon's. When daemons of two spaces have the same name, give one of them another.
- Whoever can read the daemon's space can sign as the daemon.
- Apps of another `cft` space cannot be called yet.

## Taking requests from apps

An app can ask something of a program too, for example to send a mail or to draw a picture that takes
too long for a call. Start the daemon with `--serve`, and let the program listen for HTTP on the port
in the environment variable `PORT`. A program that only does this needs no chat service:

```sh
$K daemon mailer --dir client --peer $P1 --serve -- node mailer.js
```

```js
http.createServer(async (request, response) => {
  // Do what the app asked, then answer.
  response.end("sent");
}).listen(process.env.PORT);
```

The app asks with [`db.callDaemon`](apps.md#ask-a-daemon). With a token option beside `--serve`, the
program handles chat messages and requests one after the other.

**Each request is handled to the end, once.** If the machine dies half way, another one hands the same
request to the program again. What the program stored with `--redis` and the calls it made to apps are
not repeated, and the app gets one answer.

- A request may still repeat what the program does elsewhere, such as posting to another web service.
- Requests come one at a time, those of one shard in the order the app sent them.
- A program that ends or fails on the same request several times loses it, and the app is told
  that the daemon gave up. Any response of the program, also a `500`, is an answer.
- Only the runner should connect to this port: whatever reaches it counts as part of the open request.

### Requests from a `bft` space

The apps of a [`bft`](bft.md) space can ask the program too. Name the space with
`--serve-space <space>`, give its charter, and have the space
[let the daemon in](#apps-of-a-bft-space) by its principal:

```sh
$K daemon mailer --dir client --peer $P1 --charter market.charter --serve-space market \
  -- node mailer.js
```

The program sees no difference, and the same promises hold. The option may be given for several
spaces, and the program then also gets the requests of its own space. No single node of the `bft`
space is believed: a request counts only with its committee's proof.

`SIGTERM` or Ctrl-C records the answers that are being sent and hands over to the next machine at
once. How it works, and its limits, are described in
[Lenticel](https://github.com/wiyota/lenticel).
