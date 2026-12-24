import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, expect, test, vi } from "vitest";
import { setSignedOutHandler } from "../lib/api";
import { Console } from "../pages/Console";
import { listener, mount, Refusal, relay, serve, stats } from "./fixtures";

async function open(hash: string, replies = {}) {
  location.hash = hash;
  const server = serve(replies);
  render(<Console />);
  await screen.findByRole("navigation", { name: "Console" });
  return server;
}
const row = async (name: string | RegExp) =>
  (await screen.findByRole("link", { name })).closest("tr")!;
let left = 0;
beforeEach(() => {
  left = 0;
  setSignedOutHandler(() => left++);
});

test("the overview shows listeners, the day's figures and streams, busiest first", async () => {
  await open("#/overview");
  expect(await screen.findByText("listening now")).toBeTruthy();
  await waitFor(() => expect(screen.getByText("31")).toBeTruthy());
  const table = await screen.findByRole("table", { name: "Streams" });
  const names = within(table)
    .getAllByRole("link")
    .map((link) => link.textContent);
  expect(names).toEqual(["/live.mp3", "/studio.mp3"]);
  expect(within(table).getByText("Example Artist - Example Song")).toBeTruthy();
  expect(screen.getByText("Nobody has been turned away.")).toBeTruthy();
  expect(screen.queryByRole("list", { name: "Needs attention" })).toBeNull();
});

test("the overview leads with what needs attention", async () => {
  await open("#/overview", {
    "/console/api/stats": {
      ...stats,
      state: "draining",
      relays: { configured: 1, connected: 0, backoff: 1 },
      source_auth_denials_total: 4,
    },
    "/console/api/relays": [relay()],
    "/console/api/mounts": [
      mount({
        source: null,
        last_source_disconnect_reason: "source_timeout",
        fallback: "/b.mp3",
      }),
    ],
  });
  const list = await screen.findByRole("list", { name: "Needs attention" });
  await waitFor(() =>
    expect(within(list).getAllByRole("listitem")).toHaveLength(3),
  );
  expect(list.textContent).toContain("Not accepting connections.");
  expect(list.textContent).toContain(
    "is not relaying: the origin refused the connection. Trying again in 12s.",
  );
  expect(list.textContent).toContain(
    "its source stopped sending audio. Listeners move to /b.mp3.",
  );
  expect(
    screen.getByRole("link", { name: /Relays, needs attention/ }),
  ).toBeTruthy();
  expect(
    screen.getByText("Wrong source password").nextSibling?.textContent,
  ).toBe("4");
});

test("history that fails leaves the rest of the page alone", async () => {
  await open("#/overview", {
    "/console/api/history": new Refusal(500, "broken"),
  });
  expect(
    await screen.findByText("Listener history is not available."),
  ).toBeTruthy();
  expect(await screen.findByRole("table", { name: "Streams" })).toBeTruthy();
});

test("mounts can be narrowed by text and state, and sorted", async () => {
  const user = userEvent.setup();
  await open("#/mounts");
  await row("/live.mp3");
  await user.click(screen.getByRole("button", { name: /^Off air/ }));
  expect(screen.queryByRole("link", { name: "/live.mp3" })).toBeNull();
  await user.click(screen.getByRole("button", { name: /^All/ }));
  await user.type(screen.getByRole("searchbox"), "example song");
  expect(screen.queryByRole("link", { name: "/studio.mp3" })).toBeNull();
  await user.clear(screen.getByRole("searchbox"));
  await user.type(screen.getByRole("searchbox"), "zzz");
  expect(screen.getByText("No mounts match.")).toBeTruthy();
  await user.clear(screen.getByRole("searchbox"));
  await user.click(screen.getByRole("button", { name: "Listeners" }));
  expect(
    screen
      .getByRole("columnheader", { name: "Listeners" })
      .getAttribute("aria-sort"),
  ).toBe("descending");
});

