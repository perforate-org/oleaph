// Listens to what each node tells of the strokes.

import type { Audit } from "./audit.ts";
import type { Cluster, Node } from "./cluster.ts";
import type { Crowd, Stroke } from "./crowd.ts";

/** Has `audit` check what every node tells, and `crowd` see what people paint. */
export function follow(cluster: Cluster, audit: Audit, crowd: Crowd): void {
  for (const node of cluster.members) listen(node, (stroke) => audit.told(node.id, stroke));
  listen(cluster.watcher, (stroke) => {
    audit.told(cluster.watcher.id, stroke);
    crowd.heard(stroke);
  });
}

function listen(node: Node, heard: (stroke: Stroke) => void): void {
  const socket = new WebSocket(new URL("live", node.app).href.replace(/^http/, "ws"));
  socket.onmessage = ({ data }) => heard(JSON.parse(String(data)));
  // A failure closes it too. The node may be back soon.
  socket.onerror = () => {};
  socket.onclose = () => setTimeout(() => listen(node, heard), 500);
}
