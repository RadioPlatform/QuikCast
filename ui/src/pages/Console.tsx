import { useEffect, useState } from "react";
import { AddressContext } from "../components/address";
import { Loading } from "../components/bits";
import { ActionProvider } from "../components/Dialog";
import { PlayerProvider } from "../components/Player";
import { Shell } from "../components/Shell";
import { ApiError, getSession, toSignIn } from "../lib/api";
import { useRoute } from "../lib/router";
import type { Session } from "../lib/types";
import { Hls } from "./Hls";
import { Listeners } from "./Listeners";
import { MountPage } from "./MountPage";
import { Mounts } from "./Mounts";
import { Overview } from "./Overview";
import { Relays } from "./Relays";
import { System } from "./System";

function CurrentPage() {
  const { page, subject } = useRoute();
  switch (page) {
    case "mounts":
      return subject ? <MountPage key={subject} path={subject} /> : <Mounts />;
    case "relays":
      return <Relays />;
    case "hls":
      return <Hls key={subject} name={subject} />;
    case "listeners":
      return <Listeners />;
    case "system":
      return <System />;
    default:
      return <Overview />;
  }
}

export function Console() {
  const [session, setSession] = useState<Session>();
  const [error, setError] = useState("");
  useEffect(() => {
    let timer: ReturnType<typeof setTimeout>;
    let left = false;
    const start = async () => {
      try {
        const next = await getSession();
        if (!left) setSession(next);
      } catch (reason) {
        if (left) return;
        if (reason instanceof ApiError && reason.status === 401)
          return toSignIn();
        setError((reason as Error).message);
        timer = setTimeout(() => void start(), 3000);
      }
    };
    void start();
    return () => {
      left = true;
      clearTimeout(timer);
    };
  }, []);
  if (!session)
    return (
      <div className="starting">
        {error ? (
          <p role="alert">{error} Trying again every few seconds.</p>
        ) : (
          <Loading rows={3} />
        )}
      </div>
    );
  return (
    <AddressContext value={session}>
      <ActionProvider>
        <PlayerProvider address={session}>
          <Shell>
            <CurrentPage />
          </Shell>
        </PlayerProvider>
      </ActionProvider>
    </AddressContext>
  );
}
