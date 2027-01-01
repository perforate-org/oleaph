/** What `edge.test.ts` runs in Cloudflare's runtime. */

import { connect, defineMap, OleaphError, t } from "../../ts/http/index.ts";

/** What the bundler puts here. */
declare const ORIGIN: string;
declare const KEY: string;
/** The charter of the space, if the client is to check what the node says. */
declare const CHARTER: string | undefined;

const counts = defineMap("counts", t.text, t.u32);

// Outside of a request, where nothing may be asked yet, nor drawn at random.
const joining = connect(ORIGIN, { key: KEY, charters: CHARTER === undefined ? [] : [CHARTER] });

/** All that a program can ask, about the key that the URL ends in. */
async function told(key: string): Promise<unknown[]> {
  const db = await (await joining).space();
  await db.put(counts, key, 1);
  const updated = await db.update(counts, key, (count) => (count ?? 0) + 1);
  const read = await db.transact(async (tx) => {
    const [count = 0] = await tx.getMany(counts, [key]);
    tx.put(counts, key, count + 1);
    return count;
  });
  const rows = await Array.fromAsync(db.stream.gql("FOR n IN [1, 2] RETURN n").as({ n: t.number }));
  const followed: Array<number | undefined> = [];
  for await (const count of db.live.get(counts, key)) {
    followed.push(count);
    if (count === 4) break;
    await db.put(counts, key, 4);
  }
  const day = "RETURN CAST('2024-02-29' AS DATE) AS day";
  const { rows: [asked] } = await db.gql(day);
  const inside = await db.transact(async (tx) => (await tx.gql(day)).rows[0]);
  const days = [asked, inside].map((row) => String(row?.["day"]));
  const failed = await db.gql("RETURN").catch((error: unknown) => (error as OleaphError).code);
  return [await db.get(counts, key), updated, read, rows.map(({ n }) => n), followed, days, failed];
}

export default {
  fetch: async (request: Request): Promise<Response> =>
    Response.json(await told(new URL(request.url).pathname)),
};
