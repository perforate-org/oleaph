/// <reference path="./host.d.ts" />

/** The buckets and objects of the namespace (Oleaph Storage), as an app reaches them. */

import * as objectsHost from "oleaph:db/objects@0.1.0";
import type { Object as Told } from "oleaph:db/objects@0.1.0";

import { hosted } from "./build.ts";
import { asking, Refused } from "./refused.ts";

const host = hosted(objectsHost);

/** What the catalog says of an object. */
export type StoredObject = {
  /** The length of its body in bytes. */
  readonly size: bigint;
  readonly contentType: string;
  /** Its `ETag`, quoted as HTTP gives it. */
  readonly etag: string;
  /** The metadata it was put with, by name, the names in lowercase. */
  readonly metadata: Readonly<Record<string, string>>;
  /** When it was put, in milliseconds since the Unix epoch. */
  readonly created: bigint;
};

/** What a put puts beside a body. */
export type Upload = {
  /** The body's type: `application/octet-stream` unless given. */
  readonly contentType?: string;
  readonly metadata?: Readonly<Record<string, string>>;
  /** Whether to put it only where the key holds no object: `exists` is refused then. */
  readonly ifAbsent?: boolean;
};

/** Which objects to list. */
export type Listing = {
  /** What their keys begin with: any, unless given. */
  readonly prefix?: string;
  /** The key they come after: the first on, unless given. */
  readonly after?: string;
  /** The most of them: 1000, which is the most there may be, unless given. */
  readonly limit?: number;
};

/** What a voucher lets its holder do. */
export type Voucher = {
  /** What the keys it reaches begin with: a whole key, to reach one object. */
  readonly prefix: string;
  /** `write` puts objects, and reads them. */
  readonly access: "read" | "write";
  /** The moment it ends, in milliseconds since the Unix epoch. */
  readonly until: bigint;
  /** The principal who must sign the request too: whoever knows the secret, unless given. */
  readonly holder?: Uint8Array;
};

/** The most objects one call lists. */
const MOST_LISTED = 1000;

function stored({ size, contentType, etag, metadata, created }: Told): StoredObject {
  return { size, contentType, etag, metadata: Object.fromEntries(metadata), created };
}

/** A bucket of the namespace's objects: `db.bucket` names one. */
export class Bucket {
  readonly name: string;

  constructor(name: string) {
    this.name = name;
  }

  /** Makes the bucket, the app's own: no other app, and no S3 client, reaches it. */
  create(): void {
    asking(() => host.create(this.name));
  }

  /** What the catalog says of the object at `key`, if there is one. */
  head(key: string): StoredObject | undefined {
    return held(() => stored(host.head(this.name, key)));
  }

  /** The body of the object at `key`, if there is one: at most 16 KiB. */
  get(key: string): Uint8Array | undefined {
    return held(() => host.read(this.name, key));
  }

  /** Puts `body`, at most 16 KiB, at `key`: what the catalog says of it now. */
  put(key: string, body: Uint8Array, { contentType, metadata, ifAbsent }: Upload = {}): StoredObject {
    const upload = {
      body,
      contentType: contentType ?? "application/octet-stream",
      metadata: Object.entries(metadata ?? {}),
    };
    return stored(asking(() => host.put(this.name, key, upload, ifAbsent ? "absent" : "always")));
  }

  /** Deletes the object at `key`, if there is one. */
  delete(key: string): void {
    asking(() => host.delete(this.name, key));
  }

  /** The objects `listing` asks for, by their keys, in order. */
  list({ prefix = "", after = "", limit = MOST_LISTED }: Listing = {}): Array<[string, StoredObject]> {
    const listed = asking(() => host.list(this.name, prefix, after, limit));
    return listed.map(([key, told]) => [key, stored(told)]);
  }

  /**
   * Records `voucher` by `id`, in place of any voucher by it, so that a page
   * reads or puts objects of any size at `/_objects/<bucket>/<key>`. The page
   * makes the id and its secret with `newVoucher` of `@oleaph/signer`, and
   * tells the app the id alone.
   */
  vouch(id: Uint8Array, { prefix, access, until, holder }: Voucher): void {
    const held = holder === undefined ? { tag: "bearer" as const } : { tag: "principal" as const, val: holder };
    asking(() => host.vouch(this.name, id, { prefix, access, until, holder: held }));
  }

  /** Revokes the voucher `id`, if the bucket holds one. */
  revoke(id: Uint8Array): void {
    asking(() => host.revoke(this.name, id));
  }

  /**
   * Opens the object at `key` to anyone, to read, until `until`, in
   * milliseconds since the Unix epoch. A key opened before it holds an
   * object opens it as it comes.
   */
  open(key: string, until: bigint): void {
    asking(() => host.open(this.name, key, until));
  }

  /** Closes the object at `key`, if `open` opened it. */
  close(key: string): void {
    asking(() => host.close(this.name, key));
  }
}

/** What `ask` answers of an object, or nothing if there is no such object. */
function held<T>(ask: () => T): T | undefined {
  try {
    return asking(ask);
  } catch (error) {
    if (error instanceof Refused && error.refusal === "no-such-key") {
      return undefined;
    }
    throw error;
  }
}

/**
 * The bucket called `name`. Its namespace grants the app its objects with
 * `write:objects/`, or `read:objects/` if it only reads them.
 */
export function bucket(name: string): Bucket {
  return new Bucket(name);
}
