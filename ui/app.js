"use strict";

const mode = document.body.dataset.mode;
// Set by the server when a trusted proxy mounts the console under a path prefix.
const uiPrefix = document.body.dataset.prefix || "";
const content = document.querySelector("#content");
const errorBox = document.querySelector("#error");
let csrf = "";
let page = "Overview";
let mountDetail = "";
let listenerMount = "";
let listenerAfter = "";
let hlsStream = "";
let busy = false;
let timer;
let revision = 0;
let actionError = "";
let focusHeading = false;
let renderedRevision = -1;
const filters = { Mounts: "", Relays: "" };
const expanded = new Set();
// Facts from the session endpoint: where listeners actually reach this server.
let facts = { public_url: null, listen_port: 0, tls: false };
let historyMinutes = 60;
const historyCache = new Map();
const THEMES = {
  auto: "Theme: automatic",
  light: "Theme: light",
  dark: "Theme: dark",
};
const THEME_KEY = "quikcast-theme";
let theme = "auto";

function readTheme() {
  try {
    return (
      (typeof localStorage !== "undefined" &&
        localStorage.getItem(THEME_KEY)) ||
      "auto"
    );
  } catch {
    return "auto"; // storage can be blocked; the system preference still applies
  }
}
function applyTheme(next) {
  theme = THEMES[next] ? next : "auto";
  const root = document.documentElement;
  if (root) {
    if (theme === "auto") delete root.dataset.theme;
    else root.dataset.theme = theme;
  }
  const label = document.querySelector("#theme-label");
  if (label) label.textContent = THEMES[theme];
  const toggle = document.querySelector("#theme");
  toggle?.setAttribute("aria-label", THEMES[theme] + ". Activate to change.");
  toggle?.setAttribute("title", THEMES[theme]);
  toggle?.setAttribute("data-mode", theme);
}
function cycleTheme() {
  const order = ["auto", "light", "dark"];
  const next = order[(order.indexOf(theme) + 1) % order.length];
  try {
    if (typeof localStorage !== "undefined")
      localStorage.setItem(THEME_KEY, next);
  } catch {
    // Not persisted; the choice still applies to this page.
  }
  applyTheme(next);
}

