/**
 * An Internet Computer of one subnet and one canister, an Internet Identity
 * that lets in whoever asks: what it certifies is made here with other code
 * than a node checks it with.
 */

import { type Server, createServer } from "node:http";
import type { AddressInfo } from "node:net";
import { json } from "node:stream/consumers";

import { bls12_381 } from "@noble/curves/bls12-381.js";
import { sha256 } from "@noble/hashes/sha2.js";

import { type Bytes, base64, concat, hex, utf8 } from "../src/bytes.ts";
import type { Delegated, Hop } from "../src/internet-identity.ts";
import { delegationOf } from "../src/passkey.ts";
import { type PublicKey, keyOf, principalOfDer, spki } from "../src/public.ts";

/** CBOR's head of `major`, then the number `count`. */
function head(major: number, count: number): Bytes {
  const kind = major << 5;
  if (count < 24) {
    return Uint8Array.of(kind | count);
  }
  return count < 0x100
    ? Uint8Array.of(kind | 24, count)
    : Uint8Array.of(kind | 25, count >> 8, count & 0xff);
}

const uint = (number: number): Bytes => head(0, number);
const blob = (bytes: Bytes): Bytes => concat(head(2, bytes.length), bytes);
const list = (...items: Bytes[]): Bytes => concat(head(4, items.length), ...items);
const map = (fields: Readonly<Record<string, Bytes>>): Bytes => {
  const entries = Object.entries(fields);
  const pairs = entries.flatMap(([name, value]) => [head(3, name.length), utf8(name), value]);
  return concat(head(5, entries.length), ...pairs);
};
/** `value` tagged as CBOR that says it is. */
const described = (value: Bytes): Bytes => concat(Uint8Array.of(0xd9, 0xd9, 0xf7), value);

/** A hash tree, in CBOR, and its root hash. */
interface Tree {
  readonly cbor: Bytes;
  readonly digest: Bytes;
}

const separated = (domain: string): Bytes =>
  concat(Uint8Array.of(domain.length), utf8(domain));

function hashed(kind: string, ...parts: Bytes[]): Bytes {
  return new Uint8Array(sha256(concat(separated(`ic-hashtree-${kind}`), ...parts)));
}

const leaf = (value: Bytes): Tree => ({
  cbor: list(uint(3), blob(value)),
  digest: hashed("leaf", value),
});
const labeled = (label: Bytes, tree: Tree): Tree => ({
  cbor: list(uint(2), blob(label), tree.cbor),
  digest: hashed("labeled", label, tree.digest),
});
const fork = (left: Tree, right: Tree): Tree => ({
  cbor: list(uint(1), left.cbor, right.cbor),
  digest: hashed("fork", left.digest, right.digest),
});

/** The tree with `value` at `path`. */
const at = (path: readonly Bytes[], value: Bytes): Tree =>
  path.reduceRight((tree, label) => labeled(label, tree), leaf(value));

const KEY = "308182301d060d2b0601040182dc7c0503010201060c2b0601040182dc7c05030201036100";

