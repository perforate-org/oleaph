// Runs bot.mjs with `oleaph daemon` at Discord, strikes the daemon that runs it at random moments,
// and counts the answers and the bot's own data. See README.md.
import { mkdtempSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import Redis from 'ioredis';
import { TOKEN_FILE, call, makeChannel, token } from './api.mjs';
import { Local, Remote } from './machines.mjs';

const { env } = process;
const COUNT = Number(env.COUNT ?? 30);
const PACE = Number(env.PACE ?? 2100);
const [SHORTEST, LONGEST] = (env.LIFE ?? '4000-10000').split('-').map(Number);
const MODE = env.MODE ?? 'kill';
const PORT = Number(env.PORT ?? 7100);
/** How long to wait for the last answers. */
const TAIL = Number(env.TAIL ?? 60_000);
const NAME = 'trial';
const NODES = [1, 2, 3];
const HOSTS = env.HOSTS?.split(',');
/** What a cut keeps the machine from (`CUT`), and for how long. */
const CUT = env.CUT ?? 'cluster';
const HOLD = Number(env.HOLD ?? 12_000);

if (['cut', 'crash'].includes(MODE) && !HOSTS) throw new Error(`MODE=${MODE} needs HOSTS`);

const out = mkdtempSync(join(tmpdir(), 'oleaph-trial-'));
console.log(`logs: ${out}`);

/** The machine of each node and its daemon. */
const machines = Object.fromEntries(NODES.map((id) => [id, HOSTS
  ? new Remote(HOSTS[id - 1], HOSTS, PORT, out, token)
  : new Local(out, `127.0.0.1:${PORT + id}`, TOKEN_FILE)]));
await Promise.all(NODES.map((id) => machines[id].prepare()));
const stopAll = () => Object.values(machines).forEach((machine) => machine.stop());

const nodeKeys = Object.fromEntries(NODES.map((id) => [id, machines[id].key(`node${id}`)]));
const clients = [
  ...NODES.map((id) => machines[id].key(`daemon${id}`)), machines[1].key('reader'),
].flatMap((key) => ['--client', key]);
const address = (id) => machines[id].address;
const peer = (id) => ['--peer', `${id}=${address(id)},${nodeKeys[id]}`];

const nodes = {};
function startNode(id, ...extra) {
  nodes[id] = machines[id].start([
    'run', '--id', `${id}`, '--dir', machines[id].dir(`node${id}`), '--listen', address(id),
    ...NODES.filter((other) => other !== id).flatMap(peer), ...clients, ...extra,
  ], { log: `node${id}.log` });
}
/** What the console of a node answers. */
async function ask(id, line) {
  const node = nodes[id];
  node.text = '';
  node.stdin.write(`${line}\n`);
  for (let i = 0; i < 40 && !node.text; i += 1) await sleep(50);
  await sleep(100);
  return node.text;
}
async function until(id, line, answer) {
  for (let i = 0; i < 40; i += 1) {
    // A repeated command that was done already is refused with "stay as they are".
    if (answer.test(await ask(id, line))) return;
    await sleep(400);
  }
  throw new Error(`"${line.slice(0, 30)}" was not done; see ${out}`);
}
/** The leader of the shard listed last, which holds the default namespace. */
async function leader() {
  for (const id of NODES) {
    const found = [...(await ask(id, 'status')).matchAll(/leader[^0-9]*(\d+)/gi)].at(-1);
    if (found) return Number(found[1]);
  }
  return undefined;
}

let seenReady;
const ready = new Promise((resolve) => { seenReady = resolve; });
let state = 'running';
let active;
let struckAt = 0;
const seen = { strikes: 0, leaderToo: 0, stayed: 0, lostLease: 0, takeoverMs: [], endedByItself: [] };
function startDaemon(id) {
  const machine = machines[id];
  const at = env.DISCORD_API ? ['--discord', `${env.DISCORD_GATEWAY},${env.DISCORD_API}`] : [];
  const daemon = machine.start([
    'daemon', NAME, '--dir', machine.dir(`daemon${id}`), ...NODES.flatMap(peer),
    '--discord-token', machine.tokenFile, ...at, '--redis', '127.0.0.1:0',
    '--', machine.node, machine.bot,
  ], { log: `daemon${id}.log`, heard: (text) => {
    if (text.includes('lost the lease')) seen.lostLease += 1;
    if (!text.includes('bot: ready')) return;
    active = daemon;
    seenReady();
    if (struckAt) seen.takeoverMs.push(Date.now() - struckAt);
    struckAt = 0;
  } });
  daemon.id = id;
  daemon.struck = false;
  daemon.gone.then((code) => {
    if (!daemon.struck && state !== 'stopped') seen.endedByItself.push(`daemon${id}: ${code}`);
  });
}

/** Each way to strike the daemon that runs the bot; returns once the next strike may come. */
const BLOWS = {
  async kill(daemon, id) {
    struckAt = Date.now();
    await machines[daemon.id].signal(daemon, 'SIGKILL');
    if (id) {
      await machines[id].signal(nodes[id], 'SIGKILL');
      await nodes[id].gone;
      setTimeout(startNode, 1500, id);
    }
    setTimeout(startDaemon, 4000, daemon.id);
  },
  async stop(daemon) {
    struckAt = Date.now();
    await machines[daemon.id].signal(daemon, 'SIGTERM');
    setTimeout(startDaemon, 1000, daemon.id);
  },
  async pause(daemon) {
    struckAt = Date.now();
    await machines[daemon.id].signal(daemon, 'SIGSTOP');
    while (struckAt) await sleep(50);
    await machines[daemon.id].signal(daemon, 'SIGCONT');
    daemon.struck = false;
  },
  /** The machine loses its network, while everything on it runs on. */
  async cut(daemon) {
    const machine = machines[daemon.id];
    daemon.struck = false;
    await machine.cut(CUT);
    struckAt = Date.now();
    await sleep(HOLD);
    await machine.heal();
    // Cut off from Discord like the others are, a daemon keeps its bot.
    if (CUT === 'discord' && struckAt) {
      struckAt = 0;
      seen.stayed += 1;
    }
  },
  /** The machine resets, as if its power failed. */
  async crash(daemon) {
    const machine = machines[daemon.id];
    const back = await machine.crash();
    struckAt = Date.now();
    await back();
    startNode(daemon.id);
    startDaemon(daemon.id);
  },
};
async function strike() {
  const daemon = active;
  daemon.struck = true;
  const id = await leader();
  if (id === daemon.id) seen.leaderToo += 1;
  await BLOWS[MODE](daemon, id);
  seen.strikes += 1;
}
async function strikes() {
  await ready;
  for (;;) {
    await sleep(SHORTEST + Math.random() * (LONGEST - SHORTEST));
    while (struckAt) await sleep(50);
    if (state !== 'running') return;
    await strike();
  }
}

/** What each message of the webhook led to. */
async function results(channel) {
  const found = [];
  for (;;) {
    const before = found.length ? `&before=${found.at(-1).id}` : '';
    const page = await call('GET', `/channels/${channel}/messages?limit=100${before}`);
    found.push(...page);
    if (page.length < 100) break;
  }
  return found.filter(({ content }) => content.startsWith('trial ')).map(({ content, reactions = [] }) => {
    const number = Number(content.split(' ')[1]);
    const answers = found.filter((other) => other.content.startsWith(`answer ${number} `));
    return {
      number,
      answers: answers.length,
      edited: answers.filter((answer) => answer.content.endsWith(' done')).length,
      files: answers.reduce((sum, answer) => sum + answer.attachments.length, 0),
      reactions: reactions.reduce((sum, reaction) => sum + reaction.count, 0),
    };
  });
}
const isDone = ({ number, answers, edited, files, reactions }) =>
  answers === 1 && edited === 1 && reactions === 1 && files === (number % 5 === 0 ? 1 : 0);

/** The bot's own data, read as any other client of the cluster would. */
async function stored() {
  const port = PORT + 9;
  machines[1].start(
    ['redis', '--dir', machines[1].dir('reader'), ...NODES.flatMap(peer), '--listen', `127.0.0.1:${port}`],
    { log: 'reader.log', forward: port },
  );
  const redis = new Redis(port, '127.0.0.1', { retryStrategy: () => 300, maxRetriesPerRequest: null });
  redis.on('error', () => {});
  const at = (name) => `{${NAME}}:kv:${name}`;
  const sum = (values) => values.reduce((all, value) => all + Number(value), 0);
  const log = await redis.lrange(at('log'), 0, -1);
  const board = await redis.zrange(at('board'), 0, -1, 'WITHSCORES');
  const data = {
    total: Number(await redis.get(at('total'))),
    kinds: sum(await redis.hvals(at('kinds'))),
    log: log.length,
    distinct: new Set(log).size,
    board: sum(board.filter((_, index) => index % 2 === 1)),
  };
  redis.disconnect();
  return data;
}

async function trial(channel) {
  startNode(1, '--found');
  await sleep(1500);
  startNode(2);
  startNode(3);
  for (const id of [2, 3]) {
    await until(1, `add ${id} ${address(id)} ${nodeKeys[id]}`, /\bok\b|added|learner|stay as they are/i);
    await until(1, `promote ${id}`, /\bok\b|voter|stay as they are/i);
  }
  const webhook = await call('POST', `/channels/${channel}/webhooks`, { name: 'trial' });
  NODES.forEach(startDaemon);
  const struck = strikes();
  await Promise.race([ready, sleep(60_000).then(() => { throw new Error(`the bot did not start; see ${out}`); })]);
  for (let number = 1; number <= COUNT; number += 1) {
    await call('POST', `/webhooks/${webhook.id}/${webhook.token}?wait=true`, { content: `trial ${number}` }, {});
    await sleep(PACE);
  }
  state = 'finishing';
  await struck;
  const end = Date.now() + TAIL;
  let last;
  do {
    await sleep(3000);
    last = await results(channel);
  } while (Date.now() < end && !last.every(isDone));
  const wrong = last.filter((result) => !isDone(result));
  console.log(JSON.stringify({
    asked: last.length,
    handledOnce: last.length - wrong.length,
    unanswered: last.filter(({ answers }) => answers === 0).length,
    answeredTwice: last.filter(({ answers }) => answers > 1).length,
    ...seen,
    stored: await stored(),
    wrong,
  }, null, 2));
}

process.on('exit', stopAll);
for (const signal of ['SIGINT', 'SIGTERM']) process.on(signal, () => process.exit(1));
const channel = await makeChannel();
try {
  await trial(channel.id);
} finally {
  state = 'stopped';
  stopAll();
  await call('DELETE', `/channels/${channel.id}`);
}
process.exit();