function element(tag, text, className) {
  const node = document.createElement(tag);
  if (text !== undefined) node.textContent = text;
  if (className) node.className = className;
  return node;
}
function value(v) {
  if (v === null || v === undefined) return "—";
  if (typeof v === "object") return JSON.stringify(v);
  return String(v);
}
function button(label, action, danger = false) {
  const node = element(
    "button",
    label,
    "button " + (danger ? "button-danger" : ""),
  );
  node.type = "button";
  node.dataset.focus = label;
  node.addEventListener("click", action);
  return node;
}
function table(columns, rows, empty = "No current entries") {
  const wrap = element("div", undefined, "table-wrap");
  wrap.tabIndex = 0;
  wrap.dataset.focus = "table:" + columns.map(([title]) => title).join("|");
  wrap.setAttribute("role", "region");
  wrap.setAttribute("aria-label", "Scrollable data table");
  if (!rows.length) {
    wrap.append(element("p", empty, "table-empty"));
    return wrap;
  }
  const node = element("table", undefined, "data-table");
  const head = element("tr");
  for (const [title] of columns) {
    const th = element("th", title);
    th.scope = "col";
    head.append(th);
  }
  const thead = element("thead");
  thead.append(head);
  node.append(thead);
  const body = element("tbody");
  for (const row of rows) {
    const tr = element("tr");
    for (const [, read] of columns) {
      const cell = element("td");
      const v = read(row);
      cell.append(v instanceof Node ? v : document.createTextNode(value(v)));
      tr.append(cell);
    }
    body.append(tr);
  }
  node.append(body);
  wrap.append(node);
  return wrap;
}
function duration(ms) {
  const seconds = BigInt(ms || 0) / 1000n;
  const days = seconds / 86400n;
  const hours = (seconds / 3600n) % 24n;
  const minutes = (seconds / 60n) % 60n;
  return (days ? days + "d " : "") + hours + "h " + minutes + "m";
}
const ACRONYMS = {
  ip: "IP",
  geoip: "GeoIP",
  hls: "HLS",
  id: "ID",
  url: "URL",
  tls: "TLS",
  ui: "UI",
  acl: "ACL",
  api: "API",
};
function humanLabel(path) {
  const words = path.replaceAll("_", " ").split(" ").filter(Boolean);
  const text = words.map((w) => ACRONYMS[w.toLowerCase()] || w).join(" ");
  return text.charAt(0).toUpperCase() + text.slice(1);
}
function chips(items) {
  const list = element("ul", undefined, "chips");
  for (const item of items) list.append(element("li", value(item)));
  return list;
}
function kv(data) {
  const node = element("dl", undefined, "facts");
  function addFact(label, v) {
    const row = element("div", undefined, "fact");
    const dd = element("dd");
    dd.append(v instanceof Node ? v : document.createTextNode(value(v)));
    row.append(element("dt", label), dd);
    node.append(row);
  }
  function visit(object) {
    // Plain facts first, then nested groups, so a fact never reads as part of
    // the group heading above it.
    const isGroup = ([, v]) =>
      v &&
      typeof v === "object" &&
      !(v instanceof Node) &&
      !Array.isArray(v) &&
      Object.keys(v).length > 0;
    const entries = Object.entries(object);
    for (const [key, v] of [
      ...entries.filter((entry) => !isGroup(entry)),
      ...entries.filter(isGroup),
    ]) {
      const isTime = /_at$/.test(key);
      const isSpan = /_ms$/.test(key);
      const label = humanLabel(isSpan ? key.replace(/_ms$/, "") : key);
      const primitiveList =
        Array.isArray(v) &&
        v.length > 0 &&
        v.every((item) => item === null || typeof item !== "object");
      if (primitiveList) {
        addFact(label, chips(v));
      } else if (
        v &&
        typeof v === "object" &&
        !(v instanceof Node) &&
        Object.keys(v).length === 0
      ) {
        addFact(label, "None");
      } else if (isGroup([key, v])) {
        node.append(element("div", label, "fact-group"));
        visit(v);
      } else if (isTime && v !== null && v !== undefined && Number(v) > 1e11) {
        const when = element("span", new Date(Number(v)).toLocaleString());
        when.title = value(v) + " ms since epoch";
        addFact(label, when);
      } else if (
        isSpan &&
        v !== null &&
        v !== undefined &&
        /^\d+$/.test(String(v))
      ) {
        const span = element("span", age(v));
        span.title = value(v) + " ms";
        addFact(label, span);
      } else addFact(label, v);
    }
  }
  visit(data);
  return node;
}
function stateText(state) {
  const text = value(state);
  const good = [
    "running",
    "accepting",
    "accepting connections",
    "streaming",
    "connected",
    "active",
    "online",
    "live",
    "ready",
  ];
  const bad = ["offline", "failed", "stopped", "shutdown", "disconnected"];
  return element(
    "span",
    text.charAt(0).toUpperCase() + text.slice(1).replaceAll("_", " "),
    "status-text " +
      (good.includes(text.toLowerCase())
        ? "status-good"
        : bad.includes(text.toLowerCase())
          ? "status-bad"
          : "status-warn"),
  );
}
function bytes(v) {
  if (v === null || v === undefined) return tech(v);
  const count = BigInt(v);
  const units = ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"];
  let unit = 0;
  let divisor = 1n;
  while (count >= divisor * 1024n && unit < units.length - 1) {
    divisor *= 1024n;
    unit++;
  }
  const tenths = (count * 10n) / divisor;
  const label = unit
    ? tenths / 10n + "." + (tenths % 10n) + " " + units[unit]
    : count + " B";
  const node = element("span", label);
  node.title = value(v) + " bytes";
  node.setAttribute("aria-label", label + " (" + value(v) + " bytes)");
  return node;
}
function age(v) {
  if (v === null || v === undefined) return "—";
  const seconds = BigInt(v) / 1000n;
  return seconds < 60n ? seconds + "s" : duration(v);
}
function stack(primary, secondary) {
  const node = element("div", undefined, "cell-stack");
  node.append(
    primary instanceof Node ? primary : element("span", value(primary)),
  );
  if (secondary instanceof Node) node.append(secondary);
  else if (secondary !== null && secondary !== undefined && secondary !== "")
    node.append(element("span", value(secondary), "cell-secondary"));
  return node;
}
function emptyState(title, description) {
  const node = element("section", undefined, "empty-state");
  node.append(element("h2", title), element("p", description));
  return node;
}
function section(title, data, className = "detail-group") {
  const node = element("section", undefined, className);
  node.append(element("h2", title), kv(data));
  return node;
}
function diagnostics(key, title, data) {
  const node = element("details", undefined, "diagnostics");
  node.dataset.persist = key;
  node.open = expanded.has(key);
  const summary = element("summary", title);
  summary.dataset.focus = "diagnostics:" + key;
  node.append(summary, kv(data));
  node.addEventListener("toggle", () => {
    if (node.isConnected) {
      if (node.open) expanded.add(key);
      else expanded.delete(key);
    }
  });
  return node;
}
function filteredTable(name, columns, rows, read, empty) {
  const wrap = element("div");
  const toolbar = element("div", undefined, "toolbar");
  const label = element("label", "Filter " + name.toLowerCase());
  const input = element("input", undefined, "input");
  input.type = "search";
  input.id = "filter-" + name.toLowerCase();
  input.dataset.focus = input.id;
  input.value = filters[name];
  input.placeholder =
    name === "Mounts" ? "Path, state or codec…" : "Mount, state or origin…";
  label.htmlFor = input.id;
  const count = element("span", undefined, "filter-count");
  const results = element("div");
  const update = () => {
    const query = filters[name].trim().toLowerCase();
    const matches = rows.filter((row) =>
      read(row).toLowerCase().includes(query),
    );
    count.textContent =
      matches.length + " of " + rows.length + " " + name.toLowerCase();
    results.replaceChildren(
      table(
        columns,
        matches,
        query ? "No matching " + name.toLowerCase() + "." : empty,
      ),
    );
  };
  input.addEventListener("input", () => {
    filters[name] = input.value;
    update();
  });
  toolbar.append(label, input, count);
  wrap.append(toolbar, results);
  update();
  return wrap;
}
// Preserve u64 identifiers/counters without rounding them through JavaScript Number.
function parseState(text) {
  return JSON.parse(
    text.replace(
      /"(?:[^"\\]|\\.)*"|-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?/g,
      (token) => {
        if (
          token.startsWith('"') ||
          /[.eE]/.test(token) ||
          Number.isSafeInteger(Number(token))
        )
          return token;
        return JSON.stringify(token);
      },
    ),
  );
}
function setBusy(state, lock = true) {
  busy = state;
  if (!lock) return;
  for (const control of document.querySelectorAll("[data-mutation]"))
    control.disabled = state;
}
async function api(path, method = "GET", data) {
  const headers = { "X-Quikcast-UI": "1" };
  if (method !== "GET") headers["X-CSRF-Token"] = csrf;
  if (data) headers["Content-Type"] = "application/json";
  const res = await fetch(uiPrefix + path, {
    method,
    headers,
    credentials: "same-origin",
    cache: "no-store",
    body: data ? JSON.stringify(data) : undefined,
    signal: AbortSignal.timeout(8000),
  });
  if (res.status === 401 && mode === "private") {
    content.replaceChildren();
    csrf = "";
    location.replace(uiPrefix + "/ui");
    throw new Error("Session expired");
  }
  if (!res.ok)
    throw new Error((await res.text()) || "Management request failed");
  if (res.status === 204) return null;
  return parseState(await res.text());
}
function navigate(next, detail = "") {
  focusHeading = content.contains(document.activeElement);
  page = next;
  mountDetail = detail;
  revision++;
  actionError = "";
  schedule(0);
}
function confirmAction(label) {
  const dialog = element("dialog", undefined, "confirmation");
  const title = element("h2", label + "?");
  title.id = "confirm-title";
  dialog.setAttribute("aria-labelledby", title.id);
  const cancel = button("Cancel", () => dialog.close("cancel"));
  const accept = button(label, () => dialog.close("accept"), true);
  const actions = element("div", undefined, "toolbar");
  actions.append(cancel, accept);
  dialog.append(
    title,
    element(
      "p",
      label === "Drain server"
        ? "Stop accepting new connections. Existing connections can finish. This cannot be undone from the console."
        : "This changes the current connection and may interrupt audio.",
    ),
    actions,
  );
  return new Promise((resolve) => {
    dialog.addEventListener(
      "close",
      () => {
        const accepted = dialog.returnValue === "accept";
        dialog.remove();
        resolve(accepted);
      },
      { once: true },
    );
    document.body.append(dialog);
    dialog.showModal();
    cancel.focus();
  });
}
async function mutate(path, method, label) {
  if (busy) return;
  const trigger = document.activeElement;
  setBusy(true);
  clearTimeout(timer);
  try {
    if (!(await confirmAction(label))) return;
    await api(path, method);
    actionError = "";
    errorBox.textContent = "";
  } catch (err) {
    actionError = "Management request failed: " + err.message;
    errorBox.textContent = actionError;
  } finally {
    setBusy(false);
    if (trigger?.isConnected) trigger.focus({ preventScroll: true });
    schedule(0);
  }
}
// ---- custom select (ARIA "select-only combobox") --------------------------
// While a list is open, background refreshes pause so it is never rebuilt
// underneath the person choosing.
let openSelect = null;
function selectBox({ id, options, selected, onChange }) {
  const wrap = element("div", undefined, "select");
  const trigger = element("button", undefined, "select-trigger");
  trigger.type = "button";
  trigger.id = id;
  trigger.dataset.focus = id;
  trigger.setAttribute("role", "combobox");
  trigger.setAttribute("aria-haspopup", "listbox");
  trigger.setAttribute("aria-expanded", "false");
  trigger.setAttribute("aria-controls", id + "-list");
  const shown = element("span", undefined, "select-value");
  trigger.append(shown);
  const list = element("ul", undefined, "select-list");
  list.id = id + "-list";
  list.hidden = true;
  list.setAttribute("role", "listbox");
  let active = Math.max(
    0,
    options.findIndex((o) => o.value === selected),
  );
  let typed = "";
  let typedTimer;
  const items = options.map((option, index) => {
    const item = element("li", option.label, "select-option");
    item.id = id + "-option-" + index;
    item.setAttribute("role", "option");
    // Keep keyboard focus on the trigger when an option is pressed.
    item.addEventListener("mousedown", (event) => event.preventDefault());
    item.addEventListener("mousemove", () => highlight(index));
    item.addEventListener("click", () => choose(index));
    list.append(item);
    return item;
  });
  function paint() {
    shown.textContent = options[active]?.label ?? "";
    items.forEach((item, index) => {
      item.className = "select-option" + (index === active ? " is-active" : "");
      item.setAttribute(
        "aria-selected",
        String(options[index].value === selected),
      );
    });
    trigger.setAttribute("aria-activedescendant", items[active]?.id ?? "");
  }
  function highlight(index) {
    active = Math.min(Math.max(index, 0), items.length - 1);
    paint();
    items[active]?.scrollIntoView?.({ block: "nearest" });
  }
  function close() {
    list.hidden = true;
    trigger.setAttribute("aria-expanded", "false");
    if (openSelect?.close === close) openSelect = null;
    const chosen = options.findIndex((o) => o.value === selected);
    if (chosen >= 0) active = chosen;
    paint();
  }
  function open() {
    openSelect?.close();
    list.hidden = false;
    trigger.setAttribute("aria-expanded", "true");
    openSelect = { close };
    highlight(active);
  }
  function choose(index) {
    const next = options[index]?.value;
    const changed = next !== selected;
    if (changed) selected = next;
    close();
    trigger.focus();
    if (changed) onChange(next);
  }
  trigger.addEventListener("click", () => (list.hidden ? open() : close()));
  trigger.addEventListener("blur", () => {
    if (!list.hidden) close();
  });
  trigger.addEventListener("keydown", (event) => {
    const isOpen = !list.hidden;
    const key = event.key;
    if (key === "ArrowDown" || key === "ArrowUp") {
      event.preventDefault();
      if (!isOpen) return open();
      return highlight(active + (key === "ArrowDown" ? 1 : -1));
    }
    if (key === "Home" || key === "End") {
      if (!isOpen) return;
      event.preventDefault();
      return highlight(key === "Home" ? 0 : items.length - 1);
    }
    if (key === "Enter" || key === " ") {
      event.preventDefault();
      return isOpen ? choose(active) : open();
    }
    if (key === "Escape") {
      if (!isOpen) return;
      event.preventDefault();
      return close();
    }
    if (key === "Tab") {
      if (isOpen) close();
      return;
    }
    if (key.length === 1 && !event.ctrlKey && !event.metaKey && !event.altKey) {
      // Type-ahead: a quick run of letters jumps to the next matching option.
      typed += key.toLowerCase();
      clearTimeout(typedTimer);
      typedTimer = setTimeout(() => {
        typed = "";
      }, 700);
      const order = options.map((_, i) => (active + 1 + i) % options.length);
      // Mount paths start with "/", which nobody types; match what follows it.
      const hit = order.find((i) =>
        options[i].label.toLowerCase().replace(/^\/+/, "").startsWith(typed),
      );
      if (hit !== undefined) {
        if (!isOpen) open();
        highlight(hit);
      }
    }
  });
  paint();
  wrap.append(trigger, list);
  return wrap;
}
const tech = (text) => element("code", value(text));
const control = (label, path, method) => {
  const node = button(label, () => mutate(path, method, label), true);
  node.dataset.mutation = "";
  node.dataset.focus = method + path;
  return node;
};
const mountPath = (path) => path.split("/").map(encodeURIComponent).join("/");

