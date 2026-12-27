// fund.mjs <accounts>: the issuer gives test-000000.. a million each, 200 a call.
import { signerOf } from "./signer.mjs";
const n = +process.argv[2], issuer = signerOf(1), O = "http://127.0.0.1:9001/ledger/bank";
const names = Array.from({ length: n }, (_, i) => `test-${String(i).padStart(6, "0")}`);
for (let at = 0; at < n; at += 200) {
  const url = `${O}/issue?key=${encodeURIComponent("a/")}&arg=1000000&${names.slice(at, at + 200).map((x) => `arg=${x}`).join("&")}`;
  for (let t = 0; ; t++) { const r = await issuer.fetch(url, { method: "POST" }).catch((e) => ({ status: String(e), text: async () => "" }));
    if (r.status === 200) break; const why = await r.text(); if (t > 20) throw new Error(`${r.status} ${why}`); console.log(r.status, why); await new Promise((ok) => setTimeout(ok, 1000)); }
}
console.log("funded", n);
