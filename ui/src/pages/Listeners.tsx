import { useState } from "react";
import {
  CopyButton,
  Empty,
  Loading,
  LoadError,
  Properties,
} from "../components/bits";
import { Dialog, useActions } from "../components/Dialog";
import { Details, Raw } from "../components/Raw";
import { Select } from "../components/Select";
import { PageHead } from "../components/Shell";
import { Lines, Table } from "../components/Table";
import { bytes, clock, dateTime, duration, plural } from "../lib/format";
import { playerName } from "../lib/players";
import { useLive } from "../lib/query";
import { href, useRoute } from "../lib/router";
import type { HlsStream, Listener, Mount } from "../lib/types";
import { Sessions } from "./Hls";

const addressOf = (listener: Listener) =>
  listener.connection?.client_ip ??
  listener.connection?.remote_address ??
  "Unknown address";

export function Listeners() {
  // The choice lives in the address, so a reload or a shared link keeps it.
  const { subject } = useRoute();
  const { data: mounts, error } = useLive<Mount[]>("/mounts");
  const { data: hls } = useLive<HlsStream[]>("/hls", 10000);
  if (!mounts)
    return (
      <>
        <PageHead title="Listeners" />
        {error ? <LoadError error={error} /> : <Loading />}
      </>
    );
  const options = [
    ...mounts.map((m) => ({
      value: m.path,
      label: m.path,
      note: plural(m.active_listeners, "listener"),
    })),
    // Folder streams have no mount; a mount path always starts with "/".
    ...(hls ?? [])
      .filter((s) => s.source === "directory")
      .map((s) => ({
        value: "/hls:" + s.name,
        label: "HLS " + s.name,
        note: plural(s.active_listeners ?? 0, "listener"),
      })),
  ];
  const busiest = mounts.toSorted(
    (a, b) => b.active_listeners - a.active_listeners,
  )[0]?.path;
  const chosen = options.some((o) => o.value === subject)
    ? subject
    : (busiest ?? options[0]?.value);
  return (
    <>
      <PageHead title="Listeners">
        {chosen && (
          <Select
            id="listener-mount"
            label="Stream"
            options={options}
            value={chosen}
            onChange={(value) => {
              location.hash = href("listeners", value);
            }}
          />
        )}
      </PageHead>
      {!chosen ? (
        <Empty title="No streams yet">
          Listeners appear once a mount exists.
        </Empty>
      ) : chosen.startsWith("/hls:") ? (
        <Sessions name={chosen.slice(5)} />
      ) : (
        <Connections key={chosen} mount={chosen} />
      )}
    </>
  );
}

function Connections({ mount }: { mount: string }) {
  const [after, setAfter] = useState("");
  const [open, setOpen] = useState<Listener>();
  const { confirm } = useActions();
  const { data, error } = useLive<{
    items: Listener[];
    next_after: string | null;
  }>(
    `/listeners?mount=${encodeURIComponent(mount)}&limit=100` +
      (after && "&after=" + after),
  );
  if (!data) return error ? <LoadError error={error} /> : <Loading />;
  const disconnect = (listener: Listener) =>
    confirm({
      method: "DELETE",
      path: "/console/api/listeners/" + listener.id,
      title: "Disconnect listener?",
      warning: `${addressOf(listener)} stops hearing ${mount}. Most players reconnect by themselves.`,
      verb: "Disconnect",
    });
  const moved = data.items.some(
    (l) => l.serving_mount && l.serving_mount !== l.requested_mount,
  );
  return (
    <>
      <Table
        dense
        label={"Listeners on " + mount}
        rows={data.items}
        id={(l) => l.id}
        empty={
          after ? "No more listeners." : `Nobody is listening to ${mount}.`
        }
        columns={[
          {
            name: "Address",
            sort: addressOf,
            cell: (l) => (
              <button
                type="button"
                className="row-link"
                title="Show details"
                onClick={() => setOpen(l)}
              >
                <code>{addressOf(l)}</code>
              </button>
            ),
          },
          {
            name: "Player",
            kind: "wide",
            priority: "mid",
            sort: (l) => playerName(l.connection?.user_agent),
            cell: (l) => (
              <span title={l.connection?.user_agent ?? undefined}>
                <Lines first={playerName(l.connection?.user_agent)} />
              </span>
            ),
          },
          ...(moved
            ? [
                {
                  name: "Hearing",
                  cell: (l: Listener) => l.serving_mount ?? l.requested_mount,
                },
              ]
            : []),
          {
            name: "Listening for",
            sort: (l) => Number(l.duration_ms),
            cell: (l) => (
              <span title={"Since " + clock(l.connected_since)}>
                {duration(l.duration_ms)}
              </span>
            ),
          },
          {
            name: "Sent",
            kind: "number",
            priority: "low",
            sort: (l) => Number(l.bytes_sent),
            cell: (l) => bytes(l.bytes_sent),
          },
          {
            name: "Actions",
            kind: "end",
            cell: (l) => (
              <button
                type="button"
                className="button is-small is-quiet-danger"
                aria-label={"Disconnect " + addressOf(l)}
                onClick={() => void disconnect(l)}
              >
                Disconnect
              </button>
            ),
          },
        ]}
      />
      {(after || data.next_after) && (
        <div className="pages">
          <button
            type="button"
            className="button"
            disabled={!after}
            onClick={() => setAfter("")}
          >
            First page
          </button>
          <button
            type="button"
            className="button"
            disabled={!data.next_after}
            onClick={() => setAfter(data.next_after ?? "")}
          >
            Next 100
          </button>
        </div>
      )}
      {open && (
        <Dialog
          sheet
          title={<code>{addressOf(open)}</code>}
          onClose={() => setOpen(undefined)}
        >
          <Properties
            items={[
              ["Player", open.connection?.user_agent ?? "Not given"],
              ["Asked for", open.requested_mount],
              ["Hearing", open.serving_mount ?? open.requested_mount],
              ["Connected", dateTime(open.connected_since)],
              ["Listening for", duration(open.duration_ms)],
              ["Sent", bytes(open.bytes_sent), open.bytes_sent + " bytes"],
              [
                "ID",
                <span className="with-copy" key="id">
                  <code>{open.id}</code>
                  <CopyButton text={open.id} label="Copy ID" />
                </span>,
              ],
            ]}
          />
          <Details title="Every field">
            <Raw data={{ ...open }} />
          </Details>
          <footer>
            <button
              type="button"
              className="button is-quiet-danger"
              onClick={async () => {
                const listener = open;
                if (await disconnect(listener)) setOpen(undefined);
              }}
            >
              Disconnect
            </button>
          </footer>
        </Dialog>
      )}
    </>
  );
}
