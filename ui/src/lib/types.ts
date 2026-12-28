/** A counter from the server. Values past 2^53 arrive as strings, so digits stay exact. */
export type Count = number | string;

export interface Session {
  csrf: string;
  public_url: string | null;
  listen_port: number;
  tls: boolean;
  public_listener: boolean;
}

export interface Relay {
  mount: string;
  upstream_count: number;
  current_upstream: string | null;
  state: string;
  stopped_reason: string | null;
  revision: Count;
  connected_since: string | null;
  connection_age_ms: Count | null;
  retry_in_ms: Count | null;
  last_error: string | null;
  last_upstream_status: number | null;
  failovers_total: Count;
  upstream_failures_total: Count;
}

export interface Source {
  generation: Count;
  age_ms: Count;
  connected_since: string;
  content_type: string;
  format: string | null;
  codec: string | null;
  sample_rate_hz?: number | null;
  channels?: number | null;
  bits_per_sample?: number | null;
  connection: Connection | null;
  source_metadata: {
    name: string | null;
    genre: string | null;
    description: string | null;
    declared_bitrate_kbps: number | null;
  } | null;
  track: { title: string | null } | null;
  state: string;
}

export interface Mount {
  path: string;
  dynamic: boolean;
  fallback: string | null;
  listener_auth: { type: string } | null;
  source: Source | null;
  relay: Relay | null;
  active_listeners: number;
  effective_listener_limit: number;
  remaining_listener_capacity: number;
  last_source_disconnect_reason: string | null;
  bytes_ingested: Count;
  bytes_served: Count;
  state: string;
}

export interface Connection {
  client_ip: string | null;
  remote_address: string | null;
  user_agent: string | null;
}

export interface Listener {
  id: string;
  requested_mount: string;
  serving_mount: string | null;
  connected_since: string;
  duration_ms: Count;
  bytes_sent: Count;
  connection: Connection | null;
}

export interface History {
  window_minutes: number;
  peak_listeners_24h: number;
  listener_starts_24h: Count;
  unique_listeners_estimate_24h: Count;
  minutes: {
    start_ms: number;
    peak_listeners: number;
    listener_starts: number;
  }[];
}

export interface HlsStream {
  name: string;
  state: string;
  source?: string;
  active_listeners?: number;
  playlist_count?: number;
  rendition_count?: number;
  retained_bytes: Count;
}

export interface HlsSession {
  id: string;
  ip: string;
  country: string | null;
  user_agent: string | null;
  duration_seconds: number;
  playlist_requests: Count;
  segment_requests: Count;
  bytes_served: Count;
}

export interface Rendition {
  name: string;
  container: string;
  codec: string;
  media_sequence: Count;
  media_object_count: Count;
  initialization_object_count: Count;
  retained_bytes: Count;
  last_publication_since: string | null;
}

export interface Stats {
  state: string;
  configured_mounts: number;
  active_sources: number;
  active_listeners: number;
  bytes_ingested_total: Count;
  bytes_served_total: Count;
  source_auth_denials_total: Count;
  source_conflicts_total: Count;
  listener_acl_denials_total: Count;
  listener_signed_auth_denials_total: Count;
  hls_rejections_total: Count;
  relays: { configured: number; connected: number; backoff: number };
  hls: { stream_count: number };
}

export interface ServerInfo {
  name: string;
  version: string;
  state: string;
  started_at: number;
  uptime_ms: Count;
  drain_age_ms: Count | null;
  config_generation: Count;
  config_committed_at: number;
  geoip_loaded: boolean;
  mount_access_enabled: boolean;
  hls_listener_auth: Record<string, unknown>;
  access: Record<string, unknown> | null;
  capabilities: string[];
  limits: Record<string, Count>;
}

export interface PublicStatus {
  version: string;
  state: string;
  public_url: string | null;
  listen_port: number;
  tls: boolean;
  public_listener: boolean;
  mounts: {
    mount: string;
    name: string | null;
    title: string | null;
    available: boolean;
    codec: string | null;
    bitrate_kbps: number | null;
    listeners: number | null;
  }[];
}