// ---- now playing ----------------------------------------------------------
function nowPlaying(mount) {
  const title = mount?.source?.track?.title;
  return typeof title === "string" && title.trim() ? title : "";
}
function stationName(mount) {
  const name = mount?.source?.source_metadata?.name;
  return typeof name === "string" ? name.trim() : "";
}

// ---- listen links and the test player ----------------------------------
// The console may be open on the private admin address, so the public stream
// address comes from `[ui] public_url` or is derived from the listen port.
function publicBase(info = facts, here = location) {
  if (info.public_url) return info.public_url;
  const port = String(info.listen_port || "");
  const current = here.port || (here.protocol === "https:" ? "443" : "80");
  if (!port || port === current) return (here.origin || "") + uiPrefix;
  const scheme = info.tls ? "https:" : "http:";
  const standard =
    (scheme === "https:" && port === "443") ||
    (scheme === "http:" && port === "80");
  return scheme + "//" + here.hostname + (standard ? "" : ":" + port);
}
const listenUrl = (path) => publicBase() + mountPath(path);
function flash(node, text) {
  const original = node.textContent;
  node.textContent = text;
  setTimeout(() => {
    node.textContent = original;
  }, 1500);
}
async function copyText(text, trigger, input) {
  try {
    await navigator.clipboard.writeText(text);
    flash(trigger, "Copied");
    return;
  } catch {
    // Plain-HTTP pages have no clipboard API; fall back to selecting the text.
  }
  try {
    const field = input || document.createElement("textarea");
    if (!input) {
      field.value = text;
      field.setAttribute("readonly", "");
      document.body.append(field);
    }
    field.select();
    const done = document.execCommand("copy");
    if (!input) field.remove();
    flash(trigger, done ? "Copied" : "Press Ctrl+C");
  } catch {
    flash(trigger, "Copy failed");
  }
}
function playMount(mount) {
  const audio = document.querySelector("#player-audio");
  const bar = document.querySelector("#player");
  if (!audio || !bar) return;
  const error = document.querySelector("#player-error");
  if (error) error.textContent = "";
  document.querySelector("#player-title").textContent =
    "Listening to " + mount.path;
  audio.src = listenUrl(mount.path);
  bar.hidden = false;
  audio.play().catch(() => {
    if (error)
      error.textContent =
        "Playback did not start. The stream may be offline, protected, or in a format this browser cannot play.";
  });
}
function stopPlayer() {
  const audio = document.querySelector("#player-audio");
  const bar = document.querySelector("#player");
  if (audio) {
    audio.pause();
    audio.removeAttribute("src");
    audio.load();
  }
  if (bar) bar.hidden = true;
}
function listenState(mount) {
  const protectedMount =
    mount.listener_auth?.type && mount.listener_auth.type !== "none";
  if (protectedMount)
    return "Protected by signed links; the console cannot sign them.";
  if (!mount.source && !mount.fallback) return "No source is connected.";
  return "";
}
function listenControls(mount) {
  const row = element("div", undefined, "row-actions");
  const blocked = listenState(mount);
  const copy = button("Copy URL", () => copyText(listenUrl(mount.path), copy));
  copy.className = "button button-small";
  copy.dataset.focus = "copy:" + mount.path;
  const play = button("Play", () => playMount(mount));
  play.className = "button button-small";
  play.dataset.focus = "play:" + mount.path;
  play.disabled = Boolean(blocked);
  if (blocked) play.title = blocked;
  row.append(copy, play);
  return row;
}

