/** What a page follows of a real node, signed by the package that signs for it. */

import assert from "node:assert/strict";
import { after, before, test } from "node:test";

import { SessionKey, Signer } from "../../../../http/js/src/index.ts";
import { Node } from "../../../../http/js/test/node.ts";
import { Connection, type Followed } from "../src/index.ts";

let node: Node;

before(async () => {
  node = await Node.start("--http-gql", "default");
});

after(async () => {
  await node?.[Symbol.asyncDispose]();
});

/** The answers to `followed`, one after the other. */
function answers<T>(followed: Followed<T>): { next(): Promise<T>; stop(): void } {
  const told: T[] = [];
  let wake = (): void => {};
  let failed: Error | undefined;
  const stop = followed.subscribe(
    (value) => {
      told.push(value);
      wake();
    },
    (why) => {
      failed = why;
      wake();
    },
  );
  return {
    stop,
    async next() {
      while (told.length === 0 && failed === undefined) {
        await new Promise<void>((resolve) => {
          wake = resolve;
        });
      }
      if (failed !== undefined) {
        throw failed;
      }
      return told.shift() as T;
    },
  };
}

const COUNT = "MATCH (n:Note) RETURN count(*) AS notes";
type Rows = { readonly rows: unknown[][] };

test("a page is told of each change", { timeout: 60_000 }, async () => {
  const connection = new Connection({ origin: node.origin });
  const counts = answers(connection.live<string | Uint8Array>("/default/web/count"));
  const notes = answers(connection.gql<Rows>("default", COUNT));
  const text = (value: string | Uint8Array) => (typeof value === "string" ? value : new TextDecoder().decode(value));
  const before = Number(text(await counts.next()));
  assert.deepEqual((await notes.next()).rows, [[0]]);
  assert.equal(connection.status, "current");
  await fetch(`${node.origin}/default/web/count`, { method: "POST" });
  assert.equal(Number(text(await counts.next())), before + 1);
  await node.say("gql default INSERT (:Note)", "ok");
  assert.deepEqual((await notes.next()).rows, [[1]]);
  counts.stop();
  notes.stop();
});

test("what is signed is answered as whoever signed it", { timeout: 60_000 }, async () => {
  const signer = Signer.of(await SessionKey.generate());
  const signed = answers(new Connection({ origin: node.origin, by: signer }).live("/default/web/caller"));
  const unsigned = answers(new Connection({ origin: node.origin }).live("/default/web/caller"));
  const expected = await (await signer.fetch(`${node.origin}/default/web/caller`)).text();
  assert.equal(await signed.next(), expected);
  assert.notEqual(await unsigned.next(), expected);
  signed.stop();
  unsigned.stop();
});
