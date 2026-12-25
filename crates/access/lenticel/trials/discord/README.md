# Trial of `oleaph daemon` at Discord

Starts three nodes and three `oleaph daemon` on this machine, all for one bot that keeps its data in
Redis. At random moments it kills the daemon that runs the bot, together with the node that leads the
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
| --- | --- | --- |
| `COUNT` | messages sent | `30` |
| `PACE` | milliseconds between two messages (Discord takes 30 a minute from a channel's webhooks) | `2100` |
| `LIFE` | how long a daemon runs the bot before the next blow, in milliseconds | `4000-10000` |
| `MODE` | `kill` (daemon and node), `stop` (SIGTERM to the daemon), `pause` (SIGSTOP until replaced), or, on separate machines, `cut` (from the network) or `crash` (reset of the machine) | `kill` |
| `CUT` | what `cut` keeps the machine from: `cluster` (the other machines), `discord` or `all` | `cluster` |
| `HOLD` | how long `cut` lasts, in milliseconds | `12000` |
| `RUNTIME` | what runs the bot on this machine, such as `bun` | Node.js |
| `PORT` | the nodes listen on the three ports after it, or on it on separate machines | `7100` |
| `HOSTS` | the addresses of three machines, separated by commas | none: all on this machine |
| `SSH_KEY` | the key for them | what `ssh` picks |

`DISCORD_API` and `DISCORD_GATEWAY` point it at a simulated Discord, such as
[Lenticel's](https://github.com/wiyota/lenticel/blob/main/trials/discord/discord.mjs). The logs and the data stay in a
temporary directory, whose path is printed.

## On separate machines

With `HOSTS`, each node and its daemon run on a Linux machine of their own (Ubuntu 24.04, x86-64),
reached as root over SSH from the one that runs `trial.mjs`. `machines.sh` puts Node.js, the bot and
a Linux build of `oleaph` there. Use machines that serve nothing else: the trial kills every
`oleaph` it finds, `cut` drops their traffic other than SSH, and `crash` resets them through
`/proc/sysrq-trigger`. The token is kept in their memory only and removed at the end.

```sh
export HOSTS=192.0.2.1,192.0.2.2,192.0.2.3
OLEAPH=/path/to/oleaph ./machines.sh
MODE=crash LIFE=8000-15000 node trial.mjs
```

## Results

At the real Discord on 2026-12-24: three nodes and three daemons on one Mac, debug build, one run each.

| `MODE` | Handled once | Bot's own counts | Strikes | Takeover, median (range) |
| --- | --- | --- | --- | --- |
| `kill` | 40 of 40 | all 40 | 13 | 6.1 s (4.4–6.5) |
| `stop` | 30 of 30 | all 30 | 9 | 1.4 s (0.4–1.5) |
| `pause` | 30 of 30 | all 30 | 6 | 6.0 s (5.0–6.7) |

Takeover is from the strike until the bot of the next daemon is ready.

The same bot in Bun 1.5 at a simulated Discord on 2026-12-25, on one Linux machine:

| Redis client of the bot | `MODE` | Handled once | Bot's own counts | Strikes | Takeover, median (range) |
| --- | --- | --- | --- | --- | --- |
| ioredis | `kill` | 40 of 40 | all 40 | 4 | 5.9 s (5.4–6.1) |
| Bun's own | `kill` | 40 of 40 | all 40 | 5 | 5.9 s (5.2–6.1) |

A network that splits was tried at a simulated Discord on the same day: three network namespaces of
one Linux machine, each with a node and a daemon, and `iptables` that dropped every packet of the
machine that ran the bot for 12 s. The daemon there goes on running, which a killed one does not.

| Cut off from | Handled once | Bot's own counts | Cuts | Takeover, median (range) |
| --- | --- | --- | --- | --- |
| the other nodes | 210 of 210 | all right | 9 | 5.9 s (4.6–6.5) |
| the other nodes and Discord | 140 of 140 | all right | 6 | 5.9 s (5.4–6.5) |
| Discord | 60 of 60 | all right | 3 | none yet, see below |

In 8 of the 15 cuts from the other nodes the machine also led the shard.

Since then a daemon offers its lease when its machine no longer reaches Discord, and only a daemon whose
machine does takes it. With cuts of 20 s from Discord only:

| Cut off from Discord | Handled once | Bot's own counts | Cuts | Takeover, range |
| --- | --- | --- | --- | --- |
| the machine that ran the bot | 80 of 80 | all right | 3 | 11.6–12.0 s |
| all three machines | 80 of 80 | all right | 3 | none, the bot stayed |

Then on separate machines at the real Discord, still on that day: three virtual machines of Hetzner
(CPX22, one data center, 0.6–1.4 ms between them), release build, one run each.

| Blow | Handled once | Bot's own counts | Strikes | Takeover, median (range) |
| --- | --- | --- | --- | --- |
| `kill` | 40 of 40 | all right | 11 | 6.2 s (5.7–8.1) |
| `stop` | 30 of 30 | all right | 9 | 1.6 s (1.1–2.4) |
| `pause` | 30 of 30 | all right | 5 | 6.9 s (5.9–7.4) |
| `crash` | 80 of 80 | all right | 8 | 6.8 s (4.8–7.4) |
| `cut` from the other machines | 50 of 50 | all right | 6 | 6.5 s (5.8–7.2) |
| `cut` from all | 50 of 50 | all right | 6 | 6.0 s (4.6–6.9) |
| `cut` from Discord, for 20 s | 60 of 60 | all right | 6 | 13.6 s (9.2–14.0) |

In 21 of the 51 strikes the machine also led the shard. Not covered: machines far from each other, and
a loss of power, which can take what the disk has not kept.
