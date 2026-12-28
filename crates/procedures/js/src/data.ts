// An app that checks its types needs those of the host too.
/// <reference path="./host.d.ts" />

/** The app's word on its data, and which format it is to write. */

import * as formatsHost from "oleaph:db/formats@0.1.0";
import * as keysHost from "oleaph:db/keys@0.1.0";

import type { JsonValue } from "@oleaph/data";
import { hosted } from "./build.ts";
import { type Data, define } from "./migrations.ts";
import { asking } from "./refused.ts";

const formats = hosted(formatsHost);
const keys = hosted(keysHost);

/** The format the app is to write: each call has an instance of its own. */
let asked: number | undefined;

/** The number of the format that the app is to write. */
export function writing(): number {
  asked ??= asking(() => formats.writing()) ?? Infinity;
  return asked;
}

/**
 * Says what the app's data is. Do so once, while the app loads, where every
 * call finds it.
 */
export function defineData<Config = JsonValue | undefined>(data: Data<Config>): void {
  define(data, { writing, put: (key, value) => void asking(() => keys.put(key, value)) });
}
