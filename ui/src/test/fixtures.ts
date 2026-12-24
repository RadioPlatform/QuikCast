import { vi } from "vitest";
import type { Listener, Mount, Relay, Stats } from "../lib/types";

export const session = {
  csrf: "token",
  public_url: null,
  listen_port: 9090,
  tls: false,
  public_listener: true,
};
export const relay = (over: Partial<Relay> = {}): Relay => ({
  mount: "/partner.mp3",
  upstream_count: 1,
  current_upstream: null,
  state: "backoff",
  stopped_reason: null,
  revision: 3,
  connected_since: null,
  connection_age_ms: null,
  retry_in_ms: 12000,
  last_error: "connect_failure",
  last_upstream_status: null,
  failovers_total: 0,
  upstream_failures_total: 5,
  ...over,
});
export const mount = (over: Partial<Mount> = {}): Mount => ({
  path: "/live.mp3",
  dynamic: false,
  fallback: null,
  listener_auth: { type: "none" },
  source: {
    generation: "9007199254740993",
    age_ms: 65000,
    connected_since: "2026-01-02T03:04:05.000Z",
    content_type: "audio/mpeg",
    format: "mp3",
    codec: "mp3",
    connection: {
      client_ip: "192.0.2.4",
      remote_address: "192.0.2.4:5000",
      user_agent: "butt",
    },
    source_metadata: {
      name: "Example FM",
      genre: null,
      description: null,
      declared_bitrate_kbps: 128,
    },
    track: { title: "Example Artist - Example Song" },
    state: "streaming",
  },
  relay: null,
  active_listeners: 7,
  effective_listener_limit: 100,
  remaining_listener_capacity: 93,
  last_source_disconnect_reason: null,
  bytes_ingested: 2048,
  bytes_served: "9007199254740993",
  state: "accepting",
  ...over,
});
export const offline = mount({
  path: "/studio.mp3",
  source: null,
  active_listeners: 0,
});
export const stats: Stats = {
  state: "accepting",
  configured_mounts: 2,
  active_sources: 1,
  active_listeners: 7,
  bytes_ingested_total: 2048,
  bytes_served_total: 4096,
  source_auth_denials_total: 0,
  source_conflicts_total: 0,
  listener_acl_denials_total: 0,
  listener_signed_auth_denials_total: 0,
  hls_rejections_total: 0,
  relays: { configured: 0, connected: 0, backoff: 0 },
  hls: { stream_count: 0 },
};
export const listener = (over: Partial<Listener> = {}): Listener => ({
  id: "a".repeat(32),
  requested_mount: "/live.mp3",
  serving_mount: "/live.mp3",
  connected_since: "2026-01-02T03:04:05.000Z",
  duration_ms: 61000,
  bytes_sent: 1024,
  connection: {
    client_ip: "192.0.2.9",
    remote_address: "192.0.2.9:6000",
    user_agent: "VLC/3.0",
  },
  ...over,
});
export const history = {
  window_minutes: 60,
  peak_listeners_24h: 31,
  listener_starts_24h: 90,
  unique_listeners_estimate_24h: 12,
  minutes: [
    { start_ms: 1767323040000, peak_listeners: 5, listener_starts: 5 },
    { start_ms: 1767323100000, peak_listeners: 7, listener_starts: 2 },
  ],
};

type Reply = unknown | ((init: RequestInit) => unknown);
export class Refusal {
  constructor(
    readonly status: number,
    readonly body: string,
  ) {}
}
/** A stand-in server: answers by address without its query, and records every call. */
export function serve(replies: Record<string, Reply> = {}) {
  const table: Record<string, Reply> = {
    "/console/session": session,
    "/console/api/stats": stats,
    "/console/api/mounts": [mount(), offline],
    "/console/api/mounts/live.mp3": mount(),
    "/console/api/relays": [],
    "/console/api/hls": [],
    "/console/api/history": history,
    "/console/api/listeners": { items: [listener()], next_after: null },
    ...replies,
  };
  const calls: {
    method: string;
    url: string;
    headers: Record<string, string>;
  }[] = [];
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string, init: RequestInit) => {
      const method = init.method ?? "GET";
      calls.push({
        method,
        url,
        headers: init.headers as Record<string, string>,
      });
      const key = url.split("?")[0]!;
      const found = table[method === "GET" ? key : method + " " + key];
      const reply = typeof found === "function" ? found(init) : found;
      if (reply instanceof Error) throw reply;
      if (reply instanceof Refusal)
        return new Response(reply.body, { status: reply.status });
      if (reply === undefined && method === "GET")
        return new Response("Not found", { status: 404 });
      return reply === undefined
        ? new Response(null, { status: 204 })
        : new Response(
            typeof reply === "string" ? reply : JSON.stringify(reply),
          );
    }),
  );
  return { calls, table };
}
