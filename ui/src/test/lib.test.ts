import { expect, test, vi } from "vitest";
import { parseExact, request } from "../lib/api";
import {
  bytes,
  cannotPlay,
  count,
  duration,
  mountCondition,
  relayCondition,
  relayProblem,
  sourceProblem,
} from "../lib/format";
import { ceilingFor, downsample, historyPath, series } from "../lib/history";
import { publicBase } from "../lib/links";
import { playerName } from "../lib/players";
import { href, parseRoute } from "../lib/router";
import { applyTheme, readTheme } from "../lib/theme";
import { history, mount, offline, relay, serve } from "./fixtures";

test("numbers past 2^53 keep every digit, and text that looks like one is left alone", () => {
  expect(
    parseExact(
      '{"a":18446744073709551615,"b":12,"c":"18446744073709551615 \\" 1","d":1.5}',
    ),
  ).toEqual({
    a: "18446744073709551615",
    b: 12,
    c: '18446744073709551615 " 1',
    d: 1.5,
  });
  expect(count("18446744073709551615")).toBe("18,446,744,073,709,551,615");
  expect(bytes("18446744073709551615")).toBe("15.9 EiB");
  expect(duration("18446744073709551615")).toBe("213503982334d 14h");
});

test("sizes and durations use the units people say", () => {
  expect([0, 1023, 1024, 1536].map(bytes)).toEqual([
    "0 B",
    "1023 B",
    "1.0 KiB",
    "1.5 KiB",
  ]);
  expect([0, 4000, 725000, 3600000, 792000000].map(duration)).toEqual([
    "0s",
    "4s",
    "12m 5s",
    "1h",
    "9d 4h",
  ]);
  expect([count(null), bytes(undefined), duration(null)]).toEqual([
    "–",
    "–",
    "–",
  ]);
});

test("mount and relay conditions say what is happening", () => {
  expect(mountCondition(mount())).toEqual({ tone: "live", text: "On air" });
  expect(mountCondition(offline)).toEqual({ tone: "off", text: "Off air" });
  expect(mountCondition(mount({ state: "draining" })).tone).toBe("warn");
  expect(mountCondition(mount({ source: null, relay: relay() })).text).toBe(
    "Retrying",
  );
  expect(
    mountCondition(
      mount({ source: null, relay: relay({ state: "connected" }) }),
    ),
  ).toEqual({ tone: "warn", text: "Waiting" });
  expect(
    relayCondition(relay({ state: "stopped", stopped_reason: "idle" })).text,
  ).toBe("Waiting for listeners");
  expect(relayProblem(relay())).toBe("The origin refused the connection");
  expect(
    relayProblem(
      relay({ last_error: "upstream_status", last_upstream_status: 503 }),
    ),
  ).toBe("The origin refused the stream (HTTP 503)");
  expect(relayProblem(relay({ last_error: "something_new" }))).toBe(
    "Something new",
  );
});

test("a source that simply left is not a problem, one that failed is", () => {
  const ended = (reason: string) =>
    sourceProblem(
      mount({ source: null, last_source_disconnect_reason: reason }),
    );
  expect(ended("source_disconnected")).toBeUndefined();
  expect(ended("source_timeout")).toBe("its source stopped sending audio");
  expect(
    sourceProblem(mount({ last_source_disconnect_reason: "source_timeout" })),
  ).toBeUndefined();
});

test("protected and silent mounts explain why they cannot be played", () => {
  expect(cannotPlay(mount())).toBe("");
  expect(cannotPlay(mount({ listener_auth: { type: "signed_url" } }))).toMatch(
    /permission/,
  );
  expect(cannotPlay(offline)).toMatch(/Nothing is on air/);
  expect(cannotPlay(mount({ source: null, fallback: "/b.mp3" }))).toBe("");
});

test("stream addresses follow the configured, current or listen address", () => {
  const address = {
    public_url: null,
    listen_port: 8000,
    tls: false,
    public_listener: false,
  };
  const here = {
    origin: "http://10.0.0.5:8001",
    hostname: "10.0.0.5",
    port: "8001",
    protocol: "http:",
  };
  expect(
    publicBase({ ...address, public_url: "https://radio.example/r" }, here),
  ).toBe("https://radio.example/r");
  expect(publicBase(address, here)).toBe("http://10.0.0.5:8000");
  expect(publicBase({ ...address, public_listener: true }, here)).toBe(
    here.origin,
  );
  expect(publicBase({ ...address, listen_port: 443, tls: true }, here)).toBe(
    "https://10.0.0.5",
  );
});