test("disconnecting a source asks first, then sends its exact generation", async () => {
  const user = userEvent.setup();
  const { calls } = await open("#/mounts/live.mp3");
  await user.click(
    await screen.findByRole("button", { name: "Disconnect source" }),
  );
  const dialog = screen.getByRole("dialog", { name: "Disconnect source?" });
  expect(document.activeElement?.textContent).toBe("Cancel");
  await user.click(within(dialog).getByRole("button", { name: "Cancel" }));
  expect(calls.filter((c) => c.method !== "GET")).toEqual([]);
  await user.click(screen.getByRole("button", { name: "Disconnect source" }));
  await user.click(screen.getByRole("button", { name: "Disconnect" }));
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  const call = calls.find((c) => c.method === "DELETE")!;
  expect(call.url).toBe(
    "/console/api/sources/live.mp3?generation=9007199254740993",
  );
  expect(call.headers).toMatchObject({
    "X-CSRF-Token": "token",
    "X-Quikcast-UI": "1",
  });
});

test("a refused action stays on screen until dismissed", async () => {
  const user = userEvent.setup();
  await open("#/relays", {
    "/console/api/relays": [relay()],
    "POST /console/api/relays/partner.mp3": new Refusal(
      409,
      '{"error":{"message":"Resource changed"}}',
    ),
  });
  await user.click(
    await screen.findByRole("button", { name: "Reconnect /partner.mp3" }),
  );
  await user.click(screen.getByRole("button", { name: "Reconnect" }));
  const alert = await screen.findByRole("alert");
  expect(alert.textContent).toContain("Reconnect relay: Resource changed");
  await user.click(screen.getByRole("button", { name: "Dismiss" }));
  expect(screen.queryByRole("alert")).toBeNull();
});

test("a mount that went away says so", async () => {
  await open("#/mounts/gone.mp3");
  expect(await screen.findByText("This mount no longer exists")).toBeTruthy();
});

test("the mount page gives every listening address", async () => {
  await open("#/mounts/live.mp3");
  for (const suffix of ["", ".m3u", ".pls", ".xspf"])
    expect(
      await screen.findByText(`http://127.0.0.1:9090/live.mp3${suffix}`),
    ).toBeTruthy();
});

test("listeners open the busiest mount, page through it and disconnect one", async () => {
  const user = userEvent.setup();
  const second = listener({ id: "b".repeat(32), serving_mount: "/b.mp3" });
  const { calls, table } = await open("#/listeners", {
    "/console/api/listeners": {
      items: [listener()],
      next_after: "a".repeat(32),
    },
  });
  expect((await screen.findByRole("combobox")).textContent).toBe(
    "/live.mp37 listeners",
  );
  await user.click(await screen.findByRole("button", { name: "192.0.2.9" }));
  const sheet = screen.getByRole("dialog", { name: "192.0.2.9" });
  expect(sheet.textContent).toContain("VLC/3.0");
  await user.click(within(sheet).getByRole("button", { name: "Close" }));
  table["/console/api/listeners"] = { items: [second], next_after: null };
  await user.click(screen.getByRole("button", { name: "Next 100" }));
  await waitFor(() =>
    expect(calls.at(-1)!.url).toContain("&after=" + "a".repeat(32)),
  );
  // Sent to a backup stream: only then does the table say what they hear.
  expect(
    await screen.findByRole("columnheader", { name: "Hearing" }),
  ).toBeTruthy();
  await user.click(
    screen.getByRole("button", { name: "Disconnect 192.0.2.9" }),
  );
  await user.click(screen.getByRole("button", { name: "Disconnect" }));
  await waitFor(() =>
    expect(
      calls.some(
        (c) => c.method === "DELETE" && c.url.endsWith("b".repeat(32)),
      ),
    ).toBe(true),
  );
});

