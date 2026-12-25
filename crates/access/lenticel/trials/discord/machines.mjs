// Where the nodes and the daemons of the trial run: all on this machine, or each pair on a Linux
// machine of its own that is reached as root over SSH.
import { execFileSync, spawn, spawnSync } from 'node:child_process';
import { createWriteStream } from 'node:fs';
import { homedir } from 'node:os';
import { dirname, join } from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));

/** Collects what `child` prints in `file`, in `child.text`, and passes it to `heard`. */
function listen(child, file, heard) {
  const log = createWriteStream(file, { flags: 'a' });
  child.text = '';
  for (const stream of [child.stdout, child.stderr]) {
    stream.on('data', (data) => {
      child.text = (child.text + data).slice(-20_000);
      log.write(`${new Date().toISOString()} ${data}`);
      heard?.(String(data));
    });
  }
  child.stdin.on('error', () => {});
  child.gone = new Promise((resolve) => child.once('exit', resolve));
  return child;
}

/** This machine, which can stand in for several. */
export class Local {
  #out;
  #started = new Set();
  #oleaph;

  constructor(out, address, tokenFile) {
    this.#out = out;
    this.address = address;
    this.tokenFile = tokenFile;
    this.node = process.env.RUNTIME ?? process.execPath;
    this.bot = join(here, 'bot.mjs');
    const target = process.env.CARGO_TARGET_DIR ?? join(here, '../../../../../target');
    this.#oleaph = process.env.OLEAPH ?? join(target, 'debug/oleaph');
  }

  async prepare() {}

  dir(name) {
    return join(this.#out, name);
  }

  key(name) {
    return execFileSync(this.#oleaph, ['key', this.dir(name)]).toString().trim();
  }

  start(args, { log, heard }) {
    const child = listen(spawn(this.#oleaph, args), join(this.#out, log), heard);
    this.#started.add(child);
    child.once('exit', () => this.#started.delete(child));
    return child;
  }

  async signal(child, signal) {
    child.kill(signal);
  }

  stop() {
    for (const child of this.#started) {
      child.kill('SIGCONT');
      child.kill('SIGKILL');
    }
  }
}

const quoted = (args) => args.map((arg) => `'${String(arg).replaceAll("'", "'\\''")}'`).join(' ');

/** Rules that drop packets, but never those of the trial's own SSH. */
const CUTS = {
  cluster: (peers) => [`ip saddr { ${peers} } drop`, `ip daddr { ${peers} } drop`],
  discord: (peers) => [`ip saddr != { ${peers} } drop; meta nfproto ipv6 drop`, `ip daddr != { ${peers} } drop; meta nfproto ipv6 drop`],
  all: () => ['drop', 'drop'],
};

/** A machine that machines.sh has set up. */
export class Remote {
  #host;
  #out;
  #data;
  #token;
  #peers;
  #ssh;

  constructor(host, hosts, port, out, token) {
    this.#host = host;
    this.#out = out;
    this.#token = token;
    this.#peers = hosts.filter((other) => other !== host).join(', ');
    this.#data = `/root/trial/data-${Date.now()}`;
    this.address = `${host}:${port}`;
    // In memory only, so that nothing of it is left on the disk of a rented machine.
    this.tokenFile = '/dev/shm/discord-token';
    this.node = '/root/trial/node/bin/node';
    this.bot = '/root/trial/bot.mjs';
    this.#ssh = [
      '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=5', '-o', 'StrictHostKeyChecking=accept-new',
      '-o', 'ServerAliveInterval=5', '-o', 'ServerAliveCountMax=3',
      '-o', 'ControlMaster=auto', '-o', 'ControlPersist=60', '-o', 'ControlPath=/tmp/trial-%C',
      ...(process.env.SSH_KEY ? ['-i', process.env.SSH_KEY] : []), `root@${host}`,
    ];
  }

  #run(command, input) {
    return execFileSync('ssh', [...this.#ssh, command], { input, stdio: ['pipe', 'pipe', 'inherit'] }).toString();
  }

  /** Like `#run`, but lets the trial go on meanwhile; undefined if it failed. */
  async #ask(command, input = '') {
    const child = spawn('ssh', [...this.#ssh, command], { stdio: ['pipe', 'pipe', 'ignore'] });
    let text = '';
    child.stdout.on('data', (data) => { text += data; });
    child.stdin.on('error', () => {});
    child.stdin.end(input);
    const code = await new Promise((resolve) => child.once('close', resolve));
    return code === 0 ? text : undefined;
  }

  async #must(command, input) {
    const text = await this.#ask(command, input);
    if (text === undefined) throw new Error(`${this.#host} refused: ${command.slice(0, 60)}`);
    return text;
  }

  async prepare() {
    await this.#must(`mkdir -p ${this.#data}; umask 077; cat > ${this.tokenFile}`, this.#token);
  }

  dir(name) {
    return `${this.#data}/${name}`;
  }

  key(name) {
    return this.#run(`/root/trial/oleaph key ${this.dir(name)}`).trim();
  }

  /** `forward`: a port of this process that leads to the same one there. */
  start(args, { log, heard, forward }) {
    let first;
    const pid = new Promise((resolve) => { first = resolve; });
    const tunnel = forward ? ['-o', 'ControlPath=none', '-L', `${forward}:127.0.0.1:${forward}`] : [];
    const command = `echo "pid $$"; exec /root/trial/oleaph ${quoted(args)}`;
    const child = spawn('ssh', [...tunnel, ...this.#ssh, command]);
    child.stdout.on('data', (data) => {
      const found = /^pid (\d+)/m.exec(data);
      if (found) first(Number(found[1]));
    });
    child.pidThere = pid;
    return listen(child, join(this.#out, log), heard);
  }

  async signal(child, signal) {
    await this.#ask(`kill -${signal.replace('SIG', '')} ${await child.pidThere}`);
  }

  /** Drops every packet to and from the other machines, Discord or both. */
  async cut(from) {
    const [input, output] = CUTS[from](this.#peers);
    const chain = (name, face, port, rules) => `chain ${name} { type filter hook ${name} priority -10; `
      + `${face} lo accept; tcp ${port} 22 accept; ${rules}; }`;
    await this.#must('nft -f -', `table inet trial {\n${chain('input', 'iif', 'dport', input).replaceAll('; ', '\n')}\n`
      + `${chain('output', 'oif', 'sport', output).replaceAll('; ', '\n')}\n}\n`);
  }

  async heal() {
    await this.#must('nft delete table inet trial');
  }

  /** Resets the machine without a word to its processes or disks; what it returns waits until it is back. */
  async crash() {
    const boot = 'cat /proc/sys/kernel/random/boot_id';
    const before = await this.#must(boot);
    await this.#ask('(sleep 0.1; echo b > /proc/sysrq-trigger) > /dev/null 2>&1 &');
    const at = Date.now();
    return async () => {
      await sleep(1000);
      // The connection that all commands share does not notice by itself for a while.
      spawnSync('ssh', ['-O', 'exit', ...this.#ssh], { stdio: 'ignore' });
      for (;;) {
        const now = await this.#ask(boot);
        if (now !== undefined && now !== before) break;
        if (Date.now() - at > 180_000) throw new Error(`${this.#host} did not come back`);
        await sleep(1000);
      }
      await this.prepare();
    };
  }

  stop() {
    spawnSync('ssh', [...this.#ssh, `rm -f ${this.tokenFile}; pkill -KILL -x oleaph; pkill -KILL -f '[b]ot.mjs'; `
      + 'nft delete table inet trial 2> /dev/null; true'], { stdio: 'ignore' });
  }
}
