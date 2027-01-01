/** The client's WebAssembly where a module of it is imported, as at Cloudflare's edge. */

import { initSync } from "../../../web/oleaph_web_client.js";
import module from "../../../web/oleaph_web_client_bg.wasm";

/** Has it ready, once. */
export async function load(): Promise<void> {
  // At once: no request is to wait for what another began.
  initSync({ module });
}
