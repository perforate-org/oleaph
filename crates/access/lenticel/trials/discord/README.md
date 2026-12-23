# Trial of `oleaph worker` at Discord

Starts three nodes and three `oleaph worker` on this machine, all for one bot that keeps its data in
Redis. At random moments it kills the worker that runs the bot, together with the node that leads the
shard, and then counts: each message has to get one answer, one edit of it and one reaction, and each
of the bot's own counts has to equal the number of messages.

The bot has to be in one server that is used for nothing else, with the Message Content Intent and the
permissions to see, write and react in channels, to attach files, and to manage channels and webhooks.
The trial makes a channel, writes to it through a webhook, and deletes it at the end.

```sh
cargo build -p oleaph-node
cd crates/access/lenticel/trials/discord
npm ci
DISCORD_TOKEN_FILE=~/.config/lenticel/discord-token node trial.mjs
```

| Variable | Meaning | Default |
|---|---|---|
| `COUNT` | messages sent | `30` |
| `PACE` | milliseconds between two messages (Discord takes 30 a minute from a channel's webhooks) | `2100` |
| `LIFE` | how long a worker runs the bot before the next blow, in milliseconds | `4000-10000` |
| `MODE` | `kill` (worker and node), `stop` (SIGTERM to the worker) or `pause` (SIGSTOP until replaced) | `kill` |
| `PORT` | the nodes listen on the three ports after it | `7100` |

`DISCORD_API` and `DISCORD_GATEWAY` point it at a simulated Discord. The logs and the data stay in a
temporary directory, whose path is printed.
