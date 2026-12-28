import { TriangleAlert } from "lucide-react";
import { useActions } from "../components/Dialog";
import { useAddress } from "../components/address";
import {
  CopyButton,
  Empty,
  Loading,
  LoadError,
  Properties,
  State,
  type Property,
} from "../components/bits";
import { ListenerChart } from "../components/Chart";
import { PlayButton } from "../components/Player";
import { Details, Raw } from "../components/Raw";
import { PageHead } from "../components/Shell";
import { encodePath } from "../lib/api";
import {
  bytes,
  cannotPlay,
  count,
  DASH,
  dateTime,
  duration,
  formatName,
  mountCondition,
  plural,
  relayProblem,
  sentence,
  stationName,
  trackTitle,
} from "../lib/format";
import { listenUrl, PLAYLISTS } from "../lib/links";
import { reconnect } from "../lib/relayAction";
import { useLive } from "../lib/query";
import { href } from "../lib/router";
import type { Mount } from "../lib/types";

export function MountPage({ path }: { path: string }) {
  const { data: mount, error } = useLive<Mount>("/mounts" + encodePath(path));
  const address = useAddress();
  const { confirm } = useActions();
  const gone = error?.status === 404;
  if (!mount || gone)
    return (
      <>
        <PageHead title={path} back={["mounts", "Mounts"]} />
        {gone ? (
          <Empty title="This mount no longer exists">
            It was removed from the configuration, or its encoder left.
          </Empty>
        ) : error ? (
          <LoadError error={error} />
        ) : (
          <Loading />
        )}
      </>
    );
  const { source } = mount;
  const url = listenUrl(address, mount.path);
  const blocked = cannotPlay(mount);
  const audio: Property[] = source
    ? [
        ["Format", formatName(mount) || source.content_type],
        ...(source.sample_rate_hz
          ? [["Sample rate", count(source.sample_rate_hz) + " Hz"] as Property]
          : []),
        ...(source.channels ? [["Channels", source.channels] as Property] : []),
        ...(source.bits_per_sample
          ? [["Bit depth", source.bits_per_sample + " bit"] as Property]
          : []),
      ]
    : [];
  return (
    <>
      <PageHead title={mount.path} back={["mounts", "Mounts"]}>
        {mount.relay && (
          <button
            type="button"
            className="button"
            onClick={() => void confirm(reconnect(mount.relay!))}
          >
            Reconnect relay
          </button>
        )}
        {source && (
          <button
            type="button"
            className="button is-quiet-danger"
            onClick={() =>
              void confirm({
                method: "DELETE",
                path: `/console/api/sources${encodePath(mount.path)}?generation=${source.generation}`,
                title: "Disconnect source?",
                warning: `This cuts the audio on ${mount.path}. ${
                  mount.fallback
                    ? `Listeners move to ${mount.fallback} if it is on air.`
                    : "Its listeners are disconnected unless the mount plays silence."
                } The encoder may reconnect by itself.`,
                verb: "Disconnect",
              })
            }
          >
            Disconnect source
          </button>
        )}
      </PageHead>
      {mount.relay?.state === "backoff" && (
        <div className="notice" role="status">
          <TriangleAlert aria-hidden="true" />
          <p>
            <strong>
              {relayProblem(mount.relay) || "The origin did not answer"}.
            </strong>{" "}
            {mount.relay.retry_in_ms !== null &&
              `Trying again in ${duration(mount.relay.retry_in_ms)}. `}
            {plural(mount.relay.upstream_failures_total, "failed attempt")} so
            far.
          </p>
        </div>
      )}
      <section className="on-air">
        <PlayButton
          mount={mount.path}
          blocked={blocked}
          className="button is-primary"
        >
          Play
        </PlayButton>
        <div>
          <p className="on-air-title">
            {source
              ? trackTitle(mount) || stationName(mount) || "No title sent"
              : "Nothing on air"}
          </p>
          <p className="on-air-meta">
            <State {...mountCondition(mount)} />
            {trackTitle(mount) && stationName(mount) && (
              <span>{stationName(mount)}</span>
            )}
            {source && <span>for {duration(source.age_ms)}</span>}
            {blocked && source && <span>{blocked}</span>}
          </p>
        </div>
      </section>
      <div className="mount-body">
        <div>
          <ListenerChart now={mount.active_listeners} mount={mount.path} />
          <section className="block">
            <header>
              <h2>Listen</h2>
            </header>
            <div className="addresses">
              {[["Stream", ""] as const, ...PLAYLISTS].map(([name, suffix]) => (
                <div key={name}>
                  <span>{name}</span>
                  <code>{url + suffix}</code>
                  <CopyButton
                    text={url + suffix}
                    label={`Copy ${name} address`}
                  />
                </div>
              ))}
            </div>
            {!address.public_url && (
              <p className="quiet">
                {address.public_listener
                  ? "Based on the address of this page."
                  : "Guessed from the listen port."}{" "}
                If listeners use another one, set <code>public_url</code> under{" "}
                <code>[ui]</code>.
              </p>
            )}
          </section>
        </div>
        <aside aria-label="Mount details">
          <h2>Source</h2>
          <Properties
            items={
              source
                ? [
                    ["Connected as", mount.relay ? "Relay" : "Encoder"],
                    [
                      "From",
                      mount.relay ? (
                        <a href={href("relays")}>
                          {mount.relay.current_upstream ? (
                            <code>{mount.relay.current_upstream}</code>
                          ) : (
                            "Relay"
                          )}
                        </a>
                      ) : (
                        <code>{source.connection?.client_ip ?? DASH}</code>
                      ),
                    ],
                    [
                      "Software",
                      source.connection?.user_agent ?? DASH,
                      source.connection?.user_agent ?? undefined,
                    ],
                    ["Since", dateTime(source.connected_since)],
                    ...audio,
                  ]
                : [
                    [
                      "Last ended",
                      mount.last_source_disconnect_reason
                        ? sentence(mount.last_source_disconnect_reason)
                        : "Not since the server started",
                    ],
                  ]
            }
          />
          <h2>Listeners</h2>
          <Properties
            items={[
              [
                "Connected",
                <a key="link" href={href("listeners", mount.path)}>
                  {count(mount.active_listeners)}
                </a>,
              ],
              ["Limit", count(mount.effective_listener_limit)],
              [
                "Backup stream",
                mount.fallback ? (
                  <a href={href("mounts", mount.fallback)}>{mount.fallback}</a>
                ) : (
                  "None"
                ),
              ],
            ]}
          />
          <h2>Traffic since start</h2>
          <Properties
            items={[
              [
                "Received",
                bytes(mount.bytes_ingested),
                mount.bytes_ingested + " bytes",
              ],
              [
                "Delivered",
                bytes(mount.bytes_served),
                mount.bytes_served + " bytes",
              ],
            ]}
          />
        </aside>
      </div>
      <Details title="Everything the server knows about this mount">
        <Raw data={{ ...mount }} />
      </Details>
    </>
  );
}
