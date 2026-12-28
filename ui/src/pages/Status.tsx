import { ChevronDown } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import {
  Brand,
  CopyButton,
  Empty,
  Loading,
  ThemeSwitch,
} from "../components/bits";
import { PlayButton, PlayerProvider, usePlayer } from "../components/Player";
import { prefix, request } from "../lib/api";
import { plural } from "../lib/format";
import { listenUrl, PLAYLISTS, type Address } from "../lib/links";
import type { PublicStatus } from "../lib/types";

const REPOSITORY = "https://github.com/RadioPlatform/QuikCast";

/** `<details>` stays open until its summary is used again, so a menu needs help to close. */
function closeMenusOnLeave() {
  const close = (event: Event) => {
    const escape = event instanceof KeyboardEvent;
    if (escape && event.key !== "Escape") return;
    for (const menu of document.querySelectorAll<HTMLDetailsElement>(
      "details.open-in[open]",
    )) {
      // A press inside the menu is using it; choosing from it closes it on "click".
      const inside = menu.contains(event.target as Node);
      const chose = (event.target as Element).closest?.("a");
      if (event.type === "pointerdown" && inside) continue;
      if (event.type === "click" && !(inside && chose)) continue;
      menu.open = false;
      if (escape && inside) menu.querySelector("summary")?.focus();
    }
  };
  const events = ["pointerdown", "click", "keydown"];
  for (const name of events) document.addEventListener(name, close);
  return () => {
    for (const name of events) document.removeEventListener(name, close);
  };
}

/** The public page: what is on, and every way to listen to it. */
export function Status() {
  const [status, setStatus] = useState<PublicStatus>();
  const [error, setError] = useState("");
  useEffect(() => {
    let timer: ReturnType<typeof setTimeout>;
    let busy = false;
    let left = false;
    const load = async () => {
      clearTimeout(timer);
      if (document.hidden || busy) return;
      busy = true;
      try {
        const next = await request<PublicStatus>("/console/status");
        if (!left) {
          setStatus(next);
          setError("");
        }
      } catch (reason) {
        if (!left) setError((reason as Error).message);
      }
      busy = false;
      if (!left) timer = setTimeout(() => void load(), 3000);
    };
    void load();
    const wake = () => void load();
    document.addEventListener("visibilitychange", wake);
    return () => {
      left = true;
      clearTimeout(timer);
      document.removeEventListener("visibilitychange", wake);
    };
  }, []);
  useEffect(closeMenusOnLeave, []);
  return (
    <div className="public">
      <header className="public-head">
        <Brand href={prefix + "/"} />
        <div>
          {status && <span className="quiet">{status.version}</span>}
          <a
            className="icon-button"
            href={REPOSITORY}
            target="_blank"
            rel="noopener noreferrer"
            aria-label="Quikcast on GitHub"
            title="Quikcast on GitHub"
          >
            <svg viewBox="0 0 24 24" className="is-solid" aria-hidden="true">
              <path d="M12 .297c-6.63 0-12 5.373-12 12 0 5.303 3.438 9.8 8.205 11.385.6.113.82-.258.82-.577 0-.285-.01-1.04-.015-2.04-3.338.724-4.042-1.61-4.042-1.61C4.422 18.07 3.633 17.7 3.633 17.7c-1.087-.744.084-.729.084-.729 1.205.084 1.838 1.236 1.838 1.236 1.07 1.835 2.809 1.305 3.495.998.108-.776.417-1.305.76-1.605-2.665-.3-5.466-1.332-5.466-5.93 0-1.31.465-2.38 1.235-3.22-.135-.303-.54-1.523.105-3.176 0 0 1.005-.322 3.3 1.23.96-.267 1.98-.399 3-.405 1.02.006 2.04.138 3 .405 2.28-1.552 3.285-1.23 3.285-1.23.645 1.653.24 2.873.12 3.176.765.84 1.23 1.91 1.23 3.22 0 4.61-2.805 5.625-5.475 5.921.42.36.81 1.096.81 2.22 0 1.606-.015 2.896-.015 3.286 0 .315.21.69.825.57C20.565 22.092 24 17.592 24 12.297c0-6.627-5.373-12-12-12" />
            </svg>
          </a>
          <ThemeSwitch />
        </div>
      </header>
      <main>
        {error && (
          <div className="notice is-bad" role="alert">
            <p>
              <strong>The station status could not be loaded.</strong> {error}{" "}
              Trying again every few seconds.
            </p>
          </div>
        )}
        {status ? <Streams status={status} /> : !error && <Loading rows={3} />}
      </main>
    </div>
  );
}

function Streams({ status }: { status: PublicStatus }) {
  const { public_url, listen_port, tls, public_listener } = status;
  // The same object while the values stay the same, or each refresh would stop audio.
  const address = useMemo(
    () => ({ public_url, listen_port, tls, public_listener }),
    [public_url, listen_port, tls, public_listener],
  );
  return (
    <>
      {status.state !== "running" && (
        <div className="notice" role="status">
          <p>
            <strong>
              {status.state === "draining"
                ? "Not accepting new listeners"
                : "Shutting down"}
            </strong>
          </p>
        </div>
      )}
      {status.mounts.length ? (
        <PlayerProvider address={address}>
          <h1>Streams</h1>
          <ul className="streams">
            {status.mounts.map((mount) => (
              <Stream key={mount.mount} stream={mount} address={address} />
            ))}
          </ul>
        </PlayerProvider>
      ) : (
        <Empty title="No public streams">Nothing is shared here yet.</Empty>
      )}
    </>
  );
}

function Stream({
  stream,
  address,
}: {
  stream: PublicStatus["mounts"][number];
  address: Address;
}) {
  const { playing, active, stop } = usePlayer();
  const { mount, available } = stream;
  const url = listenUrl(address, mount);
  const mine = playing?.mount === mount ? playing.status : undefined;
  const lost = active === mount && !available;
  useEffect(() => {
    if (lost) stop();
  }, [lost, stop]);
  const facts = available
    ? [
        stream.codec?.toUpperCase() || "Live",
        stream.bitrate_kbps && `${stream.bitrate_kbps} kbps`,
        stream.listeners !== null && plural(stream.listeners, "listener"),
      ].filter(Boolean)
    : ["Offline"];
  return (
    <li className={available ? undefined : "is-muted"}>
      <PlayButton
        mount={mount}
        className="stream-play"
        blocked={available ? "" : "Offline"}
      />
      <div className="stream-name">
        <h2>{stream.name || mount}</h2>
        {stream.title && <p className="stream-title">{stream.title}</p>}
        <p>
          <span role="status">
            {mine === "connecting" && "Connecting…"}
            {mine === "buffering" && "Buffering…"}
            {mine === "live" && "Playing"}
            {mine === "failed" && "This stream could not be played."}
          </span>
          {stream.name && <span>{mount}</span>}
          {facts.map((fact) => (
            <span key={fact as string}>{fact}</span>
          ))}
        </p>
      </div>
      <div className="stream-links">
        {/* One shared name, so opening a menu closes the others. */}
        <details className="open-in" name="open-in">
          <summary className="button is-small">
            Open in player
            <ChevronDown aria-hidden="true" />
          </summary>
          <ul>
            <li>
              <a href={url}>Stream</a>
            </li>
            {PLAYLISTS.map(([name, suffix]) => (
              <li key={name}>
                <a href={url + suffix}>{name}</a>
              </li>
            ))}
          </ul>
        </details>
        <CopyButton text={url} label={"Copy address of " + mount} />
      </div>
    </li>
  );
}
