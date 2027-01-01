/**
 * Signs a web page's requests and WebSocket messages to Oleaph Apps, so
 * that an app is told who sends them, and no server between can change
 * them or make one up. See the README.
 */

export { type Identifying, InternetIdentity } from "./internet-identity.ts";
export { SessionKey } from "./key.ts";
export { forget, keep, recall } from "./keep.ts";
export { type Creating, Passkey } from "./passkey.ts";
export {
  type Algorithm,
  type PublicKey,
  decodeKey,
  encodeKey,
  principalBytes,
  principalOf,
} from "./public.ts";
export { Signer } from "./signer.ts";
export { SignedSocket } from "./socket.ts";
export { encodedKey, signedIn, signOut, type Word } from "./word.ts";
export { type HeldVoucher, newVoucher, voucherId } from "./voucher.ts";
