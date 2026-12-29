// Breaks the nodes in turn while the crowd paints, and fails unless every
// confirmed stroke stayed in the picture and no lie reached it. It says how
// the painting went meanwhile.

import { rmSync } from "node:fs";
import { join } from "node:path";
import { parseArgs } from "node:util";

import { Audit } from "./audit.ts";
import { Cluster, until } from "./cluster.ts";
import { Crowd } from "./crowd.ts";
import { follow } from "./follow.ts";

const { values } = parseArgs({
  options: {
    oleaph: { type: "string" },
    app: { type: "string" },
    painters: { type: "string", default: "32" },
    seconds: { type: "string", default: "4" },
  },
});
if (values.oleaph === undefined || values.app === undefined) throw new Error("--oleaph and --app name what to run");

const dir = join(import.meta.dirname, ".canvas/check");
rmSync(dir, { recursive: true, force: true });
const cluster = new Cluster(values.oleaph, dir);
const failed: string[] = [];
try {
  await cluster.found(values.app);
  const audit = new Audit(cluster.watcher.app);
  await audit.check();
  const crowd = new Crowd(cluster.watcher.app, audit);
  follow(cluster, audit, crowd);
  crowd.resize(Number(values.painters));

  /** Lets them paint for a while, and says how that went. */
  const paint = async (what: string) => {
    const [before, began] = [audit.findings(), performance.now()];
    let pause = 0;
    audit.longest();
    audit.reasons();
    let [last, confirmed] = [began, before.confirmed];
    while (performance.now() - began < Number(values.seconds) * 1_000) {
      await new Promise((resolve) => setTimeout(resolve, 5));
      const now = audit.findings().confirmed;
      pause = Math.max(pause, performance.now() - last);
      if (now > confirmed) [last, confirmed] = [performance.now(), now];
    }
    const slowest = audit.longest();
    await audit.check();
    const after = audit.findings();
    const rate = ((after.confirmed - before.confirmed) * 1_000) / (performance.now() - began);
    const unanswered = after.unanswered - before.unanswered;
    console.log(
      `${what}: ${rate.toFixed(0)} strokes a second, ${after.median.toFixed(1)} ms to confirm (99 in 100 within ` +
        `${after.slowest.toFixed(0)} ms, the slowest ${slowest.toFixed(0)} ms), longest pause ${pause.toFixed(0)} ms, ${unanswered} not confirmed, ${after.lost} lost`,
    );
    if (after.confirmed === before.confirmed) failed.push(`${what}: nobody could paint`);
    if (unanswered > 0) failed.push(`${what}: ${unanswered} strokes were not confirmed: ${audit.reasons()}`);
  };

  await paint("All four run");
  for (const node of cluster.members) {
    await node.kill();
    await paint(`Node ${node.id} stopped`);
    await cluster.restore(node);
    await paint(`Node ${node.id} returns`);
    await cluster.returned(node);
  }
  const [liar] = cluster.members.slice(-1);
  if (liar === undefined) throw new Error("there is no node to lie");
  await cluster.bribe(liar);
  await paint(`Node ${liar.id} lies`);
  // It tells what it made up once it caught up with the others.
  await cluster.returned(liar);
  const lied = async () => audit.findings().lies[liar.id] ?? Promise.reject(new Error("the liar told no lie"));
  await until(lied, 30);
  await cluster.restore(liar);
  await cluster.returned(liar);
  await paint(`Node ${liar.id} is honest again`);

  const { confirmed, lost, lies } = audit.findings();
  const [told, shown] = [lies[liar.id] ?? 0, lies[cluster.watcher.id] ?? 0];
  console.log(`${confirmed} strokes confirmed, ${lost} lost; ${told} false colors told, ${shown} shown`);
  if (lost > 0) failed.push(`${lost} confirmed strokes were lost`);
  if (shown > 0) failed.push(`${shown} false colors were shown`);
} finally {
  await cluster.close();
}
for (const what of failed) console.error(`failed: ${what}`);
process.exit(failed.length === 0 ? 0 : 1);
