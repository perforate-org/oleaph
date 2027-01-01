/**
 * Oleaph DB's client for programs that open no connections but HTTP's, as those
 * at the edge (Cloudflare Workers, Vercel's Edge Functions, Deno Deploy) and web
 * pages.
 *
 * It is that of `@oleaph/client`, but for how it joins: {@link connect} takes the
 * `https://` URL of a node and the key of a program, and {@link view} shows a page
 * what whoever looks at it may see.
 */

import type { Signer } from "@oleaph/signer";
import { principalOfUser } from "@oleaph/signer/wire";

import { Calls } from "../calls.ts";
import { OleaphError } from "../error.ts";
import { SpaceView } from "../graph.ts";
import { Cluster } from "../space.ts";
import { Traced } from "../trace.ts";
import { ClientKey, drawn, publicText, User } from "./key.ts";
import { Posted } from "./posted.ts";
import { Cluster as Reached } from "./space.ts";

export * from "../shared.ts";

/** The key a client goes by. */
export type KeyOptions = {
  /** The client's secret key, as {@link generateKey} makes one. */
  key?: string;
};

/** How to join a cluster. */
export type ConnectOptions = KeyOptions & {
  /**
   * The charters of Byzantine fault tolerant spaces to use, or of the registry
   * that finds them by name: each the text of the file that
   * a member was given by `--bft`. With them the client checks itself what the
   * members of committees sign, so it need not trust the node behind the URL, and
   * it uses only the spaces that they lead to.
   */
  charters?: readonly string[];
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
  const key = drawn();
  return { key, publicKey: publicKey({ key }) };
}

/**
 * The public key that a node lets a client in by, as `--client`. The client is
 * the one that {@link connect} joins as, given the same options.
 */
export function publicKey(options: KeyOptions = {}): string {
  return publicText(secretOf(options));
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
  const key = new ClientKey(secretOf(options));
  const { charters = [] } = options;
  if (charters.length === 0) {
    return new Cluster(new Reached(new Posted(base, key, calls), space), calls);
  }
  // Only who needs it loads it.
  const { Letters } = await import("./letters.ts");
  const door = await Letters.behind(base, key.secret, charters, calls);
  return new Cluster(new Reached(door, space), calls);
}

/** Who looks at a page, and where the database is. */
export type ViewOptions = {
  /** Who signed in, as `@oleaph/signer` has them. Without, it is somebody who did not. */
  signer?: Signer;
  /** The origin of a node: that of the page, unless it says another. */
  url?: string | URL;
};

/**
 * The graph of the space named `space`, as whoever looks at a page may see and
 * change it, by what `GRANT` gave them, with no server of yours between:
 *
 * ```ts
 * const db = view("social", { signer });
 * const { rows } = await db.gql("MATCH (p:Post) RETURN p.title AS title");
 * for await (const { rows } of db.live.gql("MATCH (p:Post) RETURN p.title AS title")) {
 *   show(rows);
 * }
 * ```
 *
 * The page signs with the key that signs its requests to apps, once every few
 * minutes. Nodes answer it for the spaces that `--http-gql` opens. As with
 * `Space.forUser`, what the user may not see is not there, a change that was not
 * granted fails as `"rejected"`, and until the space grants anything, users see
 * all of the graph and change none of it. Of a Byzantine fault tolerant space they
 * read the graph, and change it through an app.
 *
 * It asks nothing yet. Once someone else signs in, make another.
 */
export function view(space: string, options: ViewOptions = {}): SpaceView {
  const { signer, url = globalThis.location?.origin } = options;
  if (url === undefined) {
    throw unfit("no URL was given, and there is no page whose origin it is");
  }
  const calls = new Calls();
  const door = new Posted(baseOf(String(url)), signer && new User(signer), calls);
  const reached = new Reached(door, space);
  calls.cluster = reached;
  return new SpaceView(reached.at(space).graph(), new Traced(calls, space));
}

/** The secret key of a client. */
function secretOf({ key = environment("OLEAPH_KEY") }: KeyOptions): string {
  if (key === undefined) {
    throw unfit("the client has no key: give one, or set OLEAPH_KEY");
  }
  return key;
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
  const base = baseOf(url);
  if (base.protocol === "http:" && !HERE.includes(base.hostname)) {
    throw unfit("whoever is between could read all that is asked: use `https://`");
  }
  const space = base.pathname.replace(/^\/|\/$/g, "") || "default";
  return { base, space };
}

/** `url`, if it leads to a node that speaks HTTP. */
function baseOf(url: string): URL {
  const base = URL.canParse(url) ? new URL(url) : undefined;
  if (base?.protocol !== "https:" && base?.protocol !== "http:") {
    throw unfit("over HTTP a cluster is at an `https://` URL: `@oleaph/client` joins others");
  }
  return base;
}

function unfit(why: string): OleaphError {
  return new OleaphError("invalid-argument", why);
}
