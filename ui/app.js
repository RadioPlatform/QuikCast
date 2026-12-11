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
let facts = {
  public_url: null,
  listen_port: 0,
  tls: false,
  public_listener: false,
};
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
}
// Kept for the test harness and keyboard shortcuts; the switch calls setTheme.
// eslint-disable-next-line no-unused-vars
function cycleTheme() {
  const order = ["auto", "light", "dark"];
  setTheme(order[(order.indexOf(theme) + 1) % order.length]);
}
function setTheme(next) {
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
// Icons are cloned from the inline set in the page, so no extra requests.
function icon(name) {
  const node = document.querySelector("#i-" + name)?.cloneNode(true);
  node?.removeAttribute("id");
  return node ?? null;
}
function iconButton(name, label, action) {
  const node = element("button", undefined, "icon-button");
  node.type = "button";
  node.title = label;
  node.setAttribute("aria-label", label);
  node.dataset.focus = label;
  node.iconName = name;
  node.setIcon = (next) =>
    node.replaceChildren(...[icon(next)].filter(Boolean));
  node.setIcon(name);
  node.addEventListener("click", action);
  return node;
}
// "Since 2:23 AM" instead of a raw ISO timestamp; the full value stays in the tooltip.
function since(iso) {
  const date = new Date(iso);
  if (!iso || Number.isNaN(date.getTime())) return "";
  const node = element(
    "span",
    "Since " +
      date.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" }),
    "cell-secondary",
  );
  node.title = iso;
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
    const isRecord = (v) =>
      v && typeof v === "object" && !(v instanceof Node) && !Array.isArray(v);
    // A list of records (relays, streams, sessions) reads as one group per item.
    const isRecordList = (v) =>
      Array.isArray(v) && v.length > 0 && v.every(isRecord);
    const isGroup = ([, v]) =>
      (isRecord(v) && Object.keys(v).length > 0) || isRecordList(v);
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
      } else if (isRecordList(v)) {
        v.forEach((item, index) => {
          const name = item.mount ?? item.name ?? item.path ?? item.id;
          node.append(
            element(
              "div",
              name === undefined ? label + " " + (index + 1) : value(name),
              "fact-group",
            ),
          );
          visit(item);
        });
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
  const label = element("label", "Filter " + name.toLowerCase(), "sr-only");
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
    location.replace(uiPrefix + "/console");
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
// Read-only details for one row. It lives on the page, not in the refreshed
// content, so the polling redraw never closes it.
function showInfo(title, data, trigger) {
  const dialog = element("dialog", undefined, "confirmation info-dialog");
  const heading = element("h2", title);
  heading.id = "info-title";
  dialog.setAttribute("aria-labelledby", heading.id);
  const head = element("div", undefined, "info-head");
  head.append(
    heading,
    button("Close", () => dialog.close()),
  );
  dialog.append(head, kv(data));
  dialog.addEventListener("click", (event) => {
    if (event.target === dialog) dialog.close();
  });
  dialog.addEventListener(
    "close",
    () => {
      dialog.remove();
      const focus = trigger?.dataset?.focus;
      const next = focus
        ? Array.from(content.querySelectorAll("button")).find(
            (node) => node.dataset.focus === focus,
          )
        : null;
      (next || trigger)?.focus?.({ preventScroll: true });
    },
    { once: true },
  );
  document.body.append(dialog);
  dialog.showModal();
}
// Draining is one-way until the server restarts, so the console says what it does.
const STOP_ACCEPTING = "Stop accepting connections";
function confirmAction(label) {
  const dialog = element("dialog", undefined, "confirmation");
  const title = element("h2", label + "?");
  title.id = "confirm-title";
  dialog.setAttribute("aria-labelledby", title.id);
  const cancel = button("Cancel", () => dialog.close("cancel"));
  const accept = button(
    label === STOP_ACCEPTING ? "Stop accepting" : label,
    () => dialog.close("accept"),
    true,
  );
  const actions = element("div", undefined, "toolbar");
  actions.append(cancel, accept);
  dialog.append(
    title,
    element(
      "p",
      label === STOP_ACCEPTING
        ? "New listeners and sources will be refused. Current ones keep going until they disconnect. Restart the server to accept connections again."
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
// `[ui] public_url` wins. A page from the streaming listener is already at an
// address that reaches the streams, including a proxy's domain whose port differs
// from `listen`. Only a page on the private admin address needs the listen port.
function publicBase(info = facts, here = location) {
  if (info.public_url) return info.public_url;
  if (info.public_listener) return (here.origin || "") + uiPrefix;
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
  if (node.setIcon) {
    const label = node.title;
    node.title = text;
    node.setAttribute("aria-label", text);
    node.setIcon("check");
    setTimeout(() => {
      node.title = label;
      node.setAttribute("aria-label", label);
      node.setIcon(node.iconName);
    }, 1500);
    return;
  }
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
let playerPath = ""; // the mount streaming right now; "" when stopped
let playerMount = ""; // the mount the player would resume
// Play buttons in the lists follow what is streaming, so redraw when it changes.
function setPlayerPath(path) {
  if (playerPath === path) return;
  playerPath = path;
  revision++;
  schedule(0);
}
function setPlayerState(state) {
  const bar = document.querySelector("#player");
  if (bar) bar.dataset.state = state;
  const label = {
    connecting: "Connecting…",
    live: "Live",
    buffering: "Buffering…",
    stopped: "Stopped",
    error: "Stream error",
  }[state];
  const status = document.querySelector("#player-status");
  if (status) status.textContent = label;
  document
    .querySelector("#player-toggle")
    ?.setAttribute(
      "aria-label",
      state === "stopped" || state === "error" ? "Play" : "Stop",
    );
}
function playerClock(seconds) {
  const total = Math.max(0, Math.floor(Number(seconds) || 0));
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = String(total % 60).padStart(2, "0");
  return h ? h + ":" + String(m).padStart(2, "0") + ":" + s : m + ":" + s;
}
// Keep the player's title on the track the mount is playing now.
function syncPlayerTrack(mounts) {
  if (!playerPath) return;
  const mount = mounts.find((m) => m.path === playerPath);
  if (mount) showPlayerTrack(mount);
}
// The path is only worth showing when the title is a track name.
function showPlayerTrack(mount) {
  const track = nowPlaying(mount);
  const title = document.querySelector("#player-title");
  const path = document.querySelector("#player-path");
  if (title) title.textContent = track || mount.path;
  if (path) path.textContent = track ? mount.path : "";
}
function startPlayback(audio) {
  const error = document.querySelector("#player-error");
  if (error) error.textContent = "";
  setPlayerState("connecting");
  audio.play().catch(() => {
    setPlayerState("error");
    setPlayerPath("");
    if (error)
      error.textContent =
        "Playback did not start. The stream may be offline, protected, or in a format this browser cannot play.";
  });
}
function playMount(mount) {
  const audio = document.querySelector("#player-audio");
  const bar = document.querySelector("#player");
  if (!audio || !bar) return;
  playerMount = mount.path;
  showPlayerTrack(mount);
  document.querySelector("#player-time").textContent = "0:00";
  audio.src = listenUrl(mount.path);
  bar.hidden = false;
  setPlayerPath(mount.path);
  startPlayback(audio);
}
// A live stream has no pause: stopping drops the connection, playing again
// joins the live edge.
function stopStream() {
  const audio = document.querySelector("#player-audio");
  if (audio) {
    audio.pause();
    audio.removeAttribute("src");
    audio.load();
  }
  setPlayerState("stopped");
  setPlayerPath("");
}
function togglePlayer() {
  const audio = document.querySelector("#player-audio");
  const state = document.querySelector("#player")?.dataset.state;
  if (!audio) return;
  if (state === "stopped" || state === "error") {
    if (!playerMount) return;
    audio.src = listenUrl(playerMount);
    setPlayerPath(playerMount);
    startPlayback(audio);
  } else stopStream();
}
function stopPlayer() {
  const bar = document.querySelector("#player");
  playerMount = "";
  stopStream();
  if (bar) bar.hidden = true;
}
function setPlayerVolume(percent) {
  const audio = document.querySelector("#player-audio");
  if (audio) {
    audio.volume = Math.min(Math.max(Number(percent) / 100, 0), 1);
    audio.muted = audio.volume === 0;
  }
  syncMuteButton();
}
// The volume meter is eight bars; the transparent range input on top of it
// handles pointer, touch and keyboard.
function paintVolume() {
  const audio = document.querySelector("#player-audio");
  const level = audio && !audio.muted ? Math.round(audio.volume * 8) : 0;
  document
    .querySelectorAll(".volume-bars i")
    .forEach((bar, index) => bar.classList.toggle("on", index < level));
}
function toggleMute() {
  const audio = document.querySelector("#player-audio");
  if (!audio) return;
  audio.muted = !audio.muted;
  syncMuteButton();
}
function syncMuteButton() {
  const audio = document.querySelector("#player-audio");
  const mute = document.querySelector("#player-mute");
  if (!audio || !mute) return;
  mute.dataset.muted = String(audio.muted);
  mute.setAttribute("aria-label", audio.muted ? "Unmute" : "Mute");
  paintVolume();
}
// The stream address and its playlist files, for players that take a URL or a file.
const PLAYLISTS = [
  ["M3U", ".m3u"],
  ["PLS", ".pls"],
  ["XSPF", ".xspf"],
];
function streamLinks(path) {
  const details = element("details", undefined, "stream-links");
  details.dataset.persist = "links:" + path;
  const summary = element("summary", "Links");
  summary.dataset.focus = "links:" + path;
  const list = element("div", undefined, "link-list");
  const base = listenUrl(path);
  for (const [label, suffix] of [["Stream", ""], ...PLAYLISTS]) {
    const row = element("div", undefined, "link-row");
    const url = element("input", undefined, "input");
    url.readOnly = true;
    url.value = base + suffix;
    url.dataset.focus = "url:" + label + path;
    url.setAttribute("aria-label", label + " URL for " + path);
    url.addEventListener("focus", () => url.select());
    const copy = iconButton("copy", "Copy " + label + " URL", () =>
      copyText(url.value, copy, url),
    );
    copy.dataset.focus = "copy:" + label + path;
    row.append(element("span", label, "link-label"), url, copy);
    list.append(row);
  }
  details.append(summary, list);
  return details;
}
// The public status page streams with one shared audio element and no player bar.
let publicAudio = null;
function stopPublic() {
  if (publicAudio) {
    publicAudio.pause();
    publicAudio.removeAttribute("src");
    publicAudio.load();
  }
  setPlayerPath("");
}
function playPublic(path) {
  if (!publicAudio) {
    publicAudio = document.createElement("audio");
    publicAudio.addEventListener("ended", stopPublic);
    publicAudio.addEventListener("error", () => {
      if (!publicAudio.getAttribute("src")) return;
      errorBox.textContent =
        "Playback failed. The stream may be offline or in a format this browser cannot play.";
      setPlayerPath("");
    });
  }
  errorBox.textContent = "";
  publicAudio.src = listenUrl(path);
  setPlayerPath(path);
  publicAudio.play().catch(() => {
    errorBox.textContent =
      "Playback did not start. The stream may be offline or in a format this browser cannot play.";
    setPlayerPath("");
  });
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
  const copy = iconButton("copy", "Copy URL", () =>
    copyText(listenUrl(mount.path), copy),
  );
  copy.dataset.focus = "copy:" + mount.path;
  row.append(copy, playButton(mount));
  return row;
}
// Play starts the test stream; while that mount is streaming it becomes Stop.
function playButton(mount) {
  const playing = playerPath === mount.path;
  const play = playing
    ? iconButton("stop", "Stop", () => stopStream())
    : iconButton("play", "Play", () => playMount(mount));
  play.dataset.focus = "play:" + mount.path;
  const blocked = playing ? "" : listenState(mount);
  play.disabled = Boolean(blocked);
  if (blocked) play.title = blocked;
  return play;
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
      "/console/api/history?" +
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
  const live = mounts
    .filter((m) => m.source)
    .sort(
      (a, b) =>
        b.active_listeners - a.active_listeners || a.path.localeCompare(b.path),
    );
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
    const name = element("div", undefined, "on-air-name");
    name.append(link);
    text.append(name);
    if (title) text.append(element("div", title, "on-air-title"));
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
    const s = await api("/console/status");
    const running = s.state === "running";
    const version = document.querySelector("#version");
    if (version && s.version) version.textContent = "v" + s.version;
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
    facts = {
      public_url: s.public_url || null,
      listen_port: Number(s.listen_port) || 0,
      tls: Boolean(s.tls),
      public_listener: Boolean(s.public_listener),
    };
    const live = new Set(
      s.mounts.filter((m) => m.available).map((m) => m.mount),
    );
    if (playerPath && !live.has(playerPath)) stopPublic();
    const list = element("ul", undefined, "stream-list");
    for (const m of s.mounts) {
      const row = element(
        "li",
        undefined,
        "stream-row" + (m.available ? "" : " is-offline"),
      );
      const name = element("div", undefined, "stream-id");
      name.append(
        tech(m.mount),
        element(
          "span",
          m.available ? (m.codec || "").toUpperCase() || "Live" : "Offline",
          "cell-secondary",
        ),
      );
      if (m.available && m.bitrate_kbps)
        name.append(
          element("span", m.bitrate_kbps + " kbps", "cell-secondary"),
        );
      const side = element("div", undefined, "stream-actions");
      side.append(
        element(
          "span",
          m.available && m.listeners != null ? m.listeners + " listening" : "",
          "stream-count",
        ),
      );
      if (m.available) {
        const playing = playerPath === m.mount;
        const toggle = iconButton(
          playing ? "stop" : "play",
          playing ? "Stop" : "Play",
          playing ? stopPublic : () => playPublic(m.mount),
        );
        toggle.dataset.focus = "play:" + m.mount;
        side.append(toggle);
      }
      row.append(name, side, streamLinks(m.mount));
      list.append(row);
    }
    view.append(list);
    return view;
  }
  if (!csrf) {
    const session = await api("/console/session");
    csrf = session.csrf;
    facts = {
      public_url: session.public_url || null,
      listen_port: Number(session.listen_port) || 0,
      tls: Boolean(session.tls),
      public_listener: Boolean(session.public_listener),
    };
  }
  if (page === "Overview") {
    const [s, mounts, past] = await Promise.all([
      api("/console/api/stats"),
      api("/console/api/mounts"),
      history(""),
    ]);
    syncPlayerTrack(mounts);
    if (s.state !== "accepting") {
      // Only an unusual state earns a notice; accepting connections is the default.
      const notice = element("div", undefined, "service-status");
      notice.append(
        stateText(
          s.state === "draining" ? "Not accepting connections" : s.state,
        ),
      );
      notice.append(
        element(
          "span",
          s.state === "draining"
            ? "New listeners and sources are refused; current ones finish."
            : "The server is shutting down.",
          "muted",
        ),
      );
      view.append(notice);
    }
    const metrics = element("div", undefined, "metric-strip");
    for (const [label, count, context] of [
      [
        "Live sources",
        s.active_sources,
        "of " + s.configured_mounts + " mounts",
      ],
      ["Listeners", s.active_listeners, "Right now"],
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
      const m = await api("/console/api/mounts" + mountPath(mountDetail));
      syncPlayerTrack([m]);
      const heading = element("div", undefined, "detail-heading");
      heading.append(button("← All mounts", () => navigate("Mounts")));
      if (m.state !== "accepting") heading.append(stateText(m.state));
      if (m.source)
        heading.append(
          control(
            "Disconnect source",
            "/console/api/sources" +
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
      const copy = iconButton("copy", "Copy URL", () =>
        copyText(url.value, copy, url),
      );
      copy.dataset.focus = "copy:" + m.path;
      const why = listenState(m);
      row.append(url, copy, playButton(m));
      listen.append(row);
      listen.append(
        element(
          "p",
          why ||
            (facts.public_url
              ? "Using the public address from the server configuration."
              : facts.public_listener
                ? "Using the address of this page. If listeners use a different one, set public_url in [ui]."
                : "Address guessed from the listen port. Behind a proxy or a different domain, set public_url in [ui] so these links are right."),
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
      const mounts = await api("/console/api/mounts");
      syncPlayerTrack(mounts);
      view.append(
        filteredTable(
          "Mounts",
          [
            [
              "Mount",
              (m) => {
                const link = button(m.path, () => navigate("Mounts", m.path));
                link.className = "text-button";
                const cell = element("div", undefined, "mount-cell");
                cell.append(link, listenControls(m));
                return cell;
              },
            ],
            // "Accepting" is the normal state of every mount; only show a
            // State column when something differs or a source recently ended.
            ...(mounts.some(
              (m) => m.state !== "accepting" || m.last_source_disconnect_reason,
            )
              ? [
                  [
                    "State",
                    (m) =>
                      stack(
                        m.state === "accepting" ? "—" : stateText(m.state),
                        m.last_source_disconnect_reason
                          ? "Last ended: " +
                              m.last_source_disconnect_reason.replaceAll(
                                "_",
                                " ",
                              )
                          : "",
                      ),
                  ],
                ]
              : []),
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
    const relays = await api("/console/api/relays");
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
          ["Connected since", (r) => since(r.connected_since) || "—"],
          [
            "Failures",
            (r) =>
              stack(
                r.upstream_failures_total,
                r.failovers_total + " failovers",
              ),
          ],
          [
            "Last error",
            (r) =>
              r.last_error
                ? stack(
                    r.last_error.replaceAll("_", " "),
                    r.last_upstream_status
                      ? "HTTP " + r.last_upstream_status
                      : "",
                  )
                : "—",
          ],
          ["Retry in", (r) => age(r.retry_in_ms)],
          [
            "Actions",
            (r) =>
              control(
                "Reconnect relay",
                "/console/api/relays" +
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
      view.append(diagnostics("relays", "Relay diagnostics", { relays }));
  } else if (page === "HLS") {
    let disabled = false;
    const streams = await api("/console/api/hls").catch((err) => {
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
          ...(streams.some((s) => s.state !== "active")
            ? [["State", (s) => stateText(s.state)]]
            : []),
          [
            "Source",
            (s) => (s.source === "directory" ? "Directory" : "Ingest"),
          ],
          [
            "Listeners",
            (s) => (s.source === "directory" ? s.active_listeners : "—"),
          ],
          [
            "Content",
            (s) =>
              s.source === "directory"
                ? s.playlist_count +
                  (s.playlist_count === 1 ? " playlist" : " playlists")
                : s.rendition_count +
                  (s.rendition_count === 1 ? " rendition" : " renditions"),
          ],
          ["Stored", (s) => bytes(s.retained_bytes)],
        ],
        streams,
      ),
    );
    const selected = streams.find((s) => s.name === hlsStream);
    if (selected && selected.source === "directory") {
      const sessions = await api(
        "/console/api/hls/" + encodeURIComponent(hlsStream) + "/listeners",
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
    } else if (selected) {
      const renditions = await api(
        "/console/api/hls/" + encodeURIComponent(hlsStream) + "/renditions",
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
    const mounts = await api("/console/api/mounts");
    // Directory HLS has no mount: its streams are listed by name under an "hls:" key.
    const hlsStreams = (await api("/console/api/hls").catch(() => [])).filter(
      (s) => s.source === "directory",
    );
    const choices = [
      ...mounts.map((m) => ({ value: m.path, label: m.path })),
      ...hlsStreams.map((s) => ({
        value: "hls:" + s.name,
        label: "HLS " + s.name,
      })),
    ];
    if (!choices.some((c) => c.value === listenerMount)) {
      listenerMount = choices[0]?.value || "";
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
    const label = element("label", "Mount", "sr-only");
    label.htmlFor = "listener-mount";
    const select = selectBox({
      id: "listener-mount",
      options: choices,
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
    if (listenerMount.startsWith("hls:")) {
      const name = listenerMount.slice(4);
      const sessions = await api(
        "/console/api/hls/" + encodeURIComponent(name) + "/listeners",
      );
      view.append(
        element(
          "p",
          "HLS has no connection to count, so these are estimated from recent requests.",
          "muted",
        ),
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
      return view;
    }
    const result = await api(
      "/console/api/listeners?mount=" +
        encodeURIComponent(listenerMount) +
        "&limit=100" +
        (listenerAfter ? "&after=" + listenerAfter : ""),
    );
    view.append(
      table(
        [
          [
            "Connection",
            (l) => {
              const ua = l.connection?.user_agent;
              const agent = ua
                ? element("span", ua, "cell-secondary cell-clip")
                : "";
              if (agent) agent.title = ua;
              return stack(
                tech(l.connection?.client_ip || l.connection?.remote_address),
                agent,
              );
            },
          ],
          [
            "Mount",
            (l) =>
              stack(
                tech(l.requested_mount),
                l.serving_mount && l.serving_mount !== l.requested_mount
                  ? "Serving " + l.serving_mount
                  : "",
              ),
          ],
          [
            "Connected",
            (l) => stack(age(l.duration_ms), since(l.connected_since)),
          ],
          ["Sent", (l) => bytes(l.bytes_sent)],
          [
            "ID",
            (l) => {
              const id = tech(String(l.id).slice(0, 8));
              id.title = l.id;
              return id;
            },
          ],
          [
            "Actions",
            (l) => {
              const row = element("div", undefined, "row-actions");
              const info = button("Info", () =>
                showInfo(
                  "Listener " +
                    (l.connection?.client_ip ||
                      l.connection?.remote_address ||
                      String(l.id).slice(0, 8)),
                  l,
                  info,
                ),
              );
              info.dataset.focus = "info:" + l.id;
              row.append(
                info,
                control(
                  "Disconnect",
                  "/console/api/listeners/" + l.id,
                  "DELETE",
                ),
              );
              return row;
            },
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
  } else if (page === "System") {
    const s = await api("/console/api/server");
    const danger = element("section", undefined, "danger-zone");
    const heading = element("div");
    heading.append(
      element("h2", "Connections"),
      element(
        "p",
        "New listeners and sources are refused. Current ones keep going until they disconnect. Restart the server to accept connections again.",
        "muted",
      ),
    );
    danger.append(
      heading,
      control(STOP_ACCEPTING, "/console/api/server/drain", "POST"),
    );
    view.append(
      systemSummary(s),
      systemGroups(s),
      diagnostics("system-capabilities", "Capabilities", {
        capabilities: s.capabilities,
      }),
      diagnostics(
        "system-counters",
        "Aggregate counters",
        await api("/console/api/stats"),
      ),
      danger,
    );
  }
  return view;
}
// System page: the four facts an operator checks first, then grouped details.
function systemSummary(s) {
  const strip = element("div", undefined, "metric-strip");
  const draining = s.state !== "accepting";
  for (const [label, text, context] of [
    [
      "State",
      humanLabel(s.state),
      draining && s.drain_age_ms != null
        ? "Draining for " + age(s.drain_age_ms)
        : "Taking listeners and sources",
    ],
    ["Version", s.version, s.name],
    [
      "Uptime",
      age(s.uptime_ms),
      "Since " + new Date(Number(s.started_at)).toLocaleString(),
    ],
    [
      "Configuration",
      "#" + s.config_generation,
      "Committed " + new Date(Number(s.config_committed_at)).toLocaleString(),
    ],
  ]) {
    const metric = element("div", undefined, "metric");
    metric.append(
      element("p", label, "metric-label"),
      element("strong", value(text), "metric-value"),
      element("p", context, "muted"),
    );
    strip.append(metric);
  }
  return strip;
}
function systemGroups(s) {
  const yesNo = (v) => (v ? "Yes" : "No");
  const wrap = element("div", undefined, "detail-groups");
  const rules = Object.entries(s.access ?? {}).filter(([, v]) =>
    Array.isArray(v) ? v.length : v,
  );
  wrap.append(
    section("Features", {
      geoip_loaded: yesNo(s.geoip_loaded),
      mount_access_enabled: yesNo(s.mount_access_enabled),
      hls_listener_auth: s.hls_listener_auth,
    }),
    section("Limits", s.limits),
    section(
      "Access rules",
      rules.length ? Object.fromEntries(rules) : { rules: "None configured" },
    ),
  );
  return wrap;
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
document.querySelector("#theme")?.append(
  selectBox({
    id: "theme-select",
    options: [
      { value: "auto", label: "System" },
      { value: "light", label: "Light" },
      { value: "dark", label: "Dark" },
    ],
    selected: theme,
    onChange: setTheme,
  }),
);
document.querySelector("#theme-select")?.setAttribute("aria-label", "Theme");
if (mode === "login") {
  document.querySelector("#login").addEventListener("submit", async (event) => {
    event.preventDefault();
    const submit = event.target.querySelector("button");
    submit.disabled = true;
    try {
      await api("/console/login", "POST", {
        username: document.querySelector("#username").value,
        password: document.querySelector("#password").value,
      });
      location.replace(uiPrefix + "/console");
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
  document
    .querySelector("#player-toggle")
    ?.addEventListener("click", togglePlayer);
  document.querySelector("#player-mute")?.addEventListener("click", toggleMute);
  document
    .querySelector("#player-volume")
    ?.addEventListener("input", (event) => setPlayerVolume(event.target.value));
  const playerAudio = document.querySelector("#player-audio");
  paintVolume();
  for (const [name, state] of [
    ["playing", "live"],
    ["waiting", "buffering"],
    ["stalled", "buffering"],
  ])
    playerAudio?.addEventListener(name, () => {
      if (playerAudio.getAttribute("src")) setPlayerState(state);
    });
  // Something outside the page paused it (a media key, say): treat it as stopped.
  playerAudio?.addEventListener("pause", () => {
    if (playerAudio.getAttribute("src")) stopStream();
  });
  playerAudio?.addEventListener("timeupdate", () => {
    const time = document.querySelector("#player-time");
    if (time) time.textContent = playerClock(playerAudio.currentTime);
  });
  playerAudio?.addEventListener("error", () => {
    const error = document.querySelector("#player-error");
    if (playerAudio.getAttribute("src")) {
      setPlayerState("error");
      setPlayerPath("");
      if (error)
        error.textContent =
          "Playback failed. The stream may be offline, protected, or in a format this browser cannot play.";
    }
  });
  document.querySelector("#logout")?.addEventListener("click", async () => {
    if (busy) return;
    setBusy(true);
    clearTimeout(timer);
    try {
      await api("/console/logout", "POST");
      content.replaceChildren();
      csrf = "";
      location.replace(uiPrefix + "/console");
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
