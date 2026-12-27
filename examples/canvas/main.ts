// Runs the committee, has a crowd paint, and serves the room to watch it from
// and to break it in.

import { readFileSync, rmSync } from "node:fs";
import { createServer, type ServerResponse } from "node:http";
import { join } from "node:path";
import { parseArgs } from "node:util";

import { Audit } from "./audit.ts";
import { Cluster } from "./cluster.ts";
import { Crowd } from "./crowd.ts";
import { follow } from "./follow.ts";

const { values } = parseArgs({
  options: {
    oleaph: { type: "string", default: join(import.meta.dirname, "../../target/release/oleaph") },
    app: { type: "string", default: join(import.meta.dirname, ".canvas/app.wasm") },
    port: { type: "string", default: "8100" },
    painters: { type: "string", default: "32" },
  },
});

/** How often the room is told how it goes, and the picture is checked, in milliseconds. */
const TELL = 250;
const CHECK = 1_000;

const dir = join(import.meta.dirname, ".canvas/cluster");
rmSync(dir, { recursive: true, force: true });
const cluster = new Cluster(values.oleaph, dir);
process.once("SIGINT", () => void cluster.close().then(() => process.exit()));
process.once("SIGTERM", () => void cluster.close().then(() => process.exit()));

console.log("Founding a committee of four nodes");
try {
  await cluster.found(values.app);
} catch (error) {
  await cluster.close();
  throw error;
}

const audit = new Audit(cluster.watcher.app);
await audit.check();
const crowd = new Crowd(cluster.watcher.app, audit);

follow(cluster, audit, crowd);

const watching = new Set<ServerResponse>();
setInterval(() => {
  const { lies, ...found } = audit.findings();
  const members = cluster.members.map(({ id, conduct, app }) => ({ id, conduct, app, lies: lies[id] ?? 0 }));
  const shown = { app: cluster.watcher.app, lies: lies[cluster.watcher.id] ?? 0 };
  const told = JSON.stringify({ ...found, painters: crowd.size, members, shown });
  for (const answer of watching) answer.write(`data: ${told}\n\n`);
}, TELL);

void (async () => {
  for (;;) {
    // While too few members answer, the picture cannot be read. It is checked once it can.
    await audit.check().catch(() => {});
    await new Promise((resolve) => setTimeout(resolve, CHECK));
  }
})();

/** What a button asks for. Its answer is what to tell the person, if it was not done. */
async function act(path: string): Promise<string | undefined> {
  const [, what, which, how] = path.split("/");
  if (what === "crowd") {
    const size = Number(which);
    if (!Number.isInteger(size) || size < 0 || size > 512) return "No such crowd.";
    crowd.resize(size);
    return undefined;
  }
  const node = cluster.members.find(({ id }) => String(id) === which);
  if (what !== "nodes" || node === undefined) return "No such node.";
  switch (how) {
    case "stop":
      return void (await node.kill());
    case "restore":
      await cluster.restore(node);
      void cluster.returned(node);
      return undefined;
    case "bribe":
      if (cluster.members.some((other) => other !== node && other.conduct === "lying")) {
        return "Only one node may lie at a time.";
      }
      return void (await cluster.bribe(node));
    default:
      return "No such thing to do.";
  }
}

/** The one thing done at a time. */
let doing: Promise<unknown> = Promise.resolve();
const PAGES: Record<string, [string, string]> = {
  "/": ["index.html", "text/html; charset=utf-8"],
  "/room.js": ["room.js", "text/javascript"],
};

const server = createServer((asked, answer) => {
  const { pathname } = new URL(asked.url ?? "/", "http://room");
  if (asked.method === "POST") {
    // Another site's page must not press the buttons.
    if (asked.headers.origin !== `http://${asked.headers.host}`) return void answer.writeHead(403).end();
    doing = doing
      .then(() => act(pathname))
      .then(
        (refused) => answer.writeHead(refused === undefined ? 204 : 409).end(refused),
        (error: unknown) => answer.writeHead(500).end(String(error)),
      );
    return undefined;
  }
  if (pathname === "/events") {
    answer.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-store" });
    watching.add(answer);
    asked.once("close", () => watching.delete(answer));
    return undefined;
  }
  const page = PAGES[pathname];
  if (page === undefined) return void answer.writeHead(404).end();
  const [file, type] = page;
  answer.writeHead(200, { "content-type": type, "cache-control": "no-store" });
  answer.end(readFileSync(join(import.meta.dirname, "room", file)));
  return undefined;
});
server.listen(Number(values.port), "127.0.0.1", () => {
  crowd.resize(Number(values.painters));
  console.log(`Open http://127.0.0.1:${values.port}/ and stop a node, or have one lie. Ctrl+C ends it.`);
});
