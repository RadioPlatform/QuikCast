import {
  Loading,
  LoadError,
  Properties,
  State,
  type Property,
} from "../components/bits";
import { useActions } from "../components/Dialog";
import { Details, Raw } from "../components/Raw";
import { PageHead } from "../components/Shell";
import { count, dateTime, duration, label, sentence } from "../lib/format";
import { useLive } from "../lib/query";
import type { ServerInfo, Stats } from "../lib/types";

const isSet = (value: unknown) =>
  Array.isArray(value) ? value.length > 0 : Boolean(value);
const yesNo = (value: boolean) => (value ? "Yes" : "No");

export function System() {
  const { data: server, error } = useLive<ServerInfo>("/server");
  const { data: stats } = useLive<Stats>("/stats");
  const { confirm } = useActions();
  if (!server)
    return (
      <>
        <PageHead title="System" />
        {error ? <LoadError error={error} /> : <Loading rows={8} />}
      </>
    );
  const accepting = server.state === "accepting";
  const rules = Object.entries(server.access ?? {}).filter(([, v]) => isSet(v));
  const signed = Object.keys(server.hls_listener_auth ?? {});
  const groups: [string, Property[]][] = [
    [
      "Server",
      [
        [
          "State",
          <State
            key="state"
            tone={accepting ? "live" : "warn"}
            text={accepting ? "Accepting connections" : sentence(server.state)}
          />,
        ],
        ...(server.drain_age_ms === null
          ? []
          : [["Draining for", duration(server.drain_age_ms)] as Property]),
        ["Version", server.version],
        ["Uptime", duration(server.uptime_ms)],
        ["Started", dateTime(server.started_at)],
      ],
    ],
    [
      "Configuration",
      [
        ["Loaded", dateTime(server.config_committed_at)],
        [
          "Reloads",
          count(String(BigInt(server.config_generation) - 1n)),
          "Successful reloads since the server started",
        ],
        ["GeoIP database", server.geoip_loaded ? "Loaded" : "Not loaded"],
        ["Mounts with access rules", yesNo(server.mount_access_enabled)],
        ["Signed HLS streams", signed.length ? signed.join(", ") : "None"],
      ],
    ],
    [
      "Limits",
      Object.entries(server.limits).map(([key, value]) => [
        label(key.replace(/^max_/, "")),
        count(value),
      ]),
    ],
    [
      "Access rules for every mount",
      rules.length
        ? rules.map(([key, value]) => [
            label(key),
            Array.isArray(value) ? value.join(", ") : String(value),
          ])
        : [["Rules", "None"]],
    ],
  ];
  return (
    <>
      <PageHead title="System" />
      <div className="property-groups">
        {groups.map(([name, items]) => (
          <section key={name}>
            <h2>{name}</h2>
            <Properties items={items} />
          </section>
        ))}
      </div>
      <Details title="What this version can do">
        <ul className="tags">
          {server.capabilities.map((name) => (
            <li key={name}>{name}</li>
          ))}
        </ul>
      </Details>
      {stats && (
        <Details title="Every counter">
          <Raw data={{ ...stats }} />
        </Details>
      )}
      <section className="drain">
        <div>
          <h2>Stop accepting connections</h2>
          <p>
            New listeners and sources are refused, and current ones keep going
            until they leave. Only a restart undoes this.
          </p>
        </div>
        <button
          type="button"
          className="button is-quiet-danger"
          disabled={!accepting}
          onClick={() =>
            void confirm({
              method: "POST",
              path: "/console/api/server/drain",
              title: "Stop accepting connections?",
              warning:
                "New listeners and sources will be refused. Restart the server to accept connections again.",
              verb: "Stop accepting",
            })
          }
        >
          {accepting ? "Stop accepting" : "Already stopped"}
        </button>
      </section>
    </>
  );
}
