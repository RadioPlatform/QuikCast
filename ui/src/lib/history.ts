import type { History } from "./types";

export const RANGES = [
  [60, "1 h"],
  [360, "6 h"],
  [1440, "24 h"],
] as const;

export interface Point {
  at: number;
  value: number;
}

/** Fewer points for a long window, keeping the busiest minute of each. */
export function downsample(points: Point[], limit: number): Point[] {
  const size = Math.ceil(points.length / limit);
  if (size <= 1) return points;
  const out: Point[] = [];
  for (let i = 0; i < points.length; i += size) {
    const group = points.slice(i, i + size);
    out.push({
      at: group[0]!.at,
      value: Math.max(...group.map((point) => point.value)),
    });
  }
  return out;
}

export interface Series {
  points: Point[];
  start: number;
  end: number;
  peak: number;
  /** Top of the axis: a round number, and never so low that one listener fills it. */
  ceiling: number;
}

export function series(history: History, limit = 180): Series {
  const recorded = history.minutes.map((minute) => ({
    at: minute.start_ms,
    value: minute.peak_listeners,
  }));
  const end = recorded.at(-1)?.at ?? Date.now();
  const points = downsample(recorded, limit);
  // The last minute must stay last, or the line would stop short of "now".
  const last = recorded.at(-1);
  if (last && points.at(-1)?.at !== last.at) points.push(last);
  const peak = Math.max(0, ...points.map((point) => point.value));
  // A young server has less history than the window. Show what there is across the
  // whole width, rather than a sliver at the right edge. One minute spans one minute.
  const windowStart = end - (history.window_minutes - 1) * 60000;
  const first = recorded.length > 1 ? recorded[0]!.at : end - 60000;
  return {
    points,
    start: recorded.length ? Math.max(windowStart, first) : windowStart,
    end,
    peak,
    ceiling: ceilingFor(peak),
  };
}

export function ceilingFor(peak: number) {
  if (peak <= 4) return 4;
  const magnitude = 10 ** Math.floor(Math.log10(peak));
  return [1, 2, 4, 6, 8, 10].map((n) => n * magnitude).find((n) => n >= peak)!;
}

export function historyPath(minutes: number, mount?: string) {
  return (
    "/history?" +
    (mount ? "mount=" + encodeURIComponent(mount) + "&" : "") +
    "minutes=" +
    minutes
  );
}