test("page links survive a round trip, and broken ones open a page", () => {
  for (const [page, subject] of [
    ["mounts", "/a b/ü#?.mp3"],
    ["listeners", "/hls:morning"],
    ["hls", "morning"],
    ["overview", ""],
  ] as const)
    expect(parseRoute(href(page, subject))).toEqual({ page, subject });
  expect(parseRoute("#/nowhere")).toEqual({ page: "overview", subject: "" });
  expect(parseRoute("#/mounts/%E0%A4%A")).toEqual({
    page: "mounts",
    subject: "",
  });
});

test("a long history keeps its peaks, its full window and its last minute", () => {
  const points = Array.from({ length: 1440 }, (_, i) => ({
    at: i * 60000,
    value: i === 777 ? 99 : 1,
  }));
  const fewer = downsample(points, 180);
  expect(fewer.length).toBeLessThanOrEqual(180);
  expect(Math.max(...fewer.map((p) => p.value))).toBe(99);
  const view = series(history);
  expect(view.points.at(-1)!.at).toBe(view.end);
  // With more history than the window holds, the axis is the window.
  const full = series({
    ...history,
    minutes: points.map((p) => ({
      start_ms: p.at,
      peak_listeners: p.value,
      listener_starts: 0,
    })),
  });
  expect(full.end - full.start).toBe(59 * 60000);
  expect([0, 5, 43, 83, 100, 101].map(ceilingFor)).toEqual([
    4, 6, 60, 100, 100, 200,
  ]);
  expect(historyPath(60, "/a&b")).toBe("/history?mount=%2Fa%26b&minutes=60");
});

test("the theme is remembered, and blocked storage is not an error", () => {
  localStorage.setItem("quikcast-theme", "dark");
  expect(readTheme()).toBe("dark");
  applyTheme("dark");
  expect(document.documentElement.dataset.theme).toBe("dark");
  applyTheme("auto");
  expect(document.documentElement.dataset.theme).toBeUndefined();
  vi.spyOn(Storage.prototype, "getItem").mockImplementation(() => {
    throw new Error("blocked");
  });
  expect(readTheme()).toBe("auto");
});

test("errors carry the server's own words", async () => {
  serve({
    "/json": () => new Response(),
  });
  vi.stubGlobal(
    "fetch",
    vi
      .fn()
      .mockResolvedValueOnce(
        new Response(
          '{"error":{"code":"conflict","message":"Resource changed"}}',
          { status: 409 },
        ),
      )
      .mockResolvedValueOnce(new Response("Too many attempts", { status: 429 }))
      .mockRejectedValueOnce(new TypeError("network")),
  );
  await expect(request("/a")).rejects.toMatchObject({
    message: "Resource changed",
    status: 409,
  });
  await expect(request("/b")).rejects.toMatchObject({
    message: "Too many attempts",
    status: 429,
  });
  await expect(request("/c")).rejects.toMatchObject({ status: 0 });
});

test("a young history fills the chart instead of a sliver at its end", () => {
  const minute = (at: number) => ({
    start_ms: at,
    peak_listeners: 3,
    listener_starts: 0,
  });
  const short = series({
    ...history,
    window_minutes: 60,
    minutes: [minute(600000), minute(660000), minute(720000)],
  });
  expect([short.start, short.end]).toEqual([600000, 720000]);
  const one = series({
    ...history,
    window_minutes: 60,
    minutes: [minute(600000)],
  });
  expect(one.end - one.start).toBe(60000);
});

test("common players are named, and unknown ones shown as sent", () => {
  const safari =
    "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) Version/18.0 Safari/604.1";
  const edge =
    "Mozilla/5.0 (Windows NT 10.0) Chrome/143.0 Safari/537.36 Edg/143.0";
  expect(
    ["VLC/3.0.21 LibVLC/3.0.21", "Lavf/61.7", safari, edge, "butt", null].map(
      playerName,
    ),
  ).toEqual([
    "VLC 3.0",
    "FFmpeg",
    "Safari on iPhone",
    "Edge on Windows",
    "butt",
    "Not given",
  ]);
});
