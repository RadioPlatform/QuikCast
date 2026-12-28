// A player announces itself with a long identification string. Name the common ones;
// anything else is shown as sent, and the full string stays in the listener's details.

const APPS: [RegExp, string][] = [
  [/\bVLC\/(\d+\.\d+)/, "VLC"],
  [/\bfoobar2000\/(\d+\.\d+)/, "foobar2000"],
  [/\biTunes\/(\d+)/, "iTunes"],
  [/\bSonos\/(\d+)/, "Sonos"],
  [/\bWinampMPEG\/(\d+\.\d+)/, "Winamp"],
  [/\bLavf\/(\d+)/, "FFmpeg"],
];
// Order matters: Edge and Opera also say Chrome, and Chrome also says Safari.
const BROWSERS: [RegExp, string][] = [
  [/\bEdg(?:e|A|iOS)?\//, "Edge"],
  [/\bOPR\//, "Opera"],
  [/\b(?:Firefox|FxiOS)\//, "Firefox"],
  [/\b(?:Chrome|CriOS)\//, "Chrome"],
  [/\bSafari\//, "Safari"],
];
const SYSTEMS: [RegExp, string][] = [
  [/iPhone/, "iPhone"],
  [/iPad/, "iPad"],
  [/Android/, "Android"],
  [/Windows/, "Windows"],
  [/Mac OS X/, "macOS"],
  [/Linux/, "Linux"],
];

export function playerName(agent: string | null | undefined) {
  if (!agent) return "Not given";
  if (agent.startsWith("Mozilla/")) {
    const browser = BROWSERS.find(([pattern]) => pattern.test(agent))?.[1];
    const system = SYSTEMS.find(([pattern]) => pattern.test(agent))?.[1];
    if (browser) return system ? `${browser} on ${system}` : browser;
  }
  for (const [pattern, name] of APPS) {
    const version = pattern.exec(agent)?.[1];
    // FFmpeg announces its library version, which means nothing to a reader.
    if (version) return name === "FFmpeg" ? name : `${name} ${version}`;
  }
  return agent;
}
