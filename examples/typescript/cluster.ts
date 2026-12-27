// The cluster that `examples/node.sh` runs.

import { readFileSync } from "node:fs";
import { connect, type Cluster } from "@oleaph/client";

const kept = new URL("../.cluster/", import.meta.url).pathname;

/** Joins the cluster as the client its node lets in. */
export function join(): Promise<Cluster> {
  // Of each node: its number, its address, and the public key it is known by.
  const peers = [readFileSync(`${kept}peer`, "utf8").trim()];
  return connect({ keyDir: `${kept}client`, peers });
}
