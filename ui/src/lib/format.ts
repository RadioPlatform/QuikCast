import type { Count, Mount, Relay } from "./types";

export const DASH = "–";

export const count = (value: Count | null | undefined) =>
  value === null || value === undefined
    ? DASH
    : BigInt(value).toLocaleString("en-US");

export const plural = (n: Count, one: string, many = one + "s") =>
  count(n) + " " + (String(n) === "1" ? one : many);

export function bytes(value: Count | null | undefined) {
  if (value === null || value === undefined) return DASH;
  const total = BigInt(value);
  const units = ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"];
  let unit = 0;
  let divisor = 1n;
  while (total >= divisor * 1024n && unit < units.length - 1) {
    divisor *= 1024n;
    unit++;
  }
  const tenths = (total * 10n) / divisor;
  return unit ? `${tenths / 10n}.${tenths % 10n} ${units[unit]}` : `${total} B`;
}

/** The two largest units: "4s", "12m 5s", "3h 20m", "9d 4h". */
export function duration(ms: Count | null | undefined) {
  if (ms === null || ms === undefined) return DASH;
  const seconds = BigInt(ms) / 1000n;
  const parts: [bigint, string][] = [
    [seconds / 86400n, "d"],
    [(seconds / 3600n) % 24n, "h"],
    [(seconds / 60n) % 60n, "m"],
    [seconds % 60n, "s"],
  ];
  const first = parts.findIndex(([n]) => n > 0n);
  if (first < 0) return "0s";
  return parts
    .slice(first, first + 2)
    .filter(([n], index) => index === 0 || n > 0n)
    .map(([n, unit]) => n + unit)
    .join(" ");
}

export const clock = (time: number | string) =>
  new Date(time).toLocaleTimeString([], {
    hour: "numeric",
    minute: "2-digit",
  });
export const dateTime = (time: number | string) =>
  new Date(time).toLocaleString([], {
    dateStyle: "medium",
    timeStyle: "medium",
  });

/** "connect_failure" as "connect failure". */
export const words = (text: string) => text.replaceAll("_", " ");
export const sentence = (text: string) => {
  const plain = words(text);
  return plain.charAt(0).toUpperCase() + plain.slice(1);
};

const ACRONYMS: Record<string, string> = {
  acl: "ACL",
  api: "API",
  asns: "ASNs",
  geoip: "GeoIP",
  hls: "HLS",
  hz: "Hz",
  icy: "ICY",
  id: "ID",
  ip: "IP",
  tls: "TLS",
  url: "URL",
};
export function label(key: string) {
  const text = key
    .split("_")
    .filter(Boolean)
    .map((word) => ACRONYMS[word] ?? word)
    .join(" ");
  return text.charAt(0).toUpperCase() + text.slice(1);
}

export type Tone = "live" | "warn" | "off";
export interface Condition {
  tone: Tone;
  text: string;
}

export function relayCondition(relay: Relay): Condition {
  switch (relay.state) {
    case "connected":
      return { tone: "live", text: "Connected" };
    case "connecting":
      return { tone: "warn", text: "Connecting" };
    case "backoff":
      return { tone: "warn", text: "Retrying" };
    default:
      return {
        tone: "off",
        text:
          relay.stopped_reason === "disabled"
            ? "Disabled"
            : relay.stopped_reason === "idle"
              ? "Waiting for listeners"
              : sentence(relay.state),
      };
  }
}

export function mountCondition(mount: Mount): Condition {
  if (mount.state !== "accepting")
    return { tone: "warn", text: sentence(mount.state) };
  if (mount.source)
    return mount.source.state === "streaming"
      ? { tone: "live", text: "On air" }
      : { tone: "warn", text: sentence(mount.source.state) };
  if (mount.relay) {
    const relay = relayCondition(mount.relay);
    // Connected, but no audio has arrived from the origin yet.
    return relay.tone === "live" ? { tone: "warn", text: "Waiting" } : relay;
  }
  return { tone: "off", text: "Off air" };
}

const RELAY_PROBLEMS: Record<string, string> = {
  dns_failure: "The origin's host name could not be found",
  connect_failure: "The origin refused the connection",
  tls_failure: "The origin's certificate was not accepted",
  connect_timeout: "The origin did not answer",
  header_timeout: "The origin connected but sent nothing",
  invalid_http_response: "The origin's answer could not be understood",
  upstream_authentication: "The origin rejected the user name or password",
  upstream_status: "The origin refused the stream",
  redirect_failure: "The origin redirected somewhere unusable",
  unsupported_or_invalid_media:
    "The origin sent a format Quikcast cannot relay",
  audio_timeout: "The origin stopped sending audio",
  upstream_eof: "The origin ended the stream",
  local_source_occupied: "Another source is already using this mount",
  self_target: "The origin is this same server",
  destination_not_allowed: "The origin's address is not allowed",
};
export function relayProblem(relay: Relay) {
  if (!relay.last_error) return "";
  const status = relay.last_upstream_status;
  return (
    (RELAY_PROBLEMS[relay.last_error] ?? sentence(relay.last_error)) +
    (status ? ` (HTTP ${status})` : "")
  );
}

/** Why a source was dropped when it did not simply leave. */
const SOURCE_PROBLEMS: Record<string, string> = {
  source_timeout: "its source stopped sending audio",
  malformed_input: "its source sent data that is not valid audio",
  bitrate_limit: "its source went over the bitrate limit",
  internal_fault: "Quikcast hit an internal fault",
};
export const sourceProblem = (mount: Mount) =>
  mount.source || mount.relay
    ? undefined
    : SOURCE_PROBLEMS[mount.last_source_disconnect_reason ?? ""];

export const trackTitle = (mount: Mount) =>
  mount.source?.track?.title?.trim() || "";
export const stationName = (mount: Mount) =>
  mount.source?.source_metadata?.name?.trim() || "";
export function formatName(mount: Mount) {
  const { source } = mount;
  if (!source) return "";
  const rate = source.source_metadata?.declared_bitrate_kbps;
  return [
    (source.codec ?? source.format ?? "").toUpperCase(),
    rate ? rate + " kbps" : "",
  ]
    .filter(Boolean)
    .join(" ");
}

/** Why the console cannot play a mount, or an empty string when it can. */
export function cannotPlay(mount: Mount) {
  if (mount.listener_auth?.type && mount.listener_auth.type !== "none")
    return "Listeners need permission to play this stream, so the console cannot.";
  if (!mount.source && !mount.fallback) return "Nothing is on air here.";
  return "";
}
