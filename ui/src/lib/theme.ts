import { useState } from "react";

export type Theme = "auto" | "light" | "dark";
const KEY = "quikcast-theme";

export function readTheme(): Theme {
  try {
    const stored = localStorage.getItem(KEY);
    return stored === "light" || stored === "dark" ? stored : "auto";
  } catch {
    return "auto"; // Storage can be blocked; the system preference still applies.
  }
}
export function applyTheme(theme: Theme) {
  if (theme === "auto") delete document.documentElement.dataset.theme;
  else document.documentElement.dataset.theme = theme;
}
export function useTheme() {
  const [theme, setTheme] = useState(readTheme);
  return [
    theme,
    (next: Theme) => {
      try {
        localStorage.setItem(KEY, next);
      } catch {
        // Not remembered, but it still applies to this page.
      }
      applyTheme(next);
      setTheme(next);
    },
  ] as const;
}
