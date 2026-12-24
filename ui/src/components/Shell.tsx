import { ChevronRight, LogOut, TriangleAlert, X } from "lucide-react";
import { useEffect, useRef, useState, type ReactNode } from "react";
import { getSession, prefix, request, toSignIn } from "../lib/api";
import { clock, count } from "../lib/format";
import { useHealth, useLive } from "../lib/query";
import { href, useRoute, type Page } from "../lib/router";
import type { Stats } from "../lib/types";
import { Brand, ThemeSwitch } from "./bits";
import { useActions } from "./Dialog";
import { NAV_ICONS } from "./navIcons";
import { PlayerBar } from "./Player";

const NAV: [Page, string, (s: Stats) => number | null][] = [
  ["overview", "Overview", () => null],
  ["mounts", "Mounts", (s) => s.configured_mounts],
  ["relays", "Relays", (s) => s.relays.configured],
  ["hls", "HLS", (s) => s.hls.stream_count],
  ["listeners", "Listeners", (s) => s.active_listeners],
  ["system", "System", () => null],
];

export function Shell({ children }: { children: ReactNode }) {
  const { page } = useRoute();
  const { data: stats } = useLive<Stats>("/stats");
  const [leaving, setLeaving] = useState(false);
  const actions = useActions();
  const [signOutError, setSignOutError] = useState("");
  async function signOut() {
    setLeaving(true);
    try {
      const { csrf } = await getSession();
      await request("/console/logout", { method: "POST", csrf });
      toSignIn(false);
    } catch (error) {
      setSignOutError("Sign out failed: " + (error as Error).message);
      setLeaving(false);
    }
  }
  return (
    <div className="shell">
      <a
        className="skip-link"
        href="#main"
        onClick={(event) => {
          // The address after "#" is the page, so move focus without changing it.
          event.preventDefault();
          document.querySelector<HTMLElement>("#main")?.focus();
        }}
      >
        Skip to content
      </a>
      <aside className="side">
        <Brand href={prefix + "/console"} />
        <nav aria-label="Console">
          {NAV.map(([target, name, total]) => {
            const [Outline, Solid] = NAV_ICONS[target];
            const n = stats && total(stats);
            const failing = target === "relays" && stats?.relays.backoff;
            return (
              <a
                key={target}
                href={href(target)}
                aria-current={page === target ? "page" : undefined}
              >
                {page === target ? <Solid /> : <Outline aria-hidden="true" />}
                <span>{name}</span>
                {failing ? (
                  <span
                    className="nav-alert"
                    title={count(stats.relays.backoff) + " retrying"}
                  >
                    <TriangleAlert aria-hidden="true" />
                    <span className="sr-only">, needs attention</span>
                  </span>
                ) : null}
                {n ? <span className="nav-count">{count(n)}</span> : null}
              </a>
            );
          })}
        </nav>
        <div className="side-end">
          <ThemeSwitch />
          <button
            type="button"
            className="sign-out"
            disabled={leaving}
            onClick={() => void signOut()}
          >
            <LogOut aria-hidden="true" />
            <span>Sign out</span>
          </button>
        </div>
      </aside>
      <main id="main" tabIndex={-1}>
        <Unreachable />
        {[
          [actions.error, actions.dismiss] as const,
          [signOutError, () => setSignOutError("")] as const,
        ].map(
          ([text, dismiss], i) =>
            text && (
              <div className="notice is-bad" role="alert" key={i}>
                <TriangleAlert aria-hidden="true" />
                <p>{text}</p>
                <button
                  type="button"
                  className="icon-button"
                  aria-label="Dismiss"
                  onClick={dismiss}
                >
                  <X />
                </button>
              </div>
            ),
        )}
        {children}
      </main>
      <PlayerBar />
    </div>
  );
}

/** Old numbers must never pass for current ones. */
function Unreachable() {
  const { failing, lastOk } = useHealth();
  if (!failing) return null;
  return (
    <div className="notice is-bad" role="alert">
      <TriangleAlert aria-hidden="true" />
      <p>
        <strong>Quikcast is not answering.</strong>{" "}
        {lastOk
          ? `Everything below is from ${clock(lastOk)}.`
          : "Nothing has loaded yet."}{" "}
        Trying again every few seconds.
      </p>
    </div>
  );
}

/** Page title and its actions. Focus lands on the title after moving between pages. */
export function PageHead({
  title,
  back,
  children,
}: {
  title: string;
  back?: [Page, string];
  children?: ReactNode;
}) {
  const heading = useRef<HTMLHeadingElement>(null);
  useEffect(() => {
    document.title = `${title} · Quikcast`;
    if (navigated) heading.current?.focus({ preventScroll: true });
    navigated = true;
    window.scrollTo?.(0, 0);
  }, [title]);
  return (
    <header className="page-head">
      {back && (
        <a className="page-back" href={href(back[0])}>
          {back[1]}
          <ChevronRight aria-hidden="true" />
        </a>
      )}
      <h1 ref={heading} tabIndex={-1} title={title}>
        {title}
      </h1>
      {children && <div className="page-actions">{children}</div>}
    </header>
  );
}
let navigated = false;
