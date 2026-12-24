import { useCallback, useSyncExternalStore } from "react";
import { load } from "./api";

/**
 * Live data shared between components: one timer and one request per address, however
 * many places show it. Polling stops while the tab is hidden, a slow answer is never
 * overtaken by a second request, and the last answer stays up when one fails.
 */
interface Entry {
  data?: unknown;
  error?: Error;
  listeners: Set<() => void>;
  every: number;
  timer?: ReturnType<typeof setTimeout>;
  busy: boolean;
  again: boolean;
  snapshot: { data?: unknown; error?: Error };
}

const entries = new Map<string, Entry>();
const EMPTY = {};

/** When the server last answered, and whether it is failing to now. */
export interface Health {
  lastOk: number | null;
  failing: string | null;
}
let health: Health = { lastOk: null, failing: null };
const healthListeners = new Set<() => void>();
function setHealth(next: Health) {
  const changed = next.failing !== health.failing;
  health = next;
  if (changed) healthListeners.forEach((notify) => notify());
}
export const useHealth = () =>
  useSyncExternalStore(
    (notify) => {
      healthListeners.add(notify);
      return () => healthListeners.delete(notify);
    },
    () => health,
  );

async function run(path: string, entry: Entry) {
  clearTimeout(entry.timer);
  if (document.hidden) return;
  if (entry.busy) {
    entry.again = true;
    return;
  }
  entry.busy = true;
  try {
    entry.data = await load(path);
    entry.error = undefined;
    setHealth({ lastOk: Date.now(), failing: null });
  } catch (error) {
    entry.error = error as Error;
    // A refusal is still an answer: only silence means the server is unreachable.
    if ((error as { status?: number }).status === 0)
      setHealth({ ...health, failing: entry.error.message });
  }
  entry.busy = false;
  if (entries.get(path) !== entry) return;
  entry.snapshot = { data: entry.data, error: entry.error };
  entry.listeners.forEach((notify) => notify());
  if (!entry.listeners.size) return;
  if (entry.again) {
    entry.again = false;
    void run(path, entry);
  } else {
    entry.timer = setTimeout(() => void run(path, entry), entry.every);
  }
}

function subscribe(path: string, every: number, notify: () => void) {
  let entry = entries.get(path);
  if (!entry) {
    entry = {
      listeners: new Set(),
      every,
      busy: false,
      again: false,
      snapshot: EMPTY,
    };
    entries.set(path, entry);
  }
  entry.listeners.add(notify);
  if (entry.listeners.size === 1) void run(path, entry);
  const current = entry;
  return () => {
    current.listeners.delete(notify);
    if (!current.listeners.size) clearTimeout(current.timer);
  };
}

/** Live data from `/console/api`. A `null` path loads nothing. */
export function useLive<T>(path: string | null, every = 3000) {
  const listen = useCallback(
    (notify: () => void) =>
      path === null ? () => {} : subscribe(path, every, notify),
    [path, every],
  );
  return useSyncExternalStore(listen, () =>
    path === null ? EMPTY : (entries.get(path)?.snapshot ?? EMPTY),
  ) as { data?: T; error?: Error & { status?: number } };
}

/** Ask again now, after an action or when the tab comes back. */
export function refresh() {
  for (const [path, entry] of entries) {
    if (entry.listeners.size) void run(path, entry);
    else entries.delete(path);
  }
}

/** Forget everything, so nothing private outlives the session. */
export function clear() {
  for (const entry of entries.values()) clearTimeout(entry.timer);
  entries.clear();
  health = { lastOk: null, failing: null };
}

document.addEventListener("visibilitychange", () => {
  if (!document.hidden) refresh();
});
