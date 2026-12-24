import { Empty, Loading, LoadError, State } from "../components/bits";
import { Details, Raw } from "../components/Raw";
import { PageHead } from "../components/Shell";
import { Lines, Table } from "../components/Table";
import {
  bytes,
  count,
  DASH,
  duration,
  plural,
  sentence,
  words,
} from "../lib/format";
import { useLive } from "../lib/query";
import { href } from "../lib/router";
import type { HlsSession, HlsStream, Rendition } from "../lib/types";

const isDirectory = (stream: HlsStream) => stream.source === "directory";

export function Hls({ name }: { name: string }) {
  const { data: streams, error } = useLive<HlsStream[]>("/hls");
  const stream = streams?.find((s) => s.name === name);
  if (!streams)
    return (
      <>
        <PageHead title="HLS" />
        {error?.message.includes("disabled") ? (
          <Empty title="HLS is off">
            Add an <code>[adaptive]</code> table to quikcast.toml to serve HLS
            and DASH.
          </Empty>
        ) : error ? (
          <LoadError error={error} />
        ) : (
          <Loading rows={3} />
        )}
      </>
    );
  if (name)
    return (
      <>
        <PageHead title={name} back={["hls", "HLS"]} />
        {!stream ? (
          <Empty title="This stream is gone">
            Its producer stopped, or its folder was removed.
          </Empty>
        ) : isDirectory(stream) ? (
          <Sessions name={name} />
        ) : (
          <Renditions name={name} />
        )}
        {stream && (
          <Details title="Every stream field">
            <Raw data={{ ...stream }} />
          </Details>
        )}
      </>
    );
  return (
    <>
      <PageHead title="HLS" />
      {!streams.length ? (
        <Empty title="No HLS streams">
          One appears here when a producer uploads it or writes it to the HLS
          folder.
        </Empty>
      ) : (
        <Table
          label="HLS streams"
          rows={streams}
          id={(s) => s.name}
          empty=""
          columns={[
            {
              name: "Stream",
              kind: "wide",
              sort: (s) => s.name,
              cell: (s) => (
                <a className="row-link" href={href("hls", s.name)}>
                  {s.name}
                </a>
              ),
            },
            {
              name: "State",
              sort: (s) => s.state,
              cell: (s) => (
                <State
                  tone={s.state === "active" ? "live" : "warn"}
                  text={sentence(s.state)}
                />
              ),
            },
            {
              name: "Comes from",
              priority: "mid",
              cell: (s) => (isDirectory(s) ? "Folder" : "Upload"),
            },
            {
              name: "Contains",
              priority: "mid",
              cell: (s) =>
                isDirectory(s)
                  ? plural(s.playlist_count ?? 0, "playlist")
                  : plural(s.rendition_count ?? 0, "rendition"),
            },
            {
              name: "Stored",
              kind: "number",
              priority: "low",
              sort: (s) => Number(s.retained_bytes),
              cell: (s) => bytes(s.retained_bytes),
            },
            {
              name: "Listeners",
              kind: "number",
              sort: (s) => s.active_listeners ?? -1,
              cell: (s) =>
                isDirectory(s) ? (
                  count(s.active_listeners)
                ) : (
                  <span
                    className="quiet"
                    title="Not counted for uploaded streams"
                  >
                    {DASH}
                  </span>
                ),
            },
          ]}
        />
      )}
    </>
  );
}

/** Listeners of a folder stream, judged by who asked for files lately. */
export function Sessions({ name }: { name: string }) {
  const { data, error } = useLive<HlsSession[]>(
    `/hls/${encodeURIComponent(name)}/listeners`,
  );
  if (!data) return error ? <LoadError error={error} /> : <Loading />;
  return (
    <>
      <p className="page-note">
        HLS players fetch files instead of staying connected, so these are
        estimated from recent requests.
      </p>
      <Table
        label="Listener sessions"
        rows={data}
        id={(s) => s.id}
        empty="Nobody is listening right now."
        columns={[
          {
            name: "Address",
            sort: (s) => s.ip,
            cell: (s) => (
              <Lines first={<code>{s.ip}</code>} second={s.country} />
            ),
          },
          {
            name: "Player",
            kind: "wide",
            priority: "mid",
            cell: (s) => <Lines first={s.user_agent ?? "Not given"} />,
          },
          {
            name: "Listening for",
            sort: (s) => s.duration_seconds,
            cell: (s) => duration(Math.round(s.duration_seconds) * 1000),
          },
          {
            name: "Playlists",
            kind: "number",
            priority: "low",
            sort: (s) => Number(s.playlist_requests),
            cell: (s) => count(s.playlist_requests),
          },
          {
            name: "Segments",
            kind: "number",
            priority: "low",
            sort: (s) => Number(s.segment_requests),
            cell: (s) => count(s.segment_requests),
          },
          {
            name: "Sent",
            kind: "number",
            sort: (s) => Number(s.bytes_served),
            cell: (s) => bytes(s.bytes_served),
          },
        ]}
      />
    </>
  );
}

function Renditions({ name }: { name: string }) {
  const { data, error } = useLive<Rendition[]>(
    `/hls/${encodeURIComponent(name)}/renditions`,
  );
  if (!data) return error ? <LoadError error={error} /> : <Loading />;
  return (
    <>
      <Table
        label="Renditions"
        rows={data}
        id={(r) => r.name}
        empty="No renditions published yet."
        columns={[
          {
            name: "Rendition",
            kind: "wide",
            sort: (r) => r.name,
            cell: (r) => <Lines first={r.name} />,
          },
          {
            name: "Format",
            cell: (r) => `${r.codec.toUpperCase()} in ${words(r.container)}`,
          },
          {
            name: "Sequence",
            kind: "number",
            priority: "low",
            cell: (r) => count(r.media_sequence),
          },
          {
            name: "Segments",
            kind: "number",
            priority: "mid",
            cell: (r) =>
              count(
                String(
                  BigInt(r.media_object_count) +
                    BigInt(r.initialization_object_count),
                ),
              ),
          },
          {
            name: "Stored",
            kind: "number",
            priority: "mid",
            cell: (r) => bytes(r.retained_bytes),
          },
          {
            name: "Last published",
            cell: (r) =>
              r.last_publication_since ? (
                <span title={r.last_publication_since}>
                  {new Date(r.last_publication_since).toLocaleTimeString()}
                </span>
              ) : (
                DASH
              ),
          },
        ]}
      />
      {data.length > 0 && (
        <Details title="Every rendition field">
          <Raw data={Object.fromEntries(data.map((r) => [r.name, r]))} />
        </Details>
      )}
    </>
  );
}
