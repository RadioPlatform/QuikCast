import type { Session } from "./types";

/** Set by the server when a trusted proxy mounts the console under a path prefix. */
export const prefix = document.body.dataset.prefix ?? "";

/** Keep u64 identifiers and counters exact: numbers past 2^53 become strings. */
export function parseExact(text: string): unknown {
  return JSON.parse(
    text.replace(
      /"(?:[^"\\]|\\.)*"|-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?/g,
      (token) =>
        token.startsWith('"') ||
        /[.eE]/.test(token) ||
        Number.isSafeInteger(Number(token))
          ? token
          : JSON.stringify(token),
    ),
  );
}

export class ApiError extends Error {
  constructor(
    message: string,
    readonly status: number,
  ) {
    super(message);
  }
}

/** Whoever holds private data drops it here before the page returns to sign-in. */
let onSignedOut = () => {};
export function setSignedOutHandler(handler: () => void) {
  onSignedOut = handler;
}
export function toSignIn(keepPage = true) {
  onSignedOut();
  session = undefined;
  // The same address shows sign-in now, and the page after "#" once signed in again.
  if (keepPage) location.reload();
  else location.replace(prefix + "/console");
}

export async function request<T>(
  path: string,
  init: { method?: string; csrf?: string; body?: unknown } = {},
): Promise<T> {
  // A header forms cannot set makes browsers refuse cross-site requests.
  const headers: Record<string, string> = { "X-Quikcast-UI": "1" };
  if (init.csrf) headers["X-CSRF-Token"] = init.csrf;
  if (init.body) headers["Content-Type"] = "application/json";
  let response: Response;
  try {
    response = await fetch(prefix + path, {
      method: init.method ?? "GET",
      headers,
      credentials: "same-origin",
      cache: "no-store",
      body: init.body ? JSON.stringify(init.body) : undefined,
      signal: AbortSignal.timeout(8000),
    });
  } catch {
    throw new ApiError("The server did not answer.", 0);
  }
  const text = await response.text();
  if (!response.ok) throw new ApiError(message(text), response.status);
  return (response.status === 204 ? null : parseExact(text)) as T;
}

/** The management API explains itself in JSON, the console routes in plain text. */
function message(text: string) {
  try {
    const body = JSON.parse(text) as { error?: { message?: string } };
    return body.error?.message ?? "The request failed.";
  } catch {
    return text || "The request failed.";
  }
}

let session: Promise<Session> | undefined;
/** The signed-in session: the CSRF token, and where listeners reach this server. */
export function getSession(): Promise<Session> {
  session ??= request<Session>("/console/session").catch((error: unknown) => {
    session = undefined;
    throw error;
  });
  return session;
}

async function signedIn<T>(work: () => Promise<T>): Promise<T> {
  try {
    return await work();
  } catch (error) {
    if (error instanceof ApiError && error.status === 401) toSignIn();
    throw error;
  }
}

export const load = <T>(path: string) =>
  signedIn(() => request<T>("/console/api" + path));

export const act = (method: string, path: string) =>
  signedIn(async () => {
    const { csrf } = await getSession();
    await request(path, { method, csrf });
  });

export const encodePath = (path: string) =>
  path.split("/").map(encodeURIComponent).join("/");
