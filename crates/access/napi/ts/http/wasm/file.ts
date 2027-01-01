/** The client's WebAssembly where it is a file, as in Node.js. */

import { readFile } from "node:fs/promises";

import init from "../../../web/oleaph_web_client.js";

/** Has it ready, once. */
export async function load(): Promise<void> {
  const file = new URL("../../../web/oleaph_web_client_bg.wasm", import.meta.url);
  await init({ module_or_path: readFile(file) });
}
