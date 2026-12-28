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
to the Redis server that the environment variable `REDIS_URL` names. What it writes while it
handles one message is stored once, when it is done, so a counter does not count twice after a
crash. `oleaph redis` shows the data under names such as `{support-bot}:kv:<key>`.

`SIGTERM` or Ctrl-C records the answers that are being sent and hands over to the next machine at
once. How it works, and its limits, are described in
[Lenticel](https://github.com/wiyota/lenticel).
