/**
 * What the calls of a space tell OpenTelemetry of: a span for each, and how long
 * it took. A program that sets no SDK up has nothing to do with it: the API that
 * this uses does nothing then.
 *
 * What they say is what the conventions for database clients ask for:
 * <https://opentelemetry.io/docs/specs/semconv/db/database-spans/>.
 */

import {
  type Attributes,
  type Histogram,
  metrics,
  SpanKind,
  SpanStatusCode,
  trace,
  type Tracer,
} from "@opentelemetry/api";
import type { TypedMap } from "@oleaph/data";
import { asks } from "@oleaph/data/wire";

import type { Calls } from "./calls.ts";
import { OleaphError } from "./error.ts";
import type { Answer } from "./frame.ts";
import type { CallOptions } from "./options.ts";

const NAME = "@oleaph/client";

/** Where a call that is a round trip lies between, in seconds. */
const SECONDS = [0.001, 0.005, 0.01, 0.05, 0.1, 0.5, 1, 5, 10];

/** A call, as the program makes it. */
export type Call = {
  /** The method that it calls. */
  readonly operation: string;
  /** @internal The map that it is about, where it is about one. */
  readonly map?: Pick<TypedMap<unknown, unknown>, "label">;
  /** How many writes it applies together, where it may apply several. */
  readonly writes?: number;
  /** The frame that asks a graph. */
  readonly frame?: Uint8Array;
};

/** The calls of a cluster that are made in the space named `space`. */
export class Traced {
  /** The same calls, which nothing is told of. */
  readonly calls: Calls;
  readonly #space: string;
  readonly #tracer: Tracer;
  readonly #durations: Histogram;

  constructor(calls: Calls, space: string) {
    this.calls = calls;
    this.#space = space;
    this.#tracer = trace.getTracer(NAME);
    this.#durations = metrics.getMeter(NAME).createHistogram("db.client.operation.duration", {
      description: "Duration of database client operations.",
      unit: "s",
      advice: { explicitBucketBoundaries: SECONDS },
    });
  }

  /** What answers `call`, which `begin` makes, as {@link Calls.answer} has it. */
  answer(
    call: Call,
    begin: (id: number) => void,
    options?: CallOptions,
  ): Promise<Uint8Array | undefined> {
    return this.run(call, () => this.calls.answer(begin, options));
  }

  /** The frame that answers `call`, which `begin` makes. */
  read(call: Call, begin: (id: number) => void, options?: CallOptions): Promise<Answer> {
    return this.run(call, () => this.calls.read(begin, options));
  }

  /** The frame that answers what `frame` asks of a graph, which `begin` makes. */
  ask(frame: Uint8Array, begin: (id: number) => void, options?: CallOptions): Promise<Answer> {
    return this.read({ operation: asks.operation(frame), frame }, begin, options);
  }

  /** What `work` ends with, which is all that `call` does. */
  run<T>(call: Call, work: () => Promise<T>): Promise<T> {
    const { operation, map, frame, writes = 1 } = call;
    const about = map?.label;
    const attributes: Attributes = {
      "db.system.name": "oleaph",
      "db.namespace": this.#space,
      "db.operation.name": operation,
    };
    if (about !== undefined) {
      attributes["db.collection.name"] = about;
    }
    const options = { kind: SpanKind.CLIENT, attributes };
    return this.#tracer.startActiveSpan(`${operation} ${about ?? this.#space}`, options, async (span) => {
      if (span.isRecording()) {
        const query = frame && asks.query(frame);
        const shape = query && this.calls.shape(operation, query);
        if (shape !== undefined) {
          span.setAttribute("db.query.text", shape);
        }
        if (writes !== 1) {
          span.setAttribute("db.operation.batch.size", writes);
        }
      }
      const began = performance.now();
      try {
        return await work();
      } catch (error) {
        // Its message may tell what the database holds, so it is not said.
        const failed = failure(error);
        Object.assign(attributes, failed);
        span.setAttributes(failed).setStatus({ code: SpanStatusCode.ERROR });
        throw error;
      } finally {
        this.#durations.record((performance.now() - began) / 1000, attributes);
        span.end();
      }
    });
  }
}

/** What failed, as few words as tell one kind of failure from another. */
function failure(error: unknown): Attributes {
  if (error instanceof OleaphError) {
    return { "error.type": error.code, "db.response.status_code": error.code };
  }
  return { "error.type": error instanceof Error || error instanceof DOMException ? error.name : "_OTHER" };
}
