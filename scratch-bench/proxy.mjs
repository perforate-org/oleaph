// proxy.mjs: 127.0.0.1:9001.. go to the nodes in HOSTS, for what signs for 127.0.0.1.
import net from "node:net";
process.env.HOSTS.split(",").forEach((host, i) => net.createServer((from) => {
  const to = net.connect(9001 + i, host); from.pipe(to).pipe(from);
  from.on("error", () => to.destroy()); to.on("error", () => from.destroy());
}).listen(9001 + i, "127.0.0.1"));
