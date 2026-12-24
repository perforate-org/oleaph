/** A call of one of an app's procedures, and how a procedure fails. */

import type { ValueType } from "@oleaph/data";

/** Why a procedure failed: the caller gets `message` as the call's error. */
export class Failed extends Error {
  constructor(message: string) {
    super(message);
    this.name = "Failed";
  }
}

const fromUtf8 = new TextDecoder("utf-8", { fatal: true });

/** A call: the procedure it names, the prefixes it declares and its arguments. */
export class Call {
  /** The procedure's name. */
  readonly name: string;
  /** The key prefixes the call declares. */
  readonly prefixes: readonly Uint8Array[];
  /** Its arguments. */
  readonly args: readonly Uint8Array[];

  constructor(name: string, prefixes: Uint8Array[], args: Uint8Array[]) {
    this.name = name;
    this.prefixes = prefixes;
    this.args = args;
  }

  /** The argument at `index`. */
  arg(index: number): Uint8Array {
    const arg = this.args[index];
    if (arg === undefined) {
      throw new Failed(`no argument ${index}`);
    }
    return arg;
  }

  /** The argument at `index`, as text. */
  text(index: number): string {
    try {
      return fromUtf8.decode(this.arg(index));
    } catch (error) {
      if (error instanceof Failed) throw error;
      throw new Failed(`argument ${index} is not text`);
    }
  }

  /** The argument at `index`, read as `type`. */
  value<T>(index: number, type: ValueType<T>): T {
    return type.value.fromBytes(this.arg(index));
  }
}