// ---- listener history -----------------------------------------------------
// One bar per bucket; taller than the page allows is impossible because heights
// are percentages of the busiest bucket in view.
function downsample(samples, buckets) {
  if (samples.length <= buckets) return samples.slice();
  const size = Math.ceil(samples.length / buckets);
  const out = [];
  for (let at = 0; at < samples.length; at += size) {
    const group = samples.slice(at, at + size);
    out.push({
      at: group[0].at,
      value: Math.max(...group.map((g) => g.value)),
      starts: group.reduce((n, g) => n + g.starts, 0),
    });
  }
  return out;
}
function rangeLabel(minutes) {
  if (minutes >= 1440) return "24 hours";
  if (minutes === 60) return "hour";
  return minutes >= 60 ? minutes / 60 + " hours" : minutes + " minutes";
}
async function history(mount) {
  const key = (mount || "") + "|" + historyMinutes;
  const hit = historyCache.get(key);
  if (hit && Date.now() - hit.at < 10000) return hit.data;
  try {
    const data = await api(
      "/ui/api/history?" +
        (mount ? "mount=" + encodeURIComponent(mount) + "&" : "") +
        "minutes=" +
        historyMinutes,
    );
    if (historyCache.size > 16) historyCache.clear();
    historyCache.set(key, { at: Date.now(), data });
    return data;
  } catch {
    // History is a bonus: an older server or a vanished mount must not break the page.
    return hit ? hit.data : null;
  }
}
const clock = (ms) =>
  new Date(ms).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
