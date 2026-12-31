// The cluster that `examples/node.sh` runs.

import { readFileSync } from "node:fs";
import { connect, type Cluster } from "@oleaph/client";

const kept = new URL("../.cluster/", import.meta.url).pathname;

/** Joins the cluster as the client its node lets in. */
export function join(): Promise<Cluster> {
  const url = readFileSync(`${kept}url`, "utf8").trim();
  return connect(url, { keyDir: `${kept}client` });
}
