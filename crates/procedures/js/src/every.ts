/**
 * Jobs an app runs every so often: what Node's `setInterval` or node-cron
 * do on one server, on every replica alike.
 *
 * ```js
 * import { db, every } from "@oleaph/app";
 * const sweeping = every("sweep", 60_000, () => {
 *   // ...remove what has expired
 * });
 * app.post("/admin/sweeping", (c) => {
 *   sweeping.start();
 *   return c.text("started");
 * });
 * ```
 *
 * An app's code runs only while a call does, so a job is a timer that
 * sets the next one as it fires. `start` and `stop` are writes: call them
 * from an update. A job runs in a call of its own, apart from the timer
 * that keeps the job going, so a job that throws fails that run alone and
 * the next one still comes.
 */

import { Failed } from "./call.ts";
import * as db from "./db.ts";
import * as keys from "./key.ts";
import { Map } from "./map.ts";
import { answering } from "./procedures.ts";
import { fired } from "./replies.ts";
import * as values from "./value.ts";

/** What a job is given: the moment its run was due. */
export type Due = { at: bigint };

/** A job: what it does each time it is due. */
export type Job = (due: Due) => void;

/** The procedures a job's timers call: `every:tick:<name>`, `every:run:<name>`. */
const TICK = "every:tick:";
const RUN = "every:run:";

/** Each job's running generation, while it runs. */
const running = Map.named("oleaph.every", keys.text, values.u64);

/** How many times each job has been started. */
const started = Map.named("oleaph.every.started", keys.text, values.i64);

/** The jobs the app declared, by name. */
const declared = new globalThis.Map<string, Every>();

/** A timer's context: the generation it belongs to and when it was due. */
function context(generation: bigint, at: bigint): Uint8Array {
  const bytes = new Uint8Array(16);
  const view = new DataView(bytes.buffer);
  view.setBigUint64(0, generation);
  view.setBigUint64(8, at);
  return bytes;
}

function read(context: Uint8Array): { generation: bigint; at: bigint } {
  if (context.length !== 16) {
    throw new Failed("not a job's timer");
  }
  const view = new DataView(context.buffer, context.byteOffset, context.length);
  return { generation: view.getBigUint64(0), at: view.getBigUint64(8) };
}

/** A job the app runs every `period` milliseconds once it is started. */
export class Every {
  readonly name: string;
  readonly period: bigint;
  readonly #job: Job;

  constructor(name: string, period: bigint, job: Job) {
    this.name = name;
    this.period = period;
    this.#job = job;
  }

  /** Whether the job is started. */
  running(): boolean {
    return db.get(running, this.name) !== undefined;
  }

  /**
   * Starts the job, first due at `first` (by default one period from
   * now), unless it is started already.
   */
  start(first: bigint = db.now() + this.period): void {
    if (this.running()) {
      return;
    }
    const generation = BigInt(db.add(started, this.name, 1n));
    db.put(running, this.name, generation);
    this.#set(TICK, generation, first);
  }

  /** Stops the job: a timer it has set comes, but runs nothing. */
  stop(): void {
    db.remove(running, this.name);
  }

  /** What a timer of `kind` says when it fires with `args`. */
  fire(kind: typeof TICK | typeof RUN, args: readonly Uint8Array[]): string {
    const { generation, at } = read(fired(args).context);
    if (db.get(running, this.name) !== generation) {
      return "stopped";
    }
    if (kind === RUN) {
      this.#job({ at });
      return "ran";
    }
    this.#set(RUN, generation, at);
    this.#set(TICK, generation, this.#after(at));
    return "set";
  }

  /** The next moment due after `at` that is still to come. */
  #after(at: bigint): bigint {
    const now = db.now();
    const next = at + this.period;
    return next > now ? next : now + this.period - ((now - at) % this.period);
  }

  #set(kind: string, generation: bigint, at: bigint): void {
    db.schedule({ at, handler: kind + this.name, context: context(generation, at) });
  }
}

/**
 * Declares the job `name`, run every `period` milliseconds once started.
 * Declare it while the app loads, where every call finds it.
 */
export function every(name: string, period: number | bigint, job: Job): Every {
  const ms = BigInt(period);
  if (name === "" || declared.has(name)) {
    throw new Error(`every: "${name}" is empty or declared already`);
  }
  if (ms <= 0n) {
    throw new Error(`every: the period of "${name}" is not positive`);
  }
  const declaring = new Every(name, ms, job);
  declared.set(name, declaring);
  return declaring;
}

// A call of a job's timer goes to the job it names.
answering((name, args) => {
  for (const kind of [TICK, RUN] as const) {
    if (name.startsWith(kind)) {
      const job = declared.get(name.slice(kind.length));
      if (job === undefined) {
        throw new Failed("no such job");
      }
      return job.fire(kind, args);
    }
  }
  return undefined;
});
