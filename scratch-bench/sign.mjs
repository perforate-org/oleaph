// signed.mjs <requests> <conns> <nodes>: transfers each signed by their payer, signed beforehand, then sent all at once.
import http from "node:http"; import { Worker, isMainThread, parentPort, workerData } from "node:worker_threads";
import { signerOf, hexOf } from "./signer.mjs"; import { SessionKey, Signer } from "./signer/src/index.ts";
const HOSTS = (process.env.HOSTS ?? "127.0.0.1,127.0.0.1,127.0.0.1,127.0.0.1").split(",");
const ACCOUNTS = +(process.env.USERS ?? 100), seed = (i) => { const s = new Uint8Array(32).fill(9); s[0] = i & 255; s[1] = i > 255 ? i >> 8 : 9; return s; };
const user = (i) => Signer.of(SessionKey.ofSeed(seed(i)));
// The same key, signed with by the runtime: some 50 times as fast.
const fast = async (i) => { const slow = SessionKey.ofSeed(seed(i)); const key = await crypto.subtle.importKey("raw-seed", seed(i), { name: "ML-DSA-65" }, false, ["sign"]); return Signer.of(new SessionKey(slow.public.bytes, { held: "browser", key })); };
if (!isMainThread) { const { from, to, nodes } = workerData; const out = [], users = new Map();
  for (let i = from; i < to; i++) { const u = i % ACCOUNTS; if (!users.has(u)) users.set(u, await fast(u)); const s = users.get(u), a = hexOf(s.principal), b = `test-${String(i % 1000).padStart(6, "0")}`, port = 9001 + (i % nodes);
    const r = await s.request(`http://127.0.0.1:${port}/ledger/bank/transfer?key=a%2F${a}&key=a%2F${b}&arg=${a}&arg=${b}&arg=1`, { method: "POST" });
    out.push([port, new URL(r.url).pathname + new URL(r.url).search, Object.fromEntries(r.headers)]); } parentPort.postMessage(out);
} else { const [n, conns, nodes] = process.argv.slice(2).map(Number); const issuer = signerOf(1);
  const names = Array.from({ length: ACCOUNTS }, (_, i) => hexOf(user(i).principal));
  for (let i = 0; i < ACCOUNTS; i += 25) { const r = await issuer.fetch(`http://127.0.0.1:9001/ledger/bank/issue?key=a%2F&arg=1000000&${names.slice(i, i + 25).map((x) => `arg=${x}`).join("&")}`, { method: "POST" }); if (!r.ok) throw new Error(await r.text()); }
  const t = performance.now(), per = Math.ceil(n / 4);
  const reqs = (await Promise.all([0, 1, 2, 3].map((w) => new Promise((ok, no) => new Worker(new URL(import.meta.url), { workerData: { from: w * per, to: Math.min(n, (w + 1) * per), nodes } }).on("message", ok).on("error", no))))).flat();
  console.log(`signed ${reqs.length} in ${((performance.now() - t) / 1e3).toFixed(0)} s`); const parts = []; for (const [port, path, headers] of reqs) { const text = Buffer.from(`POST ${path} HTTP/1.1\r\nhost: 127.0.0.1:${port}\r\n${Object.entries(headers).map(([k, v]) => `${k}: ${v}\r\n`).join("")}content-length: 0\r\n\r\n`, "latin1"); const head = Buffer.alloc(5); head[0] = port - 9001; head.writeUInt32LE(text.length, 1); parts.push(head, text); }
  const { writeFileSync } = await import("node:fs"); writeFileSync(process.env.OUT, Buffer.concat(parts)); process.exit(0); }
