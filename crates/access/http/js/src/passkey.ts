/**
 * Passkeys: the user signs in once, and the passkey lets a session key
 * sign for its principal until a time, on this device alone.
 */

import { sha256 } from "@noble/hashes/sha2.js";

import { type Bytes, concat, prefixed, u64, utf8 } from "./bytes.ts";
import { SessionKey } from "./key.ts";
import { type Algorithm, type PublicKey, encodeKey, ofSpki, principalOf, spki, tagged } from "./public.ts";
import { Signer } from "./signer.ts";

/** COSE's numbers for the algorithms. */
const COSE: Readonly<Record<Algorithm, number>> = {
  "ecdsa-p256": -7,
  "ml-dsa-65": -49,
  "ml-dsa-87": -50,
};

/** The tag of a chain that starts at a passkey's key. */
const ROOT_PASSKEY = 2;

/** `number` in unsigned LEB128. */
function leb128(number: bigint): Bytes {
  const bytes: number[] = [];
  let rest = number;
  for (; rest >= 0x80n; rest >>= 7n) {
    bytes.push(Number(rest & 0x7fn) | 0x80);
  }
  return Uint8Array.of(...bytes, Number(rest));
}

/**
 * What a key signs to let `session` speak for it until `expiration`, in
 * nanoseconds since the Unix epoch: an Internet Computer delegation, its
 * domain separator and the hash of the map `{pubkey, expiration}`.
 */
export function delegationOf(session: PublicKey, expiration: bigint): Bytes {
  // The map's fields go in the order of their names' hashes.
  const fields = concat(
    sha256(utf8("expiration")),
    sha256(leb128(expiration)),
    sha256(utf8("pubkey")),
    sha256(spki(session)),
  );
  const domain = utf8("\x1Aic-request-auth-delegation");
  return concat(domain, sha256(fields));
}

/** What a passkey is asked to sign to do so: the SHA-256 of the delegation. */
export function challengeOf(session: PublicKey, expiration: bigint): Bytes {
  return new Uint8Array(sha256(delegationOf(session, expiration)));
}

/** The number a DER integer `der` holds, in 32 bytes. */
function scalar(der: Uint8Array): Bytes {
  const digits = der[0] === 0 ? der.slice(1) : der;
  return concat(new Uint8Array(32 - digits.length), digits);
}

/** An ECDSA signature as `r | s`, of `der`, `30 len 02 len r 02 len s`. */
function rawEcdsa(der: Uint8Array): Bytes {
  const s = 4 + (der[3] ?? 0);
  return concat(scalar(der.subarray(4, s)), scalar(der.subarray(s + 2)));
}

function bytesOf(source: ArrayBuffer): Bytes {
  return new Uint8Array(source);
}

/** What the browser's passkey dialog gave back, or why it gave nothing. */
function credentialOf(credential: Credential | null): PublicKeyCredential {
  if (!(credential instanceof PublicKeyCredential)) {
    throw new DOMException("no passkey was chosen", "NotAllowedError");
  }
  return credential;
}

/** How to make a passkey. */
export interface Creating {
  /** What the user sees it is for: the site. */
  readonly site: string;
  /** What the user sees it is of: their name. */
  readonly user: string;
  /**
   * The algorithms its key may be of, the preferred first: unless given,
   * those that stand against a quantum computer, as nodes ask. Few
   * authenticators sign with those yet; `"ecdsa-p256"`, which all do, is for
   * apps on nodes run with `--http-callers classical`.
   */
  readonly algorithms?: readonly Algorithm[];
}

/**
 * A passkey of the user's.
 *
 * A browser tells a passkey's public key only as it is made, so an app
 * keeps `id` and `key` for the user's other devices: neither is secret.
 */
export class Passkey {
  readonly id: Bytes;
  readonly key: PublicKey;

  /** The passkey called `id` whose public key is `key`, as an app kept them. */
  constructor(id: Bytes, key: PublicKey) {
    this.id = id;
    this.key = key;
  }

  /** Whom it signs in as. */
  get principal(): string {
    return principalOf(this.key);
  }

  /** Asks the user to make one. */
  static async create({
    site,
    user,
    algorithms = ["ml-dsa-65", "ml-dsa-87"],
  }: Creating): Promise<Passkey> {
    const created = await navigator.credentials.create({
      publicKey: {
        rp: { name: site },
        user: { id: crypto.getRandomValues(new Uint8Array(32)), name: user, displayName: user },
        // Nothing checks how it was made: it speaks for no one before it signs in.
        challenge: crypto.getRandomValues(new Uint8Array(32)),
        pubKeyCredParams: algorithms.map((each) => ({ type: "public-key", alg: COSE[each] })),
        authenticatorSelection: { residentKey: "required", userVerification: "preferred" },
      },
    });
    const { rawId, response } = credentialOf(created);
    const attested = response as AuthenticatorAttestationResponse;
    const made = attested.getPublicKeyAlgorithm();
    const algorithm = algorithms.find((each) => COSE[each] === made);
    const der = attested.getPublicKey();
    if (algorithm === undefined || der === null) {
      throw new DOMException("the browser does not tell the passkey's key", "NotSupportedError");
    }
    return new Passkey(bytesOf(rawId), ofSpki(algorithm, bytesOf(der)));
  }

  /**
   * Asks the user to sign in with it: whoever signs as its principal for
   * `milliseconds`, a day unless given.
   */
  async signIn(milliseconds = DAY): Promise<Signer> {
    return signedInFor(milliseconds, [this.id], async () => this.key);
  }

  /**
   * Asks the user to sign in with any passkey of theirs for this site, as
   * [`Passkey.signIn`] does. `keyOf` tells the public key of the one that a browser
   * calls `id`, as the app kept it.
   */
  static async choose(
    keyOf: (id: Bytes) => Promise<PublicKey | undefined>,
    milliseconds = DAY,
  ): Promise<Signer> {
    return signedInFor(milliseconds, [], keyOf);
  }
}

/** How long a sign-in lasts, unless an app says: a day. */
const DAY = 24 * 60 * 60 * 1000;

/** Has one of the passkeys `ids`, or any if none is named, let a new session key sign. */
async function signedInFor(
  milliseconds: number,
  ids: readonly Bytes[],
  keyOf: (id: Bytes) => Promise<PublicKey | undefined>,
): Promise<Signer> {
  const session = await SessionKey.generate();
  const expires = Date.now() + milliseconds;
  const expiration = BigInt(expires) * 1_000_000n;
  const got = credentialOf(
    await navigator.credentials.get({
      publicKey: {
        challenge: challengeOf(session.public, expiration),
        allowCredentials: ids.map((id) => ({ type: "public-key", id })),
        userVerification: "preferred",
      },
    }),
  );
  const key = await keyOf(bytesOf(got.rawId));
  if (key === undefined) {
    throw new DOMException("nobody knows this passkey", "NotFoundError");
  }
  const response = got.response as AuthenticatorAssertionResponse;
  const { algorithm } = key;
  const signature = bytesOf(response.signature);
  const chain = concat(
    Uint8Array.of(ROOT_PASSKEY),
    encodeKey(key),
    encodeKey(session.public),
    u64(expiration),
    prefixed(bytesOf(response.authenticatorData)),
    prefixed(bytesOf(response.clientDataJSON)),
    tagged(algorithm, algorithm === "ecdsa-p256" ? rawEcdsa(signature) : signature),
    // No delegations after it.
    new Uint8Array(4),
  );
  return new Signer({ principal: principalOf(key), chain, session, expires });
}
