// signer.mjs principal | call <origin> <path>   (the issuer, or a user: SEED=<byte>)
import { SessionKey, Signer } from "./signer/src/index.ts";
export const signerOf = (byte) => Signer.of(SessionKey.ofSeed(new Uint8Array(32).fill(byte)));
export const hexOf = (principal) => {
  const text = principal.replaceAll("-", ""); let bits = "";
  for (const c of text) bits += "abcdefghijklmnopqrstuvwxyz234567".indexOf(c).toString(2).padStart(5, "0");
  return Buffer.from((bits.match(/.{8}/g)).map((b) => parseInt(b, 2))).subarray(4).toString("hex");
};
if (process.argv[1]?.endsWith("signer.mjs")) {
  const signer = signerOf(+(process.env.SEED ?? 1)); const [what, url] = process.argv.slice(2);
  if (what === "principal") console.log(hexOf(signer.principal));
  else { const r = await signer.fetch(url, { method: "POST" }); console.log(r.status, await r.text()); }
}
