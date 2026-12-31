// Icebow's webhook relay, on Cloudflare Workers + SQLite Durable Objects.
//
// External services POST /<inbox>/<token>. The payload and filtered headers are sealed at once
// for the inbox's X25519 public key and held until the host acknowledges storing them over a
// hibernating WebSocket on GET /v1/inbox/<inbox>.

import { DurableObject } from "cloudflare:workers";
import { InboxController, handleWorkerFetch } from "./protocol.js";

export default {
  async fetch(request, env) {
    return handleWorkerFetch(request, env);
  },
};

export class Inbox extends DurableObject {
  constructor(ctx, env) {
    super(ctx, env);
    this.controller = new InboxController({
      env,
      now: () => Date.now(),
      sqlExec: (sql, ...params) => this.ctx.storage.sql.exec(sql, ...params).toArray(),
      getAlarm: () => this.ctx.storage.getAlarm(),
      setAlarm: (ms) => this.ctx.storage.setAlarm(ms),
      deleteAlarm: () => this.ctx.storage.deleteAlarm(),
      deleteAll: () => this.ctx.storage.deleteAll(),
      getWebSockets: () => this.ctx.getWebSockets(),
      acceptWebSocket: (ws) => this.ctx.acceptWebSocket(ws),
      createWebSocketPair: () => {
        const pair = new WebSocketPair();
        return { client: pair[0], server: pair[1] };
      },
      websocketResponse: (client) => new Response(null, { status: 101, webSocket: client }),
    });
  }

  async fetch(request) {
    return this.controller.handleFetch(request);
  }

  async deliver(payload) {
    return this.controller.deliver(payload);
  }

  async webSocketMessage(ws, message) {
    await this.controller.handleWebSocketMessage(ws, message);
  }

  async webSocketClose(ws, code, reason) {
    this.controller.handleWebSocketClose(ws, code, reason);
  }

  async webSocketError(ws) {
    this.controller.handleWebSocketClose(ws, 1000, "");
  }

  async alarm() {
    await this.controller.handleAlarm();
  }
}
