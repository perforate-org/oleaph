// How a program reaches a space through this node.
import type { Me } from "./api";
import type { Space } from "./spaces";

export interface Step {
  readonly title: string;
  readonly code: string;
}

export interface Link {
  readonly id: string;
  readonly label: string;
  readonly steps: readonly Step[];
}

/** The host a URL names for `addr`: one that listens everywhere is reached at a name the operator knows. */
function reached(addr: string): string {
  return addr.replace(/^(0\.0\.0\.0|\[::\]):/, "<this node>:");
}

/** The links to `space` by the doors that `me` has open. */
export function linksTo(space: Space, me: Me): readonly Link[] {
  const { http, https, redis, postgres } = me.doors;
  const whence =
    space.assurance === "bft" ? `charters: ["${space.name}.charter"]` : `peers: ["${me.id}=${reached(me.peer)}"]`;
  const links: Link[] = [
    {
      id: "ts",
      label: "TypeScript",
      steps: [
        { title: "Install", code: "npm install @oleaph/client" },
        {
          title: "Connect",
          code: `const cluster = await connect({ keyDir: "client", ${whence} });\nconst db = await cluster.namespace("${space.name}");`,
        },
      ],
    },
  ];
  // The Redis door opens on the default space.
  if (redis !== undefined && space.name === "default") {
    const [host, port] = split(reached(redis));
    links.push({ id: "redis", label: "Redis", steps: [{ title: "redis-cli", code: `redis-cli -h ${host} -p ${port}` }] });
  }
  if (postgres !== undefined) {
    const [host, port] = split(reached(postgres));
    links.push({
      id: "postgres",
      label: "PostgreSQL",
      steps: [{ title: "psql", code: `psql "host=${host} port=${port} dbname=${space.name} user=<principal>"` }],
    });
  }
  // A certificate names a host, which the address does not tell.
  const web =
    https !== undefined
      ? `https://<the certificate's host>:${split(https)[1]}`
      : http !== undefined
        ? `http://${reached(http)}`
        : undefined;
  if (web !== undefined) {
    links.push({
      id: "http",
      label: "HTTP",
      steps: [{ title: "Call an app", code: `curl '${web}/${space.name}/<app>/<procedure>?arg=<argument>'` }],
    });
  }
  return links;
}

/** The host and the port of `addr`. */
function split(addr: string): readonly [host: string, port: string] {
  const colon = addr.lastIndexOf(":");
  return [addr.slice(0, colon), addr.slice(colon + 1)];
}
