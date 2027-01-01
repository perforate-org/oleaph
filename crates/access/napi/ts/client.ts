/** Joining a cluster from Node, by the native half. */

import { Temporal } from "@oleaph/data";
import { holdTemporal } from "@oleaph/data/wire";

import * as native from "../native/binding.cjs";
import { Calls } from "./calls.ts";
import { answered, returned } from "./error.ts";
import { type CallOptions, unlessAborted } from "./options.ts";
import { Cluster } from "./space.ts";

// On disk it is at hand: nothing is saved by loading it later.
holdTemporal(Temporal);

/** How often the timer that holds the program open fires: never, in effect. */
const NEVER = 2 ** 31 - 1;

/** Holds the program open, which the native half does not, until it is called again. */
function open(): () => void {
  const timer = setInterval(() => {}, NEVER);
  return () => clearInterval(timer);
}

/** The key a client goes by. */
export type KeyOptions = {
  /** The client's secret key, as {@link generateKey} makes one. */
  key?: string;
  /** A directory to keep the secret key in instead, made when there is none. */
  keyDir?: string;
};

/** How to join a cluster. */
export type ConnectOptions = KeyOptions & CallOptions & {
  /**
   * Files of the charters it believes, of Byzantine fault tolerant
   * spaces or of the global registry that names them. With one, the URL may
   * be left out, for those spaces.
   */
  charters?: readonly string[];
  /**
   * How many bytes the copies may take that {@link Space.cached} keeps: 16 MiB
   * without it. About 1 KiB of that goes with each copy, however small it is.
   */
  cacheBytes?: number;
};

/** What {@link generateKey} returns. */
export type GeneratedKey = {
  /** What the client goes by: a secret, for `connect(url, { key })`. */
  key: string;
  /** What a node lets it in by, as `--client`. */
  publicKey: string;
};

/** A new key for a client. */
export function generateKey(): GeneratedKey {
  const { key, publicKey } = returned(() => native.newKey());
  return { key, publicKey };
}

/**
 * The public key that a node lets a client in by, as `--client`. The client is
 * the one that {@link connect} joins as, given the same options.
 */
export function publicKey(options: KeyOptions = {}): string {
  return returned(() => native.publicKey(options));
}

/**
 * The principal of the user whom your program knows as `id`, for a program that
 * signs its users in itself: `GRANT` and {@link Space.forUser} go by principals.
 *
 * ```ts
 * const owner = principalOf(session.userId); // "g6dxd-…-wqg", the same each time
 * await db.gql("INSERT (:Post {title: $title, owner: $owner})", { title, owner });
 * ```
 *
 * `MSG_CALLER()` in a permission is this text. No key goes with it, so nobody
 * can sign a request as that user.
 */
export function principalOf(id: string): string {
  return native.principalOf(id);
}

/**
 * Joins the cluster at `url`, which is what a node prints as it starts:
 *
 * ```ts
 * const cluster = await connect("oleaph://…@127.0.0.1:7000", { key });
 * ```
 *
 * More nodes may follow the first, each after a comma, and the space to use
 * may follow them: `oleaph://<id>@<host>:<port>,<id>@<host>:<port>/<space>`.
 * Without `url` it is the environment variable `OLEAPH_URL`, and without a key
 * in `options` that is `OLEAPH_KEY`.
 */
export async function connect(url?: string, options: ConnectOptions = {}): Promise<Cluster> {
  const { charters = [], cacheBytes, signal, ...holding } = options;
  const calls = new Calls({ open, shape: native.shape });
  const joining = {
    charters: [...charters],
    ...(cacheBytes === undefined ? {} : { cache: cacheBytes }),
  };
  const joined = await unlessAborted(
    () => answered(native.connect(url, holding, joining, calls.take)),
    { signal },
    (late) => late.close(),
  );
  return new Cluster(joined, calls);
}
