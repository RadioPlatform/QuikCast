import { useState, type PointerEvent } from "react";
import { clock, count, plural } from "../lib/format";
import {
  downsample,
  historyPath,
  RANGES,
  series,
  type Series,
} from "../lib/history";
import { useLive } from "../lib/query";
import type { History } from "../lib/types";

const X = 1000;
const Y = 100;

/** The line and the area under it, in a 1000 by 100 box that stretches to fit. */
function paths({ points, start, end, ceiling }: Series) {
  const x = (at: number) => ((at - start) / Math.max(1, end - start)) * X;
  const y = (value: number) => Y - (value / ceiling) * Y;
  // One recorded minute is still worth seeing: draw it as a short level line.
  const drawn =
    points.length === 1
      ? [{ at: start, value: points[0]!.value }, points[0]!]
      : points;
  const line = drawn
    .map(
      (p, i) =>
        `${i ? "L" : "M"}${x(p.at).toFixed(1)} ${y(p.value).toFixed(1)}`,
    )
    .join("");
  const from = drawn.length ? x(drawn[0]!.at).toFixed(1) : "0";
  return { line, area: `${line}V${Y}H${from}Z`, x, y };
}

export function RangeSwitch({
  minutes,
  onChange,
}: {
  minutes: number;
  onChange: (minutes: number) => void;
}) {
  return (
    <div className="segments" role="group" aria-label="Time range">
      {RANGES.map(([value, name]) => (
        <button
          key={value}
          type="button"
          aria-pressed={minutes === value}
          onClick={() => onChange(value)}
        >
          {name}
        </button>
      ))}
    </div>
  );
}

// The chosen range stays put from page to page.
const kept = { minutes: 60 };
const keepRange = (minutes = kept.minutes) => (kept.minutes = minutes);

/** Listeners now, and how they got there. Pointing at the chart reads one moment. */
export function ListenerChart({ now, mount }: { now: number; mount?: string }) {
  const [minutes, setMinutes] = useState(() => keepRange());
  const [picked, setPicked] = useState<number>();
  const { data, error } = useLive<History>(historyPath(minutes, mount), 15000);
  const view = data && series(data);
  const drawn = view && paths(view);
  const point = picked === undefined ? undefined : view?.points[picked];

  function pick(event: PointerEvent<HTMLDivElement>) {
    if (!view?.points.length) return;
    const box = event.currentTarget.getBoundingClientRect();
    const at =
      view.start +
      ((event.clientX - box.left) / box.width) * (view.end - view.start);
    let best = 0;
    view.points.forEach((candidate, index) => {
      if (Math.abs(candidate.at - at) < Math.abs(view.points[best]!.at - at))
        best = index;
    });
    setPicked(best);
  }

  return (
    <section className="listeners-now" aria-label="Listeners over time">
      <div className="listeners-head">
        <p className="listeners-count">
          <strong>{count(point ? point.value : now)}</strong>{" "}
          {point ? "at " + clock(point.at) : "listening now"}
        </p>
        <RangeSwitch
          minutes={minutes}
          onChange={(next) => setMinutes(keepRange(next))}
        />
      </div>
      {error && !data ? (
        <p className="chart-note">Listener history is not available.</p>
      ) : (
        <div className="chart">
          <div className="chart-axis" aria-hidden="true">
            {view &&
              [view.ceiling, view.ceiling / 2, 0].map((tick) => (
                <span key={tick}>{count(tick)}</span>
              ))}
          </div>
          <div
            className="chart-plot"
            onPointerMove={pick}
            onPointerLeave={() => setPicked(undefined)}
          >
            {view && drawn && (
              <>
                <svg
                  viewBox={`0 0 ${X} ${Y}`}
                  preserveAspectRatio="none"
                  role="img"
                  aria-label={`Peak of ${plural(view.peak, "listener")} between ${clock(view.start)} and now.`}
                >
                  <path className="chart-area" d={drawn.area} />
                  <path className="chart-line" d={drawn.line} />
                </svg>
                {point && (
                  <span
                    className="chart-cursor"
                    style={{ left: drawn.x(point.at) / (X / 100) + "%" }}
                  >
                    <i style={{ top: drawn.y(point.value) + "%" }} />
                  </span>
                )}
                {!view.points.length && (
                  <p className="chart-note">
                    History starts with the first listener.
                  </p>
                )}
              </>
            )}
          </div>
          <div className="chart-times" aria-hidden="true">
            {view && (
              <>
                <span>{clock(view.start)}</span>
                {/* Under two minutes the middle would repeat an end. */}
                {view.end - view.start >= 120000 && (
                  <span>{clock((view.start + view.end) / 2)}</span>
                )}
                <span>Now</span>
              </>
            )}
          </div>
        </div>
      )}
      {data && (
        <p className="listeners-day">
          <span>In the last 24 hours</span>
          <span>
            {/* The count is a few seconds newer than the history. */}
            <b>{count(Math.max(data.peak_listeners_24h, now))}</b> peak
          </span>
          <span>
            <b>{count(data.listener_starts_24h)}</b> connected
          </span>
          <span title="Estimated from IP addresses">
            <b>{count(data.unique_listeners_estimate_24h)}</b> unique, estimated
          </span>
        </p>
      )}
    </section>
  );
}

/** One stream's last hour, small enough to sit in its row. */
export function Trace({ mount }: { mount: string }) {
  const { data } = useLive<History>(historyPath(60, mount), 30000);
  if (!data) return <span className="trace" />;
  const view = series(data);
  view.points = downsample(view.points, 60);
  const { line, area } = paths(view);
  return (
    <svg
      className="trace"
      viewBox={`0 -6 ${X} ${Y + 12}`}
      preserveAspectRatio="none"
      role="img"
      aria-label={`Peak of ${plural(view.peak, "listener")} in the last hour`}
    >
      <path className="trace-base" d={`M0 ${Y}H${X}`} />
      {view.peak > 0 && (
        <>
          <path className="chart-area" d={area} />
          <path className="chart-line" d={line} />
        </>
      )}
    </svg>
  );
}
