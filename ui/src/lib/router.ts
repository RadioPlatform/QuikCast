import { useSyncExternalStore } from "react";
import { encodePath } from "./api";

export const PAGES = [
  "overview",
  "mounts",
  "relays",
  "hls",
  "listeners",
  "system",
] as const;
export type Page = (typeof PAGES)[number];
/** What the page is about: a mount path, a stream name, or nothing. */
export interface Route {
  page: Page;
  subject: string;
}

export function parseRoute(hash: string): Route {
  const [, name = "", rest = ""] = /^#\/([^/]*)(.*)$/.exec(hash) ?? [];
  const page = PAGES.find((p) => p === name) ?? "overview";
  let subject = "";
  try {
    subject = rest.split("/").map(decodeURIComponent).join("/");
  } catch {
    // A mangled link opens the page itself.
  }
  if (subject === "/") subject = "";
  // Mount paths keep their slash; stream names never had one.
  return { page, subject: page === "hls" ? subject.slice(1) : subject };
}

/** Pages live after `#`, so links work behind any proxy prefix and Back does too. */
export const href = (page: Page, subject = "") =>
  "#/" +
  page +
  (subject && encodePath(subject.startsWith("/") ? subject : "/" + subject));

let cached = { hash: "", route: parseRoute("") };
function current() {
  if (cached.hash !== location.hash)
    cached = { hash: location.hash, route: parseRoute(location.hash) };
  return cached.route;
}
export const useRoute = () =>
  useSyncExternalStore((notify) => {
    window.addEventListener("hashchange", notify);
    return () => window.removeEventListener("hashchange", notify);
  }, current);