test("the stream picker works from the keyboard and includes HLS folders", async () => {
  const user = userEvent.setup();
  await open("#/listeners", {
    "/console/api/hls": [
      {
        name: "morning",
        state: "active",
        source: "directory",
        active_listeners: 2,
        retained_bytes: 0,
      },
    ],
    "/console/api/hls/morning/listeners": [],
  });
  const picker = await screen.findByRole("combobox");
  await waitFor(() =>
    expect(screen.getAllByRole("option", { hidden: true })).toHaveLength(3),
  );
  picker.focus();
  await user.keyboard("{ArrowDown}{End}{Escape}");
  expect(picker.getAttribute("aria-expanded")).toBe("false");
  await user.keyboard("hls{Enter}");
  await waitFor(() => expect(location.hash).toBe("#/listeners/hls%3Amorning"));
  expect(
    await screen.findByText("Nobody is listening right now."),
  ).toBeTruthy();
});

test("HLS tells off apart from empty", async () => {
  await open("#/hls");
  expect(await screen.findByText("No HLS streams")).toBeTruthy();
});
test("HLS that is off says how to turn it on", async () => {
  await open("#/hls", {
    "/console/api/hls": new Refusal(
      404,
      '{"error":{"message":"HLS is disabled"}}',
    ),
  });
  expect(await screen.findByText("HLS is off")).toBeTruthy();
});

test("the console plays one stream, and playing again joins live", async () => {
  const user = userEvent.setup();
  const play = vi.spyOn(HTMLMediaElement.prototype, "play");
  await open("#/mounts");
  const start = await screen.findByRole("button", { name: "Play /live.mp3" });
  expect(
    (
      screen.getByRole("button", {
        name: "Play /studio.mp3",
      }) as HTMLButtonElement
    ).disabled,
  ).toBe(true);
  await user.click(start);
  const audio = play.mock.contexts[0] as HTMLAudioElement;
  expect(audio.src).toBe("http://127.0.0.1:9090/live.mp3");
  const bar = await screen.findByRole("region", { name: "Player" });
  expect(bar.textContent).toContain("Connecting…");
  act(() => void audio.dispatchEvent(new Event("playing")));
  expect(bar.textContent).toContain("Live");
  await waitFor(() => expect(bar.textContent).toContain("Example Song"));
  await user.click(within(bar).getByRole("button", { name: "Stop /live.mp3" }));
  expect(audio.hasAttribute("src")).toBe(false);
  expect(bar.textContent).toContain("Stopped");
  await user.click(within(bar).getByRole("button", { name: "Play /live.mp3" }));
  act(() => void audio.dispatchEvent(new Event("error")));
  expect(bar.textContent).toContain("Could not play.");
  await user.click(within(bar).getByRole("button", { name: "Close player" }));
  expect(screen.queryByRole("region", { name: "Player" })).toBeNull();
});

test("losing the server keeps the last figures, clearly marked as old", async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  const { table } = await open("#/overview");
  await screen.findByRole("table", { name: "Streams" });
  for (const key of Object.keys(table)) table[key] = new TypeError("network");
  await act(() => vi.advanceTimersByTimeAsync(3500));
  expect((await screen.findByRole("alert")).textContent).toMatch(
    /Quikcast is not answering\. Everything below is from/,
  );
  expect(screen.getByRole("table", { name: "Streams" })).toBeTruthy();
});

test("a hidden tab stops asking and catches up when it returns", async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  const { calls } = await open("#/relays");
  await screen.findByText("No relays");
  const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(true);
  await act(() => vi.advanceTimersByTimeAsync(4000));
  const before = calls.length;
  await act(() => vi.advanceTimersByTimeAsync(9000));
  expect(calls.length).toBe(before);
  hidden.mockReturnValue(false);
  await act(
    async () => void document.dispatchEvent(new Event("visibilitychange")),
  );
  expect(calls.length).toBeGreaterThan(before);
});

test("an ended session clears private data", async () => {
  await open("#/overview", {
    "/console/api/stats": new Refusal(401, "Sign in"),
  });
  await waitFor(() => expect(left).toBeGreaterThan(0));
});

