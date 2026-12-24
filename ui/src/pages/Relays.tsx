import { Empty, Loading, LoadError, State } from "../components/bits";
import { useActions } from "../components/Dialog";
import { Details, Raw } from "../components/Raw";
import { PageHead } from "../components/Shell";
import { Lines, Table } from "../components/Table";
import {
  count,
  DASH,
  duration,
  plural,
  relayCondition,
  relayProblem,
} from "../lib/format";
import { useLive } from "../lib/query";
import { reconnect } from "../lib/relayAction";
import { href } from "../lib/router";
import type { Relay } from "../lib/types";

export function Relays() {
  const { data: relays, error } = useLive<Relay[]>("/relays");
  const { confirm } = useActions();
  return (
    <>
      <PageHead title="Relays" />
      {!relays ? (
        error ? (
          <LoadError error={error} />
        ) : (
          <Loading rows={3} />
        )
      ) : !relays.length ? (
        <Empty title="No relays">
          A relay pulls a stream from another server onto a mount here. Add one
          under <code>[[relays]]</code> in quikcast.toml.
        </Empty>
      ) : (
        <>
          <Table
            label="Relays"
            rows={relays}
            id={(r) => r.mount}
            muted={(r) => relayCondition(r).tone === "off"}
            empty=""
            columns={[
              {
                name: "Mount",
                sort: (r) => r.mount,
                cell: (r) => (
                  <a className="row-link" href={href("mounts", r.mount)}>
                    {r.mount}
                  </a>
                ),
              },
              {
                name: "State",
                sort: (r) => relayCondition(r).text,
                cell: (r) => <State {...relayCondition(r)} />,
              },
              {
                name: "Origin",
                cell: (r) =>
                  r.current_upstream ? (
                    <Lines
                      first={<code>{r.current_upstream}</code>}
                      second={
                        r.upstream_count > 1 &&
                        plural(r.upstream_count, "origin") + " set up"
                      }
                    />
                  ) : (
                    <span className="quiet">{DASH}</span>
                  ),
              },
              {
                name: "Problem",
                kind: "wide",
                cell: (r) =>
                  relayProblem(r) ? (
                    <Lines
                      first={relayProblem(r)}
                      second={
                        r.state === "backoff" && r.retry_in_ms !== null
                          ? `Trying again in ${duration(r.retry_in_ms)}`
                          : ""
                      }
                    />
                  ) : (
                    <span className="quiet">None</span>
                  ),
              },
              {
                name: "Connected",
                priority: "mid",
                sort: (r) => Number(r.connection_age_ms ?? -1),
                cell: (r) =>
                  r.connection_age_ms === null ? (
                    <span className="quiet">{DASH}</span>
                  ) : (
                    <span title={r.connected_since ?? undefined}>
                      {duration(r.connection_age_ms)}
                    </span>
                  ),
              },
              {
                name: "Failed attempts",
                kind: "number",
                priority: "low",
                sort: (r) => Number(r.upstream_failures_total),
                cell: (r) => count(r.upstream_failures_total),
              },
              {
                name: "Failovers",
                kind: "number",
                priority: "low",
                sort: (r) => Number(r.failovers_total),
                cell: (r) => count(r.failovers_total),
              },
              {
                name: "Actions",
                kind: "end",
                cell: (r) => (
                  <button
                    type="button"
                    className="button is-small"
                    aria-label={"Reconnect " + r.mount}
                    onClick={() => void confirm(reconnect(r))}
                  >
                    Reconnect
                  </button>
                ),
              },
            ]}
          />
          <Details title="Every relay field">
            <Raw data={Object.fromEntries(relays.map((r) => [r.mount, r]))} />
          </Details>
        </>
      )}
    </>
  );
}
