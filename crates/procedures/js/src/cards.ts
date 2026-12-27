/**
 * The cards an app gives of its procedures: what each reads and takes, so
 * a reader may pick one without reading its code.
 */

import type { TypedMap } from "@oleaph/data";

/** What an argument holds. */
export type Kind = "text" | "integer" | "boolean" | "bytes";

/** An argument a procedure takes. */
export type Parameter = { name: string; description: string; kind: Kind; required: boolean };

/** A card, as the `oleaph:db` world says one. */
export type Said = {
  name: string;
  description: string;
  access: "query" | "update";
  prefixes: Uint8Array[];
  parameters: Parameter[];
  results: string[];
};

/** A card of one procedure, built a part at a time. */
export class Card {
  readonly #said: Said;

  private constructor(name: string, description: string, access: Said["access"]) {
    this.#said = { name, description, access, prefixes: [], parameters: [], results: [] };
  }

  /** The card of a query: a procedure that only reads. */
  static query(name: string, description: string): Card {
    return new Card(name, description, "query");
  }

  /** The card of an update: a procedure that may write. */
  static update(name: string, description: string): Card {
    return new Card(name, description, "update");
  }

  /** It reads `map`. */
  reads<K, V>(map: TypedMap<K, V>): Card {
    this.#said.prefixes.push(map.prefix);
    return this;
  }

  /** It takes the argument `name`, which every call gives. */
  takes(name: string, kind: Kind, description: string): Card {
    this.#said.parameters.push({ name, description, kind, required: true });
    return this;
  }

  /** It takes the argument `name`, which a call may leave out. */
  mayTake(name: string, kind: Kind, description: string): Card {
    this.#said.parameters.push({ name, description, kind, required: false });
    return this;
  }

  /** It answers with the fields `names`. */
  answers(...names: string[]): Card {
    this.#said.results.push(...names);
    return this;
  }

  /** The card as the world says it. */
  said(): Said {
    const said = this.#said;
    return {
      ...said,
      prefixes: said.prefixes.map((prefix) => prefix.slice()),
      parameters: said.parameters.map((parameter) => ({ ...parameter })),
      results: [...said.results],
    };
  }
}
