import { Search } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { Loading, LoadError } from "../components/bits";
import { PageHead } from "../components/Shell";
import { StreamTable } from "../components/StreamTable";
import { count, formatName, stationName, trackTitle } from "../lib/format";
import { useLive } from "../lib/query";
import type { Mount } from "../lib/types";

const VIEWS = [
  ["all", "All", () => true],
  ["on", "On air", (m: Mount) => Boolean(m.source)],
  ["off", "Off air", (m: Mount) => !m.source],
] as const;
type View = (typeof VIEWS)[number][0];

// Kept while moving between pages, so opening a mount and coming back loses nothing.
const kept: { query: string; view: View } = { query: "", view: "all" };
const keep = (next: Partial<typeof kept>) => ({ ...Object.assign(kept, next) });

export function Mounts() {
  const { data: mounts, error } = useLive<Mount[]>("/mounts");
  const [{ query, view }, setState] = useState(() => keep({}));
  const change = (next: Partial<typeof kept>) => setState(keep(next));
  const search = useRef<HTMLInputElement>(null);
  useEffect(() => {
    const focus = (event: KeyboardEvent) => {
      const typing = (event.target as Element).closest?.("input, dialog");
      if (event.key !== "/" || typing || event.metaKey || event.ctrlKey) return;
      event.preventDefault();
      search.current?.focus();
    };
    document.addEventListener("keydown", focus);
    return () => document.removeEventListener("keydown", focus);
  }, []);
  const words = query.trim().toLowerCase();
  const matches = (mounts ?? []).filter((m) =>
    [m.path, stationName(m), trackTitle(m), formatName(m), m.relay && "relay"]
      .join(" ")
      .toLowerCase()
      .includes(words),
  );
  const show = VIEWS.find(([id]) => id === view)![2];
  return (
    <>
      <PageHead title="Mounts" />
      {!mounts ? (
        error ? (
          <LoadError error={error} />
        ) : (
          <Loading />
        )
      ) : (
        <>
          <div className="toolbar">
            <div className="segments" role="group" aria-label="Show">
              {VIEWS.map(([id, name, test]) => (
                <button
                  key={id}
                  type="button"
                  aria-pressed={view === id}
                  onClick={() => change({ view: id })}
                >
                  {name} <span>{count(matches.filter(test).length)}</span>
                </button>
              ))}
            </div>
            <label className="search">
              <Search aria-hidden="true" />
              <input
                ref={search}
                type="search"
                aria-keyshortcuts="/"
                aria-label="Find a mount"
                placeholder="Mount, station, title or format"
                value={query}
                onChange={(event) => change({ query: event.target.value })}
              />
              <kbd aria-hidden="true">/</kbd>
            </label>
          </div>
          <StreamTable
            mounts={matches.filter(show)}
            empty={mounts.length ? "No mounts match." : undefined}
          />
        </>
      )}
    </>
  );
}
