import { createHash } from "node:crypto";
import { createServer } from "node:http";

// A Paseo daemon that answers one client socket: hello, then fetch_workspace_request.
// `reply` is the fetch_workspace_response payload, or {"rpc_error": text}. `reply.hosts` maps the
// server ids it routes to, each to one agent or null. Like Paseo, a routed host hides the agent, with no
// error, from a hello that lacks either capability.
export async function paseoFixture(reply) {
  const sockets = new Set();
  const server = createServer();
  server.on("upgrade", (req, socket) => {
    sockets.add(socket);
    socket.on("close", () => sockets.delete(socket)).on("error", () => {});
    const accept = createHash("sha1")
      .update(req.headers["sec-websocket-key"] + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11")
      .digest("base64");
    socket.write(
      `HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${accept}\r\n\r\n`,
    );
    const send = (type, payload) => {
      const data = Buffer.from(JSON.stringify({ type: "session", message: { type, payload } }));
      const head = Buffer.from([0x81, 126, 0, 0]);
      head.writeUInt16BE(data.length, 2);
      const short = Buffer.from([0x81, data.length]);
      socket.write(Buffer.concat([data.length < 126 ? short : head, data]));
    };
    const features = { workspaceLabels: true, ...(reply.hosts && { connectedHosts: true }) };
    let host;
    let shown = false;
    const routed = (type, payload) =>
      send("hosts.route.frame", {
        subscriptionId: "route-1",
        binary: false,
        data: JSON.stringify({ type: "session", message: { type, payload } }),
      });
    const inner = (frame) => {
      if (frame.type === "hello") {
        const { all_providers, projectless_workspaces } = frame.capabilities ?? {};
        shown = all_providers === true && projectless_workspaces === true;
        return routed("status", { status: "server_info" });
      }
      const { type, requestId } = frame.message;
      if (type !== "fetch_agent_request") return socket.destroy();
      const agent = shown ? reply.hosts[host] : null;
      return routed("fetch_agent_response", { requestId, agent, error: null });
    };
    const answer = (frame) => {
      if (frame.type === "hello") return send("status", { status: "server_info", features });
      const { type, requestId, serverId, data } = frame.message;
      if (type === "hosts.route.open.request") {
        if (!Object.hasOwn(reply.hosts ?? {}, serverId))
          return send("rpc_error", { requestId, code: "host_unknown", error: "unknown host" });
        host = serverId;
        return send("hosts.route.open.response", { requestId, routeId: "route-1" });
      }
      if (type === "hosts.route.frame.request") return inner(JSON.parse(data));
      if (type === "hosts.route.close.request") return;
      if (type !== "fetch_workspace_request") return socket.destroy();
      if ("rpc_error" in reply) return send("rpc_error", { requestId, error: reply.rpc_error });
      return send("fetch_workspace_response", { requestId, error: null, ...reply });
    };
    let seen = Buffer.alloc(0);
    socket.on("data", (chunk) => {
      seen = Buffer.concat([seen, chunk]);
      // Client frames are masked: 2 bytes, an optional 2-byte length, a 4-byte mask, the text.
      while (seen.length >= 8) {
        const long = (seen[1] & 127) === 126;
        const size = long ? seen.readUInt16BE(2) : seen[1] & 127;
        const at = long ? 8 : 6;
        if (seen.length < at + size) return;
        if ((seen[0] & 15) !== 1) return socket.end();
        const text = Buffer.from(seen.subarray(at, at + size));
        for (let i = 0; i < size; i++) text[i] ^= seen[at - 4 + (i % 4)];
        seen = seen.subarray(at + size);
        answer(JSON.parse(text.toString("utf8")));
      }
    });
  });
  await new Promise((done) => server.listen(0, "127.0.0.1", done));
  return {
    listen: `127.0.0.1:${server.address().port}`,
    close: () =>
      new Promise((done) => {
        server.close(done);
        for (const socket of sockets) socket.destroy();
      }),
  };
}
