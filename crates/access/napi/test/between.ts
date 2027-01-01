/** A proxy that breaks what goes through it. */

import { connect as dial, createServer, type Server, type Socket } from "node:net";

/** What is between a program and a node, and cuts their connections. */
export class Between {
  readonly #server: Server;
  readonly #sockets = new Set<Socket>();
  /** Whether connections are cut instead of passing on what the node answers. */
  deaf = false;
  readonly origin: string;

  private constructor(server: Server, port: number) {
    this.#server = server;
    this.origin = `http://127.0.0.1:${port}`;
  }

  static async to(origin: string): Promise<Between> {
    const server = createServer();
    await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
    const between = new Between(server, (server.address() as { port: number }).port);
    server.on("connection", (near) => between.#join(near, Number(new URL(origin).port)));
    return between;
  }

  #join(near: Socket, port: number): void {
    const far = dial(port, "127.0.0.1");
    for (const [one, other] of [[near, far], [far, near]] as const) {
      this.#sockets.add(one);
      one.on("error", () => {});
      one.on("close", () => {
        this.#sockets.delete(one);
        other.destroy();
      });
    }
    near.on("data", (asked) => far.write(asked));
    far.on("data", (told) => (this.deaf ? this.cut() : near.write(told)));
  }

  /** Cuts the connections there are. */
  cut(): void {
    this.#sockets.forEach((socket) => socket.destroy());
  }

  close(): void {
    this.cut();
    this.#server.close();
  }
}
