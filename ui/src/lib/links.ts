import { encodePath, prefix } from "./api";

export interface Address {
  public_url: string | null;
  listen_port: number;
  tls: boolean;
  public_listener: boolean;
}
type Here = Pick<Location, "origin" | "hostname" | "port" | "protocol">;

/**
 * Where listeners reach the streams. `[ui] public_url` wins. A page from the streaming
 * listener is already at such an address, including a proxy's domain whose port differs
 * from `listen`. Only a page on the private admin address needs the listen port.
 */
export function publicBase(address: Address, here: Here = location) {
  if (address.public_url) return address.public_url;
  const port = String(address.listen_port || "");
  const current = here.port || (here.protocol === "https:" ? "443" : "80");
  if (address.public_listener || !port || port === current)
    return here.origin + prefix;
  const scheme = address.tls ? "https:" : "http:";
  const standard = port === (address.tls ? "443" : "80");
  return `${scheme}//${here.hostname}${standard ? "" : ":" + port}`;
}

export const listenUrl = (address: Address, path: string) =>
  publicBase(address) + encodePath(path);

/** Playlist files, for players that open a file instead of an address. */
export const PLAYLISTS = [
  ["M3U", ".m3u"],
  ["PLS", ".pls"],
  ["XSPF", ".xspf"],
] as const;
