/** Keeps who is signed in from one visit to the next, in the browser's IndexedDB. */

import type { Bytes } from "./bytes.ts";
import { type Secret, SessionKey } from "./key.ts";
import { Signer } from "./signer.ts";

const STORE = "signers";

/** A [`Signer`], as it is kept. */
interface Kept {
  readonly principal: string;
  readonly chain: Bytes;
  readonly publicKey: Bytes;
  readonly secret: Secret;
  readonly expires: number | undefined;
}

function settled<Result>(request: IDBRequest<Result>): Promise<Result> {
  return new Promise((resolve, reject) => {
    request.addEventListener("success", () => resolve(request.result));
    request.addEventListener("error", () => reject(request.error));
  });
}

/** Does `act` with what is kept, and answers once it is written. */
async function kept<Result>(
  mode: IDBTransactionMode,
  act: (store: IDBObjectStore) => IDBRequest<Result>,
): Promise<Result> {
  const opening = indexedDB.open("oleaph-signer", 1);
  opening.addEventListener("upgradeneeded", () => opening.result.createObjectStore(STORE));
  const database = await settled(opening);
  try {
    const transaction = database.transaction(STORE, mode);
    const done = new Promise<void>((resolve, reject) => {
      transaction.addEventListener("complete", () => resolve());
      transaction.addEventListener("abort", () => reject(transaction.error));
    });
    const [result] = await Promise.all([settled(act(transaction.objectStore(STORE))), done]);
    return result;
  } finally {
    database.close();
  }
}

/** Keeps `signer` as `name`, in place of any kept so. */
export async function keep(name: string, signer: Signer): Promise<void> {
  const { principal, chain, session, expires } = signer.speaking;
  const { secret } = session;
  const kin: Kept = { principal, chain, publicKey: session.public.bytes, secret, expires };
  await kept("readwrite", (store) => store.put(kin, name));
}

/** The signer kept as `name`, unless there is none or its session ended. */
export async function recall(name: string): Promise<Signer | undefined> {
  const found = await kept<Kept | undefined>("readonly", (store) => store.get(name));
  if (found === undefined) {
    return undefined;
  }
  const { principal, chain, publicKey, secret, expires } = found;
  const session = new SessionKey(publicKey, secret);
  if (expires === undefined) {
    return new Signer({ principal, chain, session });
  }
  return expires > Date.now() ? new Signer({ principal, chain, session, expires }) : undefined;
}

/** Forgets the signer kept as `name`, as signing out does. */
export async function forget(name: string): Promise<void> {
  await kept("readwrite", (store) => store.delete(name));
}
