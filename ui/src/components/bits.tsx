import { Check, Copy, Monitor, Moon, Sun } from "lucide-react";
import { useEffect, useRef, useState, type ReactNode } from "react";
import type { Condition } from "../lib/format";
import { useTheme, type Theme } from "../lib/theme";

export const cx = (...names: (string | false | undefined)[]) =>
  names.filter(Boolean).join(" ");

export function Brand({ href }: { href: string }) {
  return (
    <a className="brand" href={href} aria-label="quikCast home">
      quikCast<span aria-hidden="true">.</span>
    </a>
  );
}

/** State as shape and words, so it never depends on telling colours apart. */
export function State({ tone, text }: Condition) {
  return (
    <span className={"state state-" + tone}>
      <span className="state-mark" aria-hidden="true" />
      {text}
    </span>
  );
}

async function writeClipboard(text: string) {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    // Plain-HTTP pages have no clipboard API.
  }
  const field = document.createElement("textarea");
  field.value = text;
  field.className = "sr-only";
  document.body.append(field);
  field.select();
  const done = document.execCommand("copy");
  field.remove();
  return done;
}

export function CopyButton({ text, label }: { text: string; label: string }) {
  const [result, setResult] = useState("");
  const timer = useRef<ReturnType<typeof setTimeout>>(undefined);
  useEffect(() => () => clearTimeout(timer.current), []);
  return (
    <button
      type="button"
      className="icon-button"
      title={result || label}
      aria-label={result || label}
      onClick={async () => {
        const trigger = document.activeElement as HTMLElement | null;
        setResult((await writeClipboard(text)) ? "Copied" : "Could not copy");
        trigger?.focus({ preventScroll: true });
        clearTimeout(timer.current);
        timer.current = setTimeout(() => setResult(""), 1500);
      }}
    >
      {result === "Copied" ? <Check className="is-done" /> : <Copy />}
    </button>
  );
}

const THEMES: [Theme, string, typeof Sun][] = [
  ["auto", "Match system", Monitor],
  ["light", "Light", Sun],
  ["dark", "Dark", Moon],
];
export function ThemeSwitch() {
  const [theme, setTheme] = useTheme();
  return (
    <div className="theme-switch" role="group" aria-label="Theme">
      {THEMES.map(([value, name, Icon]) => (
        <button
          key={value}
          type="button"
          title={name}
          aria-label={name}
          aria-pressed={theme === value}
          onClick={() => setTheme(value)}
        >
          <Icon />
        </button>
      ))}
    </div>
  );
}

export function Empty({
  title,
  children,
}: {
  title: string;
  children?: ReactNode;
}) {
  return (
    <div className="empty">
      <h2>{title}</h2>
      {children && <p>{children}</p>}
    </div>
  );
}

/** Placeholder rows in the shape of what is coming. */
export function Loading({ rows = 6 }: { rows?: number }) {
  return (
    <div className="loading" role="status" aria-label="Loading">
      {Array.from({ length: rows }, (_, i) => (
        <span key={i} />
      ))}
    </div>
  );
}

export function LoadError({ error }: { error: Error }) {
  return (
    <Empty title="This page could not be loaded">
      {error.message} Trying again automatically.
    </Empty>
  );
}

export type Property = [name: string, value: ReactNode, title?: string];
export function Properties({ items }: { items: Property[] }) {
  return (
    <dl className="properties">
      {items.map(([name, value, title]) => (
        <div key={name}>
          <dt>{name}</dt>
          <dd title={title}>{value}</dd>
        </div>
      ))}
    </dl>
  );
}
