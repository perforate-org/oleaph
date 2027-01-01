/** The client's WebAssembly where it is fetched, as in a page. */

import init from "../../../web/oleaph_web_client.js";

/** Has it ready, once. */
export async function load(): Promise<void> {
  // The module finds the file by its own URL, which bundlers know how to follow.
  await init();
}
