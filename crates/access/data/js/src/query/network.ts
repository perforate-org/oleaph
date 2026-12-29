/** Addresses of the Internet, and the networks they are in. */

/** How many bytes an address of each version has, by the byte that says which. */
const LENGTHS: { readonly [version: number]: number } = { 4: 4, 6: 16 };

/** An address, and how many of its first bits name its network. */
abstract class Block {
  /** As PostgreSQL shows it. */
  abstract readonly text: string;

  /** The bytes of the address, 4 or 16. */
  readonly address: Uint8Array;
  readonly bits: number;

  protected constructor(address: Uint8Array, bits: number) {
    if (!Object.values(LENGTHS).includes(address.length)) {
      throw new RangeError(`an address has 4 or 16 bytes, not ${address.length}`);
    }
    if (!Number.isInteger(bits) || bits < 0 || bits > address.length * 8) {
      throw new RangeError(`no network is named by ${bits} bits`);
    }
    this.address = address.slice();
    this.bits = bits;
  }

  /** How it lies: the bits, the version, and the address. */
  toBytes(): Uint8Array {
    const version = this.address.length === LENGTHS[4] ? 4 : 6;
    return Uint8Array.of(this.bits, version, ...this.address);
  }

  /** Whether `other` is the same: two objects of one address are not `===`. */
  equals(other: this): boolean {
    return this.text === other.text;
  }

  toString(): string {
    return this.text;
  }

  toJSON(): string {
    return this.text;
  }
}

/** An address in a network, which a column of the type `inet` keeps. */
export class Inet extends Block {
  /** With the bits that name its network, if these are not all. */
  readonly text: string;

  constructor(address: Uint8Array, bits: number = address.length * 8) {
    super(address, bits);
    const shown = show(this.address);
    this.text = bits === address.length * 8 ? shown : `${shown}/${bits}`;
  }

  /** The one that `text` writes: `10.1.2.3`, `10.1.2.3/8`, `2001:db8::1`. */
  static parse(text: string): Inet {
    return new Inet(...parse(text));
  }
}

/** A network, which a column of the type `cidr` keeps. */
export class Cidr extends Block {
  readonly text: string;

  /** Fails where `address` has a bit past those that name the network. */
  constructor(address: Uint8Array, bits: number = address.length * 8) {
    super(address, bits);
    this.text = `${show(this.address)}/${bits}`;
    const isSet = (byte: number, at: number) =>
      (byte & (0xff >> Math.min(Math.max(bits - 8 * at, 0), 8))) !== 0;
    if (this.address.some(isSet)) {
      throw new RangeError(`${this.text} has bits set past those of its network`);
    }
  }

  /** The one that `text` writes: `10.0.0.0/8`, `2001:db8::/32`. */
  static parse(text: string): Cidr {
    return new Cidr(...parse(text));
  }
}

/** The address and the bits that `next` gives the bytes of. */
export function readBlock(next: () => number): [Uint8Array, number] {
  const bits = next();
  const version = next();
  const length = LENGTHS[version];
  if (length === undefined) throw new RangeError(`no address is of version ${version}`);
  return [Uint8Array.from({ length }, next), bits];
}

function show(address: Uint8Array): string {
  if (address.length === LENGTHS[4]) return address.join(".");
  const groups = Array.from(
    { length: 8 },
    (_, at) => ((address[2 * at] ?? 0) << 8) | (address[2 * at + 1] ?? 0),
  );
  if (groups.slice(0, 5).every((group) => group === 0) && groups[5] === 0xffff) {
    return `::ffff:${address.slice(12).join(".")}`;
  }
  const written = groups.map((group) => group.toString(16)).join(":");
  // The first of the longest runs of two zeros or more is left out.
  const runs = written.match(/(?<![^:])0(?::0)+(?![^:])/g) ?? [];
  const longest = runs.reduce((most, run) => (run.length > most.length ? run : most), "");
  if (longest === "") return written;
  const at = written.search(new RegExp(`(?<![^:])${longest}(?![^:])`));
  const before = written.slice(0, at).replace(/:$/, "");
  return `${before}::${written.slice(at + longest.length).replace(/^:/, "")}`;
}

function parse(text: string): [Uint8Array, number] {
  const [, address = "", bits] = /^([^/]*)(?:\/([0-9]{1,3}))?$/.exec(text) ?? [];
  const bytes = parseFour(address) ?? parseSix(address);
  if (bytes === undefined) throw new RangeError(`${text} is no address`);
  return [Uint8Array.from(bytes), bits === undefined ? bytes.length * 8 : Number(bits)];
}

function parseFour(text: string): number[] | undefined {
  if (!/^[0-9]{1,3}(?:\.[0-9]{1,3}){3}$/.test(text)) return undefined;
  const bytes = text.split(".").map(Number);
  return bytes.every((byte) => byte <= 0xff) ? bytes : undefined;
}

function parseSix(text: string): number[] | undefined {
  const halves = text.split("::");
  const read = halves.map((half, at) => {
    const groups = half === "" ? [] : half.split(":");
    const parsed = groups.map((group, place) => {
      const isLast = at === halves.length - 1 && place === groups.length - 1;
      if (isLast && group.includes(".")) return parseFour(group);
      if (!/^[0-9a-f]{1,4}$/i.test(group)) return undefined;
      const number = parseInt(group, 16);
      return [number >> 8, number & 0xff];
    });
    return parsed.includes(undefined) ? undefined : parsed.flatMap((bytes) => bytes ?? []);
  });
  const [before, after = halves.length === 1 ? [] : undefined] = read;
  if (read.length > 2 || before === undefined || after === undefined) return undefined;
  const missing = 16 - before.length - after.length;
  if (halves.length === 1 ? missing !== 0 : missing < 2) return undefined;
  return [...before, ...Array.from({ length: missing }, () => 0), ...after];
}
