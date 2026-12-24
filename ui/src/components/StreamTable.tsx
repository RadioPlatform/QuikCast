import {
  bytes,
  count,
  DASH,
  duration,
  formatName,
  mountCondition,
  stationName,
  trackTitle,
} from "../lib/format";
import { listenUrl } from "../lib/links";
import { href } from "../lib/router";
import type { Mount } from "../lib/types";
import { useAddress } from "./address";
import { CopyButton, State } from "./bits";
import { Trace } from "./Chart";
import { MountPlayButton } from "./Player";
import { Lines, Table, type Column } from "./Table";

/** Streams, with either their last hour (Overview) or their connection details (Mounts). */
export function StreamTable({
  mounts,
  traces = false,
  empty = "No mounts yet. Add one under [[mounts]] in quikcast.toml.",
}: {
  mounts: Mount[];
  traces?: boolean;
  empty?: string;
}) {
  const address = useAddress();
  const columns: Column<Mount>[] = [
    {
      name: "Mount",
      sort: (m) => m.path,
      cell: (m) => (
        <Lines
          first={
            <a className="row-link" href={href("mounts", m.path)}>
              {m.path}
            </a>
          }
          second={stationName(m)}
        />
      ),
    },
    {
      name: "State",
      sort: (m) => mountCondition(m).text,
      cell: (m) => <State {...mountCondition(m)} />,
    },
    {
      name: "Now playing",
      kind: "wide",
      priority: "mid",
      cell: (m) =>
        trackTitle(m) ? (
          <Lines first={trackTitle(m)} />
        ) : (
          <span className="quiet">{m.source ? "No title sent" : DASH}</span>
        ),
    },
    {
      name: "Format",
      priority: "low",
      sort: formatName,
      cell: (m) => formatName(m) || <span className="quiet">{DASH}</span>,
    },
    ...(traces
      ? [
          {
            name: "Last hour",
            priority: "low" as const,
            cell: (m: Mount) => <Trace mount={m.path} />,
          },
        ]
      : [
          {
            name: "Source",
            priority: "low" as const,
            sort: (m: Mount) => Number(m.source?.age_ms ?? -1),
            cell: (m: Mount) =>
              m.source ? (
                <span title={m.source.connected_since}>
                  {m.relay ? "Relay" : "Encoder"}, {duration(m.source.age_ms)}
                </span>
              ) : (
                <span className="quiet">{DASH}</span>
              ),
          },
          {
            name: "Backup",
            priority: "low" as const,
            sort: (m: Mount) => m.fallback ?? "",
            cell: (m: Mount) =>
              m.fallback ?? <span className="quiet">{DASH}</span>,
          },
          {
            name: "Delivered",
            kind: "number" as const,
            priority: "low" as const,
            sort: (m: Mount) => Number(m.bytes_served),
            cell: (m: Mount) => (
              <span title={m.bytes_served + " bytes"}>
                {bytes(m.bytes_served)}
              </span>
            ),
          },
        ]),
    {
      name: "Listeners",
      kind: "number",
      sort: (m) => m.active_listeners,
      cell: (m) => count(m.active_listeners),
    },
    {
      name: "Actions",
      kind: "end",
      cell: (m) => (
        <span className="row-actions">
          <CopyButton
            text={listenUrl(address, m.path)}
            label={"Copy address of " + m.path}
          />
          <MountPlayButton mount={m} />
        </span>
      ),
    },
  ];
  return (
    <Table
      label="Streams"
      columns={columns}
      rows={mounts}
      id={(m) => m.path}
      muted={(m) => !m.source}
      empty={empty}
    />
  );
}
