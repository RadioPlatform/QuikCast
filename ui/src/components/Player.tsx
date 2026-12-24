import { Play, Square, Volume2, VolumeX, X } from "lucide-react";
import {
  createContext,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { cannotPlay, trackTitle } from "../lib/format";
import { listenUrl, type Address } from "../lib/links";
import { useLive } from "../lib/query";
import type { Mount } from "../lib/types";

type Status = "connecting" | "live" | "buffering" | "stopped" | "failed";
interface Playing {
  mount: string;
  status: Status;
}
interface Player {
  playing: Playing | null;
  /** The mount being streamed right now, if any. */
  active: string | null;
  play: (mount: string) => void;
  stop: () => void;
  close: () => void;
  audio: HTMLAudioElement;
}
const PlayerContext = createContext<Player | null>(null);
export const usePlayer = () => useContext(PlayerContext)!;

function connect(audio: HTMLAudioElement, url: string) {
  audio.src = url;
  return audio.play();
}
function disconnect(audio: HTMLAudioElement) {
  // Without its address the element reports nothing more, so this is not an error.
  audio.removeAttribute("src");
  audio.load();
}
function setLoudness(audio: HTMLAudioElement, volume: number, muted: boolean) {
  audio.volume = volume / 100;
  audio.muted = muted || volume === 0;
}

/**
 * One stream at a time, straight from the listener address. A live stream has no pause:
 * stopping drops the connection, and playing again joins the live edge.
 */
export function PlayerProvider({
  address,
  children,
}: {
  address: Address;
  children: ReactNode;
}) {
  const [audio] = useState(() => {
    const node = document.createElement("audio");
    node.preload = "none";
    return node;
  });
  const [playing, setPlaying] = useState<Playing | null>(null);

  const controls = useMemo(() => {
    const status = (next: Status) =>
      setPlaying((now) => now && { ...now, status: next });
    return {
      status,
      play(mount: string) {
        setPlaying({ mount, status: "connecting" });
        connect(audio, listenUrl(address, mount))?.catch((error: unknown) => {
          // A newer press of Play replaced this one.
          if ((error as Error).name === "AbortError") return;
          if (audio.hasAttribute("src")) status("failed");
        });
      },
      stop() {
        disconnect(audio);
        status("stopped");
      },
      close() {
        disconnect(audio);
        setPlaying(null);
      },
    };
  }, [address, audio]);

  useEffect(() => {
    const on = (names: string[], action: () => void) => {
      const guarded = () => audio.hasAttribute("src") && action();
      names.forEach((name) => audio.addEventListener(name, guarded));
      return () =>
        names.forEach((name) => audio.removeEventListener(name, guarded));
    };
    const off = [
      on(["playing"], () => controls.status("live")),
      on(["waiting", "stalled"], () => controls.status("buffering")),
      on(["error", "ended"], () => controls.status("failed")),
      // Paused from outside the page, by a media key for example.
      on(["pause"], () => !audio.ended && !audio.error && controls.stop()),
    ];
    return () => off.forEach((remove) => remove());
  }, [audio, controls]);
  useEffect(() => () => controls.close(), [controls]);

  const active =
    playing && playing.status !== "stopped" && playing.status !== "failed"
      ? playing.mount
      : null;
  const { play, stop, close } = controls;
  const value = useMemo(
    () => ({ playing, active, play, stop, close, audio }),
    [playing, active, play, stop, close, audio],
  );
  return <PlayerContext value={value}>{children}</PlayerContext>;
}

/** Play, or Stop while this mount is the one playing. */
export function PlayButton({
  mount,
  blocked = "",
  className = "icon-button",
  children,
}: {
  mount: string;
  blocked?: string;
  className?: string;
  children?: ReactNode;
}) {
  const player = usePlayer();
  const on = player.active === mount;
  const verb = on ? "Stop" : "Play";
  return (
    <button
      type="button"
      className={className + (on ? " is-playing" : "")}
      title={on ? verb : blocked || verb}
      aria-label={`${verb} ${mount}`}
      disabled={!on && Boolean(blocked)}
      onClick={() => (on ? player.stop() : player.play(mount))}
    >
      {on ? <Square fill="currentColor" /> : <Play fill="currentColor" />}
      {children && (on ? "Stop" : children)}
    </button>
  );
}
export const MountPlayButton = ({ mount }: { mount: Mount }) => (
  <PlayButton mount={mount.path} blocked={cannotPlay(mount)} />
);

const STATUS: Record<Status, string> = {
  connecting: "Connecting…",
  live: "Live",
  buffering: "Buffering…",
  stopped: "Stopped",
  failed: "Could not play. It may be off air, or a format this browser lacks.",
};

export function PlayerBar() {
  const { playing, audio, close } = usePlayer();
  const { data: mounts } = useLive<Mount[]>(playing ? "/mounts" : null);
  const [seconds, setSeconds] = useState(0);
  const [volume, setVolume] = useState(100);
  const [muted, setMuted] = useState(false);
  const previous = useRef(100);
  useEffect(() => {
    const tick = () => setSeconds(Math.floor(audio.currentTime || 0));
    audio.addEventListener("timeupdate", tick);
    return () => audio.removeEventListener("timeupdate", tick);
  }, [audio]);
  useEffect(() => {
    setLoudness(audio, volume, muted);
  }, [audio, volume, muted]);
  if (!playing) return null;
  const mount = mounts?.find((m) => m.path === playing.mount);
  const title = mount && trackTitle(mount);
  const silent = muted || volume === 0;
  const time = `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
  return (
    <section className="player" aria-label="Player">
      <PlayButton mount={playing.mount} className="player-toggle" />
      <div className="player-text">
        <strong title={title || playing.mount}>{title || playing.mount}</strong>
        <span className={"player-status is-" + playing.status}>
          {title && <span>{playing.mount}</span>}
          <span role="status">{STATUS[playing.status]}</span>
          {playing.status === "live" && <span>{time}</span>}
        </span>
      </div>
      <div className="player-volume">
        <button
          type="button"
          className="icon-button"
          aria-label={silent ? "Unmute" : "Mute"}
          onClick={() => {
            if (silent && volume === 0) setVolume(previous.current);
            setMuted(!silent);
          }}
        >
          {silent ? <VolumeX /> : <Volume2 />}
        </button>
        <input
          type="range"
          min="0"
          max="100"
          aria-label="Volume"
          value={muted ? 0 : volume}
          style={{ "--level": (muted ? 0 : volume) + "%" } as object}
          onChange={(event) => {
            const next = Number(event.target.value);
            if (next > 0) previous.current = next;
            setMuted(false);
            setVolume(next);
          }}
        />
      </div>
      <button
        type="button"
        className="icon-button"
        aria-label="Close player"
        onClick={close}
      >
        <X />
      </button>
    </section>
  );
}
