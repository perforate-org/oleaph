/**
 * Oleaph DB's client for programs that open no connections but HTTP's, as those
 * at the edge: Cloudflare Workers, Vercel's Edge Functions, Deno Deploy.
 *
 * It is that of `@oleaph/client`, but for how it joins: {@link connect} takes the
 * `https://` URL of a node.
 */

import { principalOfUser } from "@oleaph/signer/wire";

import { Calls } from "../calls.ts";
import { OleaphError } from "../error.ts";
import { Cluster } from "../space.ts";
import { Door } from "./door.ts";
import { ClientKey, drawn } from "./key.ts";
import { Cluster as Reached } from "./space.ts";

export * from "../shared.ts";

/** The key a client goes by. */
export type KeyOptions = {
  /** The client's secret key, as {@link generateKey} makes one. */
  key?: string;
};

/** How to join a cluster. */
export type ConnectOptions = KeyOptions;

/** What {@link generateKey} returns. */
export type GeneratedKey = {
  /** What the client goes by: a secret, for `connect(url, { key })`. */
  key: string;
  /** What a node lets it in by, as `--client`. */
  publicKey: string;
};

/** A new key for a client. */
export function generateKey(): GeneratedKey {
  const key = drawn();
  return { key, publicKey: publicKey({ key }) };
}

/**
 * The public key that a node lets a client in by, as `--client`. The client is
 * the one that {@link connect} joins as, given the same options.
 */
export function publicKey(options: KeyOptions = {}): string {
  return keyOf(options).public;
}

/**
 * The principal of the user whom your program knows as `id`, for a program that
 * signs its users in itself: `GRANT` and `Space.forUser` go by principals.
 *
 * No key goes with it, so nobody can sign a request as that user.
 */
export function principalOf(id: string): string {
  return principalOfUser(id);
}

/** The hosts that `http:` leads to on the same machine. */
const HERE = ["localhost", "127.0.0.1", "[::1]"];

/**
 * Joins the cluster behind `url`, an `https://` URL of its nodes, and of the
 * space to use if it is not `default`:
 *
 * ```ts
 * const cluster = await connect("https://db.example.com/shop", { key: env.OLEAPH_KEY });
 * const db = await cluster.space();
 * ```
 *
 * It asks nothing yet, so it may stand outside of what answers a request. The
 * nodes let the client in as they do others, by `--client`. The key itself
 * is sent to nobody.
 *
 * Without `url` it is the environment variable `OLEAPH_URL`, and without a key in
 * `options` that is `OLEAPH_KEY`.
 */
export async function connect(url?: string, options: ConnectOptions = {}): Promise<Cluster> {
  const { base, space } = located(url ?? environment("OLEAPH_URL"));
  const calls = new Calls();
  const door = new Door(base, keyOf(options), calls);
  return new Cluster(new Reached(door, space), calls);
}

function keyOf({ key = environment("OLEAPH_KEY") }: KeyOptions): ClientKey {
  if (key === undefined) {
    throw unfit("the client has no key: give one, or set OLEAPH_KEY");
  }
  return new ClientKey(key);
}

/** The variable `name`, where there is an environment that has it. */
function environment(name: string): string | undefined {
  const { process } = globalThis as { process?: { env?: Record<string, string | undefined> } };
  return process?.env?.[name] || undefined;
}

/** Where `url` leads, and the space that it names. */
function located(url: string | undefined): { base: URL; space: string } {
  if (url === undefined) {
    throw unfit("no URL was given: give the `https://` one of a node, or set OLEAPH_URL");
  }
  const base = URL.canParse(url) ? new URL(url) : undefined;
  if (base?.protocol !== "https:" && base?.protocol !== "http:") {
    throw unfit("over HTTP a cluster is at an `https://` URL: `@oleaph/client` joins others");
  }
  if (base.protocol === "http:" && !HERE.includes(base.hostname)) {
    throw unfit("whoever is between could read all that is asked: use `https://`");
  }
  const space = base.pathname.replace(/^\/|\/$/g, "") || "default";
  return { base, space };
}

function unfit(why: string): OleaphError {
  return new OleaphError("invalid-argument", why);
}