test("shutting the doors explains what happens", async () => {
  const user = userEvent.setup();
  const { calls } = await open("#/system", {
    "/console/api/server": {
      version: "1.2.3",
      state: "accepting",
      started_at: 1767323045000,
      uptime_ms: 1000,
      drain_age_ms: null,
      config_generation: 3,
      config_committed_at: 1767323045000,
      geoip_loaded: false,
      mount_access_enabled: false,
      hls_listener_auth: {},
      access: { countries_deny: ["XX"], ip_deny_rules: 0 },
      capabilities: ["mp3"],
      limits: { max_listeners: 10000 },
    },
    "/console/api/stats": stats,
  });
  expect((await screen.findByText("Reloads")).nextSibling?.textContent).toBe(
    "2",
  );
  expect(screen.getByText("Countries deny").nextSibling?.textContent).toBe(
    "XX",
  );
  await user.click(screen.getByRole("button", { name: "Stop accepting" }));
  const dialog = screen.getByRole("dialog", {
    name: "Stop accepting connections?",
  });
  expect(dialog.textContent).toContain(
    "Restart the server to accept connections again.",
  );
  await user.click(
    within(dialog).getByRole("button", { name: "Stop accepting" }),
  );
  await waitFor(() =>
    expect(
      calls.some(
        (c) => c.method === "POST" && c.url === "/console/api/server/drain",
      ),
    ).toBe(true),
  );
});

test("the chart reads out a moment and offers longer ranges", async () => {
  const user = userEvent.setup();
  const { calls } = await open("#/mounts/live.mp3");
  expect(
    await screen.findByRole("img", { name: /Peak of 7 listeners/ }),
  ).toBeTruthy();
  await user.click(screen.getByRole("button", { name: "24 h" }));
  await waitFor(() =>
    expect(
      calls.some((c) => c.url.endsWith("mount=%2Flive.mp3&minutes=1440")),
    ).toBe(true),
  );
  // The choice stays put on the next page.
  await user.click(screen.getByRole("link", { name: "Overview" }));
  await screen.findByRole("heading", { name: "Overview" });
  const range = screen.getByRole("button", { name: "24 h" });
  expect(range.getAttribute("aria-pressed")).toBe("true");
  await user.click(screen.getByRole("button", { name: "1 h" }));
});

test("a failing relay explains itself on its mount, where it can be reconnected", async () => {
  const user = userEvent.setup();
  const failing = mount({
    path: "/partner.mp3",
    source: null,
    relay: relay(),
  });
  const { calls } = await open("#/overview", {
    "/console/api/relays": [relay()],
    "/console/api/mounts": [failing],
    "/console/api/mounts/partner.mp3": failing,
  });
  await user.click(await screen.findByRole("link", { name: "View" }));
  const notice = await screen.findByRole("status");
  expect(notice.textContent).toContain(
    "The origin refused the connection. Trying again in 12s. 5 failed attempts so far.",
  );
  await user.click(screen.getByRole("button", { name: "Reconnect relay" }));
  await user.click(screen.getByRole("button", { name: "Reconnect" }));
  await waitFor(() =>
    expect(
      calls.some((c) => c.url === "/console/api/relays/partner.mp3?revision=3"),
    ).toBe(true),
  );
});

test("the day's peak is never below the count beside it, and / finds a mount", async () => {
  const user = userEvent.setup();
  await open("#/overview", {
    "/console/api/stats": { ...stats, active_listeners: 40 },
  });
  await waitFor(() =>
    expect(screen.getByText("peak").textContent).toBe("40 peak"),
  );
  await user.click(screen.getByRole("link", { name: /^Mounts/ }));
  const search = await screen.findByRole("searchbox");
  await user.keyboard("/");
  expect(document.activeElement).toBe(search);
  expect((search as HTMLInputElement).value).toBe("");
});

test("only the current page's menu icon is filled", async () => {
  await open("#/listeners");
  const filled = () =>
    within(screen.getByRole("navigation", { name: "Console" }))
      .getAllByRole("link")
      .filter((a) => a.querySelector("svg")!.getAttribute("fill") !== "none")
      .map((a) => a.getAttribute("href"));
  expect(filled()).toEqual(["#/listeners"]);
  location.hash = "#/system";
  await waitFor(() => expect(filled()).toEqual(["#/system"]));
});
