import { TriangleAlert } from "lucide-react";
import type { ReactNode } from "react";
import { Loading, LoadError, Properties } from "../components/bits";
import { ListenerChart } from "../components/Chart";
import { PageHead } from "../components/Shell";
import { StreamTable } from "../components/StreamTable";
import {
  bytes,
  count,
  duration,
  plural,
  relayProblem,
  sourceProblem,
} from "../lib/format";
import { useLive } from "../lib/query";
import { href } from "../lib/router";
import type { Count, Mount, Relay, Stats } from "../lib/types";

const SHOWN = 8;
const lowerFirst = (text: string) =>
  text.charAt(0).toLowerCase() + text.slice(1);

export function Overview() {
  const { data: stats, error } = useLive<Stats>("/stats");
  const { data: mounts } = useLive<Mount[]>("/mounts");
  const { data: relays } = useLive<Relay[]>("/relays");
  if (!stats || !mounts)
    return (
      <>
        <PageHead title="Overview" />
        {error ? <LoadError error={error} /> : <Loading rows={8} />}
      </>
    );
  // On air first, then the most listened to: the order an operator worries in.
  const ranked = mounts.toSorted(
    (a, b) =>
      Number(Boolean(b.source)) - Number(Boolean(a.source)) ||
      b.active_listeners - a.active_listeners ||
      a.path.localeCompare(b.path),
  );
  const refused: [string, Count][] = [
    ["Wrong source password", stats.source_auth_denials_total],
    ["Mount already had a source", stats.source_conflicts_total],
    ["Access rules", stats.listener_acl_denials_total],
    ["Signed links", stats.listener_signed_auth_denials_total],
    ["HLS uploads", stats.hls_rejections_total],
  ];
  const seen = refused.filter(([, n]) => String(n) !== "0");
  return (
    <>
      <PageHead title="Overview" />
      <Attention stats={stats} mounts={mounts} relays={relays ?? []} />
      <div className="overview">
        <ListenerChart now={stats.active_listeners} />
        <section className="block">
          <header>
            <h2>Streams</h2>
            {ranked.length > SHOWN && (
              <a href={href("mounts")}>All {count(ranked.length)} mounts</a>
            )}
          </header>
          <StreamTable mounts={ranked.slice(0, SHOWN)} traces />
        </section>
        <aside aria-label="Server totals">
          <Properties
            items={[
              [
                "On air",
                `${count(stats.active_sources)} of ${plural(stats.configured_mounts, "mount")}`,
              ],
              [
                "Relays connected",
                stats.relays.configured
                  ? `${count(stats.relays.connected)} of ${count(stats.relays.configured)}`
                  : "None set up",
              ],
              ["HLS streams", count(stats.hls.stream_count)],
              [
                "Received",
                bytes(stats.bytes_ingested_total),
                stats.bytes_ingested_total + " bytes since the server started",
              ],
              [
                "Delivered",
                bytes(stats.bytes_served_total),
                stats.bytes_served_total + " bytes since the server started",
              ],
            ]}
          />
          <h2>Refused since start</h2>
          {seen.length ? (
            <Properties items={seen.map(([name, n]) => [name, count(n)])} />
          ) : (
            <p className="quiet">Nobody has been turned away.</p>
          )}
        </aside>
      </div>
    </>
  );
}

/** Only what needs someone: when all is well this takes no space at all. */
function Attention({
  stats,
  mounts,
  relays,
}: {
  stats: Stats;
  mounts: Mount[];
  relays: Relay[];
}) {
  const items: { key: string; body: ReactNode; link?: string }[] = [];
  if (stats.state !== "accepting")
    items.push({
      key: "state",
      body:
        stats.state === "draining" ? (
          <>
            <strong>Not accepting connections.</strong> New listeners and
            sources are refused until the server restarts.
          </>
        ) : (
          <strong>The server is shutting down.</strong>
        ),
    });
  for (const relay of relays)
    if (relay.state === "backoff")
      items.push({
        key: "relay" + relay.mount,
        link: href("mounts", relay.mount),
        body: (
          <>
            <strong>{relay.mount}</strong> is not relaying:{" "}
            {lowerFirst(relayProblem(relay) || "the origin did not answer")}.{" "}
            {relay.retry_in_ms !== null &&
              `Trying again in ${duration(relay.retry_in_ms)}.`}
          </>
        ),
      });
  for (const mount of mounts) {
    const problem = sourceProblem(mount);
    if (problem)
      items.push({
        key: "mount" + mount.path,
        link: href("mounts", mount.path),
        body: (
          <>
            <strong>{mount.path}</strong> is off air: {problem}.
            {mount.fallback && ` Listeners move to ${mount.fallback}.`}
          </>
        ),
      });
  }
  if (!items.length) return null;
  return (
    <ul className="attention" aria-label="Needs attention">
      {items.slice(0, 4).map(({ key, body, link }) => (
        <li key={key}>
          <TriangleAlert aria-hidden="true" />
          <p>{body}</p>
          {link && <a href={link}>View</a>}
        </li>
      ))}
      {items.length > 4 && (
        <li className="quiet">And {items.length - 4} more.</li>
      )}
    </ul>
  );
}