/** A subnet's key. */
class Subnet {
  readonly #secret = bls12_381.shortSignatures.keygen().secretKey;
  readonly der: Bytes = concat(
    new Uint8Array(Buffer.from(KEY, "hex")),
    bls12_381.shortSignatures.getPublicKey(this.#secret).toBytes(),
  );

  /** `tree`, certified. */
  certify(tree: Tree, delegation: Readonly<Record<string, Bytes>> = {}): Bytes {
    const { shortSignatures } = bls12_381;
    const point = shortSignatures.hash(
      concat(separated("ic-state-root"), tree.digest),
      "BLS_SIG_BLS12381G1_XMD:SHA-256_SSWU_RO_NUL_",
    );
    const signature = new Uint8Array(shortSignatures.sign(point, this.#secret).toBytes());
    return described(map({ tree: tree.cbor, signature: blob(signature), ...delegation }));
  }
}

/** Internet Identity's canister. */
const CANISTER = Uint8Array.of(0, 0, 0, 0, 0, 0, 0, 7, 1, 1);
const SUBNET = utf8("subnet");

/** The page: it answers as ICRC-29 and ICRC-34 say, with what `/delegate` gives. */
const PAGE = `<!doctype html><script>
  addEventListener("message", async ({ source, origin, data: { id, method, params } }) => {
    const answer = (rest) => source.postMessage({ jsonrpc: "2.0", id, ...rest }, origin);
    if (method === "icrc29_status") return answer({ result: "ready" });
    if (method !== "icrc34_delegation") return;
    const body = JSON.stringify({ ...params, origin, how: location.search });
    const answered = await fetch("/delegate", { method: "POST", body });
    answer(await answered.json());
  });
</script>`;

/** What the page asks for. */
interface Asked {
  readonly publicKey: string;
  readonly maxTimeToLive: string;
  readonly icrc95DerivationOrigin?: string;
  readonly origin: string;
  readonly how: string;
}

/** An Internet Computer and its Internet Identity, which any user may be of. */
export class InternetComputer implements AsyncDisposable {
  readonly #root = new Subnet();
  readonly #subnet = new Subnet();
  readonly #server: Server;
  /** Where users sign in. */
  url = "";

  private constructor() {
    this.#server = createServer(async (request, response) => {
      if (request.method !== "POST") {
        response.setHeader("content-type", "text/html").end(PAGE);
        return;
      }
      response.end(JSON.stringify(await this.#answer((await json(request)) as Asked)));
    });
  }

  static async start(): Promise<InternetComputer> {
    const made = new InternetComputer();
    await new Promise<void>((resolve) => made.#server.listen(0, "127.0.0.1", resolve));
    const { port } = made.#server.address() as AddressInfo;
    made.url = `http://localhost:${port}/authorize`;
    return made;
  }

  /** Its root key's DER in hex, as a node is told of it. */
  get rootKey(): string {
    return hex(this.#root.der);
  }

  /** The key that names the user at `origin`. */
  #userAt(origin: string): Bytes {
    const seed = new Uint8Array(sha256(utf8(origin)));
    const bits = concat(Uint8Array.of(0, CANISTER.length), CANISTER, seed);
    const algorithm = new Uint8Array(Buffer.from("300c060a2b0601040183b8430102", "hex"));
    const info = concat(algorithm, Uint8Array.of(0x03, bits.length), bits);
    return concat(Uint8Array.of(0x30, info.length), info);
  }

  /** The principal of the user at `origin`. */
  principalAt(origin: string): string {
    return principalOfDer(this.#userAt(origin));
  }

  /** The canister's signature on `payload`, for the user at `origin`. */
  #sign(origin: string, payload: Bytes): Bytes {
    const seed = new Uint8Array(sha256(sha256(utf8(origin))));
    const tree = at([utf8("sig"), seed, new Uint8Array(sha256(payload))], new Uint8Array());
    const range = described(list(list(blob(CANISTER), blob(CANISTER))));
    const vouching = this.#root.certify(
      fork(
        at([utf8("canister_ranges"), SUBNET, CANISTER], range),
        labeled(
          utf8("subnet"),
          labeled(
            SUBNET,
            fork(
              at([utf8("public_key")], this.#subnet.der),
              at([utf8("type")], utf8("application")),
            ),
          ),
        ),
      ),
    );
    const certificate = this.#subnet.certify(
      at([utf8("canister"), CANISTER, utf8("certified_data")], tree.digest),
      { delegation: map({ subnet_id: blob(SUBNET), certificate: blob(vouching) }) },
    );
    return described(map({ certificate: blob(certificate), tree: tree.cbor }));
  }

  /** What it answers who asks: the user signs in, and says yes. */
  async #answer(asked: Asked): Promise<object> {
    if (asked.how === "?refuse") {
      return { error: { code: 3001, message: "Action aborted" } };
    }
    const origin = asked.icrc95DerivationOrigin ?? asked.origin;
    const expiration = BigInt(Date.now()) * 1_000_000n + BigInt(asked.maxTimeToLive);
    const session = keyOf(new Uint8Array(Buffer.from(asked.publicKey, "base64")));
    const hop = (key: PublicKey, signature: Bytes): Hop => ({
      delegation: { pubkey: base64(spki(key)), expiration: String(expiration) },
      signature: base64(signature),
    });
    const hops: Hop[] = [];
    if (asked.how === "?through") {
      const kind = { name: "ECDSA", namedCurve: "P-256", hash: "SHA-256" } as const;
      const pair = await crypto.subtle.generateKey(kind, false, ["sign", "verify"]);
      const own = keyOf(new Uint8Array(await crypto.subtle.exportKey("spki", pair.publicKey)));
      const onward = await crypto.subtle.sign(
        kind,
        pair.privateKey,
        delegationOf(session, expiration),
      );
      hops.push(hop(own, this.#sign(origin, delegationOf(own, expiration))));
      hops.push(hop(session, new Uint8Array(onward)));
    } else {
      hops.push(hop(session, this.#sign(origin, delegationOf(session, expiration))));
    }
    const result: Delegated = {
      publicKey: base64(this.#userAt(origin)),
      signerDelegation: hops,
    };
    return { result };
  }

  async [Symbol.asyncDispose](): Promise<void> {
    this.#server.closeAllConnections();
    await new Promise((resolve) => this.#server.close(resolve));
  }
}