function historyChart(data) {
  const figure = element("figure", undefined, "chart");
  const recorded = data.minutes.map((m) => ({
    at: m.start_ms,
    value: m.peak_listeners,
    starts: m.listener_starts,
  }));
  // The server only has minutes since it started (or since its first listener);
  // pad the left so the time axis keeps its full width instead of stretching.
  const lead = Math.max(0, data.window_minutes - recorded.length);
  const first = recorded[0]?.at ?? Date.now();
  const samples = Array.from({ length: lead }, (_, i) => ({
    at: first - (lead - i) * 60000,
    value: 0,
    starts: 0,
  })).concat(recorded);
  const buckets = downsample(
    samples,
    data.window_minutes <= 60 ? 60 : data.window_minutes <= 360 ? 90 : 96,
  );
  const peak = Math.max(0, ...buckets.map((b) => b.value));
  const label =
    "Listeners over the last " +
    rangeLabel(data.window_minutes) +
    ". Peak " +
    peak +
    ", latest " +
    (buckets.at(-1)?.value ?? 0) +
    ".";
  if (peak === 0) {
    figure.append(
      element(
        "p",
        "No listeners in the last " + rangeLabel(data.window_minutes) + ".",
        "chart-empty",
      ),
    );
  } else {
    // Fixed-ceiling axis: a single listener must not fill the whole chart.
    const magnitude = 10 ** Math.floor(Math.log10(Math.max(peak, 1)));
    const ceiling =
      peak <= 4
        ? 4
        : [1, 2, 5, 10].map((n) => n * magnitude).find((n) => n >= peak);
    const plot = element("div", undefined, "chart-plot");
    const axis = element("div", undefined, "chart-axis");
    axis.setAttribute("aria-hidden", "true");
    for (const tick of [ceiling, ceiling / 2, 0])
      axis.append(element("span", String(tick)));
    const bars = element("div", undefined, "bars");
    bars.setAttribute("role", "img");
    bars.setAttribute("aria-label", label);
    for (const bucket of buckets) {
      const bar = element("span", undefined, "bar");
      bar.style.height = (bucket.value / ceiling) * 100 + "%";
      bar.title =
        bucket.value +
        (bucket.value === 1 ? " listener" : " listeners") +
        " at " +
        clock(bucket.at);
      bars.append(bar);
    }
    plot.append(axis, bars);
    figure.append(plot);
  }
  const scale = element("div", undefined, "chart-scale");
  const start = buckets[0]?.at ?? Date.now();
  scale.append(
    element("span", clock(start)),
    element("span", "Peak " + peak),
    element("span", "Now"),
  );
  figure.append(scale);
  return figure;
}
function historyPanel(title, data) {
  const panel = element("section", undefined, "panel");
  const heading = element("div", undefined, "panel-heading");
  const group = element("div", undefined, "segmented");
  group.setAttribute("role", "group");
  group.setAttribute("aria-label", "Time range");
  for (const [text, minutes] of [
    ["1 h", 60],
    ["6 h", 360],
    ["24 h", 1440],
  ]) {
    const choice = button(text, () => {
      historyMinutes = minutes;
      revision++;
      schedule(0);
    });
    choice.className = "";
    choice.dataset.focus = "range:" + minutes;
    choice.setAttribute("aria-pressed", String(historyMinutes === minutes));
    group.append(choice);
  }
  heading.append(element("h2", title), group);
  panel.append(heading, historyChart(data));
  const stats = element("div", undefined, "chart-stats");
  for (const [text, count] of [
    ["Peak listeners (24 h)", data.peak_listeners_24h],
    ["New listeners (24 h)", data.listener_starts_24h],
    ["Unique listeners (24 h, estimated)", data.unique_listeners_estimate_24h],
  ]) {
    const stat = element("div", undefined, "chart-stat");
    stat.append(element("strong", value(count)), element("span", text));
    stats.append(stat);
  }
  panel.append(stats);
  return panel;
}
// ---- overview "on air" list --------------------------------------------
function onAirPanel(mounts) {
  const panel = element("section", undefined, "panel");
  const heading = element("div", undefined, "panel-heading");
  heading.append(element("h2", "On air"));
  panel.append(heading);
  const live = mounts.filter((m) => m.source);
  if (!live.length) {
    panel.append(element("p", "No live sources right now.", "muted"));
    return panel;
  }
  const list = element("ul", undefined, "on-air-list");
  for (const m of live.slice(0, 8)) {
    const item = element("li", undefined, "on-air-item");
    const text = element("div");
    const link = button(m.path, () => navigate("Mounts", m.path));
    link.className = "text-button";
    link.dataset.focus = "onair:" + m.path;
    const title = nowPlaying(m);
    text.append(
      link,
      element(
        "div",
        title || "No track title",
        "on-air-title" + (title ? "" : " muted"),
      ),
    );
    item.append(
      text,
      element(
        "span",
        m.active_listeners +
          (m.active_listeners === 1 ? " listener" : " listeners"),
        "on-air-count",
      ),
    );
    list.append(item);
  }
  panel.append(list);
  if (live.length > 8)
    panel.append(
      element("p", live.length - 8 + " more on the Mounts page.", "hint"),
    );
  return panel;
}
async function render() {
  const view = element("div");
  if (mode === "public") {
    const s = await api("/ui/status");
    const running = s.state === "running";
    const total = s.mounts.length;
    if (!running) {
      // Only an unusual state earns a message; "everything is fine" is the default.
      const notice = element("section", undefined, "public-service");
      const dot = element("span", undefined, "dot dot-warn");
      dot.setAttribute("aria-hidden", "true");
      notice.append(
        dot,
        element(
          "h1",
          s.state === "draining"
            ? "Not accepting new listeners"
            : "Shutting down",
          "status-heading",
        ),
      );
      view.append(notice);
    }
    if (!total) {
      view.append(
        emptyState("No public streams", "Nothing is shared here yet."),
      );
      return view;
    }
    const list = element("ul", undefined, "stream-list");
    for (const m of s.mounts) {
      const row = element(
        "li",
        undefined,
        "stream-row" + (m.available ? "" : " is-offline"),
      );
      const rowDot = element(
        "span",
        undefined,
        "dot " + (m.available ? "dot-good" : "dot-off"),
      );
      rowDot.setAttribute("aria-hidden", "true");
      const name = element("div", undefined, "stream-id");
      name.append(
        tech(m.mount),
        element(
          "span",
          m.available ? (m.codec || "").toUpperCase() || "Live" : "Offline",
          "cell-secondary",
        ),
      );
      row.append(
        rowDot,
        name,
        element(
          "span",
          m.available ? m.listeners + " listening" : "",
          "stream-count",
        ),
      );
      list.append(row);
    }
    view.append(list);
    return view;
  }
  if (!csrf) {
    const session = await api("/ui/session");
    csrf = session.csrf;
    facts = {
      public_url: session.public_url || null,
      listen_port: Number(session.listen_port) || 0,
      tls: Boolean(session.tls),
    };
  }
  if (page === "Overview") {
    const [s, mounts, past] = await Promise.all([
      api("/ui/api/stats"),
      api("/ui/api/mounts"),
      history(""),
    ]);
    if (s.state !== "accepting") {
      // Only an unusual state earns a notice; accepting connections is the default.
      const notice = element("div", undefined, "service-status");
      notice.append(stateText(s.state === "draining" ? "Draining" : s.state));
      notice.append(
        element(
          "span",
          s.state === "draining"
            ? "Not accepting new connections; existing ones finish."
            : "The server is shutting down.",
          "muted",
        ),
      );
      view.append(notice);
    }
    const metrics = element("div", undefined, "metric-strip");
    for (const [label, count, context] of [
      ["Live sources", s.active_sources, s.configured_mounts + " mounts"],
      ["Listeners", s.active_listeners, "Connected"],
      [
        "Connected relays",
        s.relays.connected,
        s.relays.configured + " configured",
      ],
      [
        "HLS streams",
        s.hls.stream_count,
        s.hls.rendition_count + " renditions",
      ],
    ]) {
      const metric = element("div", undefined, "metric");
      metric.append(
        element("p", label, "metric-label"),
        element("strong", value(count), "metric-value"),
      );
      if (context) metric.append(element("p", context, "muted"));
      metrics.append(metric);
    }
    view.append(metrics, onAirPanel(mounts));
    if (past) view.append(historyPanel("Listeners", past));
    const groups = element("div", undefined, "overview-groups");
    for (const [title, description, data] of [
      [
        "Traffic",
        "Since server start",
        {
          Received: bytes(s.bytes_ingested_total),
          Delivered: bytes(s.bytes_served_total),
        },
      ],
      [
        "Delivery",
        "Current state",
        {
          "Relays in backoff": s.relays.backoff,
          "HLS objects": s.hls.object_count,
        },
      ],
      [
        "Rejected requests",
        "Since server start",
        {
          "Source authentication": s.source_auth_denials_total,
          "Listener access rules": s.listener_acl_denials_total,
          "Signed listener URLs": s.listener_signed_auth_denials_total,
          HLS: s.hls_rejections_total,
        },
      ],
    ]) {
      const group = element("section", undefined, "overview-group");
      group.append(element("h2", title));
      if (description) group.append(element("p", description, "muted"));
      if (title === "Rejected requests") {
        const counts = element("div", undefined, "rejection-grid");
        for (const [label, count] of Object.entries(data)) {
          const item = element("div");
          item.append(
            element("strong", value(count), "rejection-value"),
            element("p", label, "rejection-label"),
          );
          counts.append(item);
        }
        group.append(counts);
      } else group.append(kv(data));
      groups.append(group);
    }
    view.append(groups);
  } else if (page === "Mounts") {
    if (mountDetail) {
      const m = await api("/ui/api/mounts" + mountPath(mountDetail));
      const heading = element("div", undefined, "detail-heading");
      heading.append(
        button("← All mounts", () => navigate("Mounts")),
        stateText(m.state),
      );
      if (m.source)
        heading.append(
          control(
            "Disconnect source",
            "/ui/api/sources" +
              mountPath(m.path) +
              "?generation=" +
              m.source.generation,
            "DELETE",
          ),
        );
      view.append(heading);
      const playing = element("section", undefined, "now-playing");
      const text = element("div");
      const track = nowPlaying(m);
      text.append(
        element("p", "Now playing", "eyebrow"),
        element(
          "p",
          m.source ? track || "No track title" : "Nothing on air",
          "now-playing-title" + (track ? "" : " is-idle"),
        ),
        element("p", stationName(m) || "No source connected", "muted"),
      );
      playing.append(text);
      view.append(playing);
      const listen = element("section", undefined, "listen-box");
      listen.append(element("h2", "Listen"));
      const row = element("div", undefined, "listen-row");
      const url = element("input", undefined, "input");
      url.readOnly = true;
      url.value = listenUrl(m.path);
      url.id = "listen-url";
      url.dataset.focus = "listen-url";
      url.setAttribute("aria-label", "Listen URL");
      url.addEventListener("focus", () => url.select());
      const copy = button("Copy URL", () => copyText(url.value, copy, url));
      copy.className = "button button-small";
      copy.dataset.focus = "copy:" + m.path;
      const play = button("Play", () => playMount(m));
      play.className = "button button-small";
      play.dataset.focus = "play:" + m.path;
      const why = listenState(m);
      play.disabled = Boolean(why);
      if (why) play.title = why;
      row.append(url, copy, play);
      listen.append(row);
      listen.append(
        element(
          "p",
          why ||
            (facts.public_url
              ? "Using the public address from the server configuration."
              : "Address guessed from this page. Behind a proxy or a different domain, set public_url in [ui] so these links are right."),
          "hint",
        ),
      );
      view.append(listen);
      const past = await history(m.path);
      if (past) view.append(historyPanel("Listeners on this mount", past));
      const groups = element("div", undefined, "detail-groups");
      groups.append(
        section(
          "Source",
          m.source
            ? {
                State: stateText(m.source.state),
                Format: m.source.format,
                Codec: m.source.codec,
                "Content type": m.source.content_type,
                Age: age(m.source.age_ms),
                "Sample rate (Hz)": m.source.sample_rate_hz,
                Channels: m.source.channels,
                "Bits per sample": m.source.bits_per_sample,
                Track: nowPlaying(m) || "—",
              }
            : { Connection: "No active source" },
        ),
      );
      groups.append(
        section("Delivery", {
          Fallback: m.fallback,
          Received: bytes(m.bytes_ingested),
          Delivered: bytes(m.bytes_served),
          Relay: m.relay,
        }),
      );
      groups.append(
        section("Capacity", {
          Listeners: m.active_listeners,
          "Listener limit": m.effective_listener_limit,
          "Remaining capacity": m.remaining_listener_capacity,
        }),
      );
      view.append(
        groups,
        diagnostics("mount:" + m.path, "Diagnostics & exact counters", {
          source: m.source,
          bytes_ingested: m.bytes_ingested,
          bytes_served: m.bytes_served,
          source_generations_started_total: m.source_generations_started_total,
          listeners_accepted_total: m.listeners_accepted_total,
          last_source_disconnect_reason: m.last_source_disconnect_reason,
          source_disconnects_total: m.source_disconnects_total,
          listener_disconnects_total: m.listener_disconnects_total,
          slow_consumer_disconnects_total: m.slow_consumer_disconnects_total,
        }),
      );
    } else {
      const mounts = await api("/ui/api/mounts");
      view.append(
        filteredTable(
          "Mounts",
          [
            [
              "Mount",
              (m) => {
                const link = button(m.path, () => navigate("Mounts", m.path));
                link.className = "text-button";
                return stack(link, listenControls(m));
              },
            ],
            [
              "State",
              (m) =>
                stack(
                  stateText(m.state),
                  m.last_source_disconnect_reason
                    ? "Last ended: " +
                        m.last_source_disconnect_reason.replaceAll("_", " ")
                    : "",
                ),
            ],
            [
              "Source",
              (m) =>
                stack(
                  m.relay ? "Relay" : m.source ? "Push" : "—",
                  m.source?.codec,
                ),
            ],
            [
              "Now playing",
              (m) =>
                stack(nowPlaying(m) || "—", m.source ? stationName(m) : ""),
            ],
            ["Listeners", (m) => m.active_listeners],
            ["Source age", (m) => age(m.source?.age_ms)],
            [
              "Traffic",
              (m) =>
                stack(
                  bytes(m.bytes_ingested),
                  "Out: " + bytes(m.bytes_served).textContent,
                ),
            ],
            ["Fallback", (m) => tech(m.fallback)],
          ],
          mounts,
          (m) =>
            [
              m.path,
              m.state,
              m.source?.codec,
              m.relay ? "relay" : "push",
              nowPlaying(m),
            ].join(" "),
          "No mounts configured.",
        ),
      );
    }
  } else if (page === "Relays") {
    const relays = await api("/ui/api/relays");
    view.append(
      filteredTable(
        "Relays",
        [
          ["Mount", (r) => tech(r.mount)],
          ["State", (r) => stateText(r.state)],
          [
            "Origin",
            (r) =>
              stack(
                r.current_upstream || "—",
                r.upstream_count +
                  (r.upstream_count === 1 ? " origin" : " origins"),
              ),
          ],
          ["Connected since", (r) => r.connected_since],
          [
            "Failures",
            (r) =>
              stack(
                r.upstream_failures_total,
                r.failovers_total + " failovers",
              ),
          ],
          ["Retry in", (r) => age(r.retry_in_ms)],
          [
            "Actions",
            (r) =>
              control(
                "Reconnect relay",
                "/ui/api/relays" +
                  mountPath(r.mount) +
                  "?revision=" +
                  r.revision,
                "POST",
              ),
          ],
        ],
        relays,
        (r) => [r.mount, r.state, r.current_upstream].join(" "),
        "No relays configured.",
      ),
    );
    if (relays.length)
      view.append(diagnostics("relays", "Exact relay values", { relays }));
  } else if (page === "HLS") {
    let disabled = false;
    const streams = await api("/ui/api/hls").catch((err) => {
      if (String(err.message).includes("HLS is disabled")) {
        disabled = true;
        return [];
      }
      throw err;
    });
    if (!streams.length) {
      view.append(
        emptyState(
          disabled ? "HLS is disabled" : "No HLS streams",
          disabled
            ? "Enable HLS in the server configuration to accept streams."
            : "Streams appear when an HLS producer connects.",
        ),
      );
      return view;
    }
    view.append(
      table(
        [
          [
            "Stream",
            (s) => {
              const node = button(s.name, () => {
                hlsStream = s.name;
                revision++;
                schedule(0);
              });
              node.className = "text-button";
              node.setAttribute("aria-pressed", String(s.name === hlsStream));
              return node;
            },
          ],
          ["State", (s) => stateText(s.state)],
          ["Generation", (s) => tech(s.generation)],
          ["Playlist revision", (s) => s.playlist_revision],
          ["Renditions", (s) => s.rendition_count],
          ["Stored", (s) => bytes(s.retained_bytes)],
        ],
        streams,
      ),
    );
    const selected = streams.find((s) => s.name === hlsStream);
    if (selected && selected.source === "directory") {
      const sessions = await api(
        "/ui/api/hls/" + encodeURIComponent(hlsStream) + "/listeners",
      );
      const heading = element("div", undefined, "section-heading");
      heading.append(element("h2", hlsStream + " / Listener sessions"));
      view.append(heading);
      view.append(
        table(
          [
            ["IP", (x) => tech(x.ip)],
            ["Country", (x) => x.country || "—"],
            ["Player", (x) => x.user_agent || "—"],
            ["Duration", (x) => duration(x.duration_seconds * 1000)],
            ["Playlists", (x) => x.playlist_requests],
            ["Segments", (x) => x.segment_requests],
            ["Sent", (x) => bytes(x.bytes_served)],
          ],
          sessions,
          "Nobody is listening.",
        ),
      );
      view.append(
        diagnostics("hls:" + hlsStream, "Exact session values", { sessions }),
      );
    } else if (selected) {
      const renditions = await api(
        "/ui/api/hls/" + encodeURIComponent(hlsStream) + "/renditions",
      );
      const heading = element("div", undefined, "section-heading");
      heading.append(element("h2", hlsStream + " / Renditions"));
      view.append(heading);
      view.append(
        table(
          [
            ["Name", (r) => tech(r.name)],
            ["Format", (r) => stack(r.container, r.codec)],
            ["Generation", (r) => tech(r.generation)],
            ["Revision", (r) => r.playlist_revision],
            ["Playlist version", (r) => r.playlist_version],
            ["Sequence", (r) => r.media_sequence],
            [
              "Objects",
              (r) =>
                String(
                  BigInt(r.media_object_count) +
                    BigInt(r.initialization_object_count),
                ),
            ],
            ["Stored", (r) => bytes(r.retained_bytes)],
            ["Allocated", (r) => bytes(r.allocation_reserved_bytes)],
            ["Publication", (r) => r.last_publication_since],
            ["Ingest", (r) => r.last_ingest_since],
          ],
          renditions,
          "No renditions published.",
        ),
      );
      view.append(
        diagnostics("hls:" + hlsStream, "Exact rendition values", {
          renditions,
        }),
      );
    }
    view.append(diagnostics("hls-streams", "Exact stream values", { streams }));
  } else if (page === "Listeners") {
    const mounts = await api("/ui/api/mounts");
    if (!mounts.some((m) => m.path === listenerMount)) {
      listenerMount = mounts[0]?.path || "";
      listenerAfter = "";
    }
    if (!listenerMount) {
      view.append(
        emptyState(
          "No mounts configured",
          "Listeners appear after a mount is available.",
        ),
      );
      return view;
    }
    const toolbar = element("div", undefined, "toolbar");
    const label = element("label", "Mount");
    label.htmlFor = "listener-mount";
    const select = selectBox({
      id: "listener-mount",
      options: mounts.map((m) => ({ value: m.path, label: m.path })),
      selected: listenerMount,
      onChange: (path) => {
        listenerMount = path;
        listenerAfter = "";
        revision++;
        schedule(0);
      },
    });
    toolbar.append(label, select);
    view.append(toolbar);
    const result = await api(
      "/ui/api/listeners?mount=" +
        encodeURIComponent(listenerMount) +
        "&limit=100" +
        (listenerAfter ? "&after=" + listenerAfter : ""),
    );
    view.append(
      table(
        [
          ["ID", (l) => tech(l.id)],
          ["Requested", (l) => tech(l.requested_mount)],
          ["Serving", (l) => tech(l.serving_mount)],
          ["Connected since", (l) => l.connected_since],
          ["Duration", (l) => age(l.duration_ms)],
          ["Sent", (l) => bytes(l.bytes_sent)],
          ["ICY", (l) => (l.icy_metadata ? "Yes" : "No")],
          [
            "Connection",
            (l) =>
              stack(
                tech(l.connection?.client_ip || l.connection?.remote_address),
                l.connection?.user_agent,
              ),
          ],
          [
            "Actions",
            (l) =>
              control(
                "Disconnect listener",
                "/ui/api/listeners/" + l.id,
                "DELETE",
              ),
          ],
        ],
        result.items,
        listenerAfter
          ? "No listeners on this page."
          : "No listeners connected to this mount.",
      ),
    );
    const pagination = element("div", undefined, "pagination");
    if (listenerAfter)
      pagination.append(
        button("← First page", () => {
          listenerAfter = "";
          revision++;
          schedule(0);
        }),
      );
    if (result.next_after)
      pagination.append(
        button("Next page →", () => {
          listenerAfter = result.next_after;
          revision++;
          schedule(0);
        }),
      );
    view.append(pagination);
    if (result.items.length)
      view.append(
        diagnostics("listeners:" + listenerMount, "Exact listener values", {
          listeners: result.items,
        }),
      );
  } else if (page === "System") {
    const s = await api("/ui/api/server");
    const danger = element("section", undefined, "danger-zone");
    const heading = element("div");
    heading.append(
      element("h2", "Drain server"),
      element(
        "p",
        "Stop accepting new connections while existing connections finish.",
        "muted",
      ),
    );
    danger.append(
      heading,
      control("Drain server", "/ui/api/server/drain", "POST"),
    );
    view.append(
      danger,
      section("Server", s),
      diagnostics(
        "system-counters",
        "Aggregate counters",
        await api("/ui/api/stats"),
      ),
    );
  }
  return view;
}
function schedule(delay = 3000) {
  clearTimeout(timer);
  if (!document.hidden) timer = setTimeout(refresh, delay);
}
async function refresh() {
  if (busy || document.hidden || openSelect) {
    schedule();
    return;
  }
  setBusy(true, false);
  const current = revision;
  try {
    const view = await render();
    if (revision === current) {
      const scrollPositions =
        renderedRevision === current
          ? Array.from(
              content.querySelectorAll(".table-wrap"),
              (node) => node.scrollLeft,
            )
          : [];
      const active = document.activeElement;
      const selection =
        active && typeof active.selectionStart === "number"
          ? [active.selectionStart, active.selectionEnd]
          : null;
      for (const detail of content.querySelectorAll("details[data-persist]")) {
        if (detail.open) expanded.add(detail.dataset.persist);
        else expanded.delete(detail.dataset.persist);
      }
      for (const detail of view.querySelectorAll("details[data-persist]"))
        detail.open = expanded.has(detail.dataset.persist);
      const focused = content.contains(document.activeElement)
        ? document.activeElement.dataset.focus
        : null;
      content.replaceChildren(view);
      content.setAttribute("aria-busy", "false");
      for (const [index, table] of Array.from(
        content.querySelectorAll(".table-wrap"),
      ).entries())
        table.scrollLeft = scrollPositions[index] || 0;
      renderedRevision = current;
      if (focused) {
        const next = Array.from(
          content.querySelectorAll("button,select,input,summary,.table-wrap"),
        ).find((node) => node.dataset.focus === focused);
        next?.focus({ preventScroll: true });
        if (selection && next?.setSelectionRange)
          next.setSelectionRange(...selection);
      }
      errorBox.textContent = actionError;
      const updated = document.querySelector("#updated");
      if (updated)
        updated.textContent =
          "Updated " +
          new Date().toLocaleTimeString([], {
            hour: "2-digit",
            minute: "2-digit",
            second: "2-digit",
          });
      const title = document.querySelector("#title");
      if (title) {
        title.textContent = mountDetail || page;
        if (focusHeading) {
          title.focus({ preventScroll: true });
          focusHeading = false;
        }
      }
      for (const tab of document.querySelectorAll("[data-page]")) {
        if (tab.dataset.page === page) tab.setAttribute("aria-current", "page");
        else tab.removeAttribute("aria-current");
      }
    }
  } catch (err) {
    content.replaceChildren();
    content.setAttribute("aria-busy", "false");
    const updated = document.querySelector("#updated");
    if (updated) updated.textContent = "";
    errorBox.textContent = "Unable to load server state: " + err.message;
  } finally {
    setBusy(false);
    schedule(revision === current ? 3000 : 0);
  }
}
applyTheme(readTheme());
document.querySelector("#theme")?.addEventListener("click", cycleTheme);
if (mode === "login") {
  document.querySelector("#login").addEventListener("submit", async (event) => {
    event.preventDefault();
    const submit = event.target.querySelector("button");
    submit.disabled = true;
    try {
      await api("/ui/login", "POST", {
        username: document.querySelector("#username").value,
        password: document.querySelector("#password").value,
      });
      location.replace(uiPrefix + "/ui");
    } catch (err) {
      errorBox.textContent = err.message;
    } finally {
      document.querySelector("#password").value = "";
      submit.disabled = false;
    }
  });
} else {
  for (const tab of document.querySelectorAll("[data-page]"))
    tab.addEventListener("click", () => navigate(tab.dataset.page));
  document
    .querySelector("#player-close")
    ?.addEventListener("click", stopPlayer);
  document.querySelector("#player-audio")?.addEventListener("error", () => {
    const error = document.querySelector("#player-error");
    if (error && document.querySelector("#player-audio").getAttribute("src"))
      error.textContent =
        "Playback failed. The stream may be offline, protected, or in a format this browser cannot play.";
  });
  document.querySelector("#logout")?.addEventListener("click", async () => {
    if (busy) return;
    setBusy(true);
    clearTimeout(timer);
    try {
      await api("/ui/logout", "POST");
      content.replaceChildren();
      csrf = "";
      location.replace(uiPrefix + "/ui");
    } catch (err) {
      errorBox.textContent = err.message;
      setBusy(false);
      schedule();
    }
  });
  document.addEventListener("visibilitychange", () => {
    clearTimeout(timer);
    if (!document.hidden) schedule(0);
  });
  // BFCache must not restore private data after logout or credential rotation.
  window.addEventListener("pagehide", () => {
    if (mode === "private") content.replaceChildren();
  });
  window.addEventListener("pageshow", () => schedule(0));
  schedule(0);
}
