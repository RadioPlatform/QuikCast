"use strict";

const mode = document.body.dataset.mode;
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
function kv(data) {
  const node = element("dl", undefined, "facts");
  function visit(object, prefix = "") {
    for (const [key, v] of Object.entries(object)) {
      const label = prefix + key.replaceAll("_", " ");
      if (v && typeof v === "object" && !(v instanceof Node)) {
        visit(v, label + " · ");
      } else {
        const row = element("div", undefined, "fact");
        const dd = element("dd");
        dd.append(v instanceof Node ? v : document.createTextNode(value(v)));
        row.append(element("dt", label), dd);
        node.append(row);
      }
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
  if (secondary !== null && secondary !== undefined && secondary !== "")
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
function setBusy(state) {
  busy = state;
  for (const control of document.querySelectorAll("[data-mutation]"))
    control.disabled = state;
}
async function api(path, method = "GET", data) {
  const headers = { "X-Quikcast-UI": "1" };
  if (method !== "GET") headers["X-CSRF-Token"] = csrf;
  if (data) headers["Content-Type"] = "application/json";
  const res = await fetch(path, {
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
    location.replace("/ui");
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
const tech = (text) => element("code", value(text));
const control = (label, path, method) => {
  const node = button(label, () => mutate(path, method, label), true);
  node.dataset.mutation = "";
  node.dataset.focus = method + path;
  return node;
};
const mountPath = (path) => path.split("/").map(encodeURIComponent).join("/");
async function render() {
  const view = element("div");
  if (mode === "public") {
    const s = await api("/ui/status");
    const heading = element("div");
    heading.append(
      element(
        "h1",
        s.state === "running"
          ? "Operational"
          : s.state === "draining"
            ? "Draining"
            : "Shutting down",
        "status-heading " +
          (s.state === "running" ? "status-good" : "status-warn"),
      ),
    );
    const summary = element("section", undefined, "public-service");
    summary.append(heading, element("span", "v" + s.version, "muted"));
    view.append(summary);
    const metrics = element("div", undefined, "metric-strip public-metrics");
    for (const [label, count] of [
      ["Live sources", s.active_sources],
      ["Listeners", s.listeners],
      ["Uptime", duration(s.uptime_ms)],
    ]) {
      const metric = element("div", undefined, "metric");
      metric.append(
        element("p", label, "metric-label"),
        element("strong", value(count), "metric-value"),
      );
      metrics.append(metric);
    }
    view.append(metrics);
    const heading2 = element("div", undefined, "section-heading");
    heading2.append(
      element("h2", "Streams"),
      element(
        "span",
        "HLS " + (s.hls_available ? "available" : "unavailable"),
        "muted",
      ),
    );
    view.append(heading2);
    view.append(
      s.mounts.length
        ? table(
            [
              [
                "Stream",
                (m) =>
                  stack(
                    tech(m.mount),
                    [m.codec, m.content_type].filter(Boolean).join(" · ") ||
                      "No active source",
                  ),
              ],
              ["Status", (m) => stateText(m.available ? "Online" : "Offline")],
              ["Listeners", (m) => m.listeners],
            ],
            s.mounts,
          )
        : emptyState("No public streams", "No streams are shared publicly."),
    );
    view.append(
      element(
        "p",
        "Counts cover the whole server. Only publicly shared streams appear here.",
        "public-footnote muted",
      ),
    );
    return view;
  }
  if (!csrf) csrf = (await api("/ui/session")).csrf;
  if (page === "Overview") {
    const s = await api("/ui/api/stats");
    const status = element("div", undefined, "service-status");
    status.append(
      (() => {
        const state = element("div", undefined, "server-state");
        state.append(
          element("span", "Server", "muted"),
          stateText(
            s.state === "accepting" ? "Accepting connections" : s.state,
          ),
        );
        return state;
      })(),
      element("span", "Uptime " + duration(s.uptime_ms), "muted"),
    );
    view.append(status);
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
    view.append(metrics);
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
                Track: m.source.track,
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
                return stack(link, m.last_source_disconnect_reason);
              },
            ],
            ["State", (m) => stateText(m.state)],
            [
              "Source",
              (m) =>
                stack(
                  m.relay ? "Relay" : m.source ? "Push" : "—",
                  m.source?.codec,
                ),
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
            [m.path, m.state, m.source?.codec, m.relay ? "relay" : "push"].join(
              " ",
            ),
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
                "Candidate " +
                  value(r.current_upstream_index) +
                  " · " +
                  r.upstream_count +
                  " origins",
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
    if (hlsStream && streams.some((s) => s.name === hlsStream)) {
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
    const select = element("select", undefined, "input");
    select.id = "listener-mount";
    select.dataset.focus = "listener-mount";
    for (const m of mounts) {
      const opt = element("option", m.path);
      opt.value = m.path;
      select.append(opt);
    }
    select.value = listenerMount;
    select.addEventListener("change", () => {
      listenerMount = select.value;
      listenerAfter = "";
      revision++;
      schedule(0);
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
  if (busy || document.hidden) {
    schedule();
    return;
  }
  setBusy(true);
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
      location.replace("/ui");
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
  document.querySelector("#logout")?.addEventListener("click", async () => {
    if (busy) return;
    setBusy(true);
    clearTimeout(timer);
    try {
      await api("/ui/logout", "POST");
      content.replaceChildren();
      csrf = "";
      location.replace("/ui");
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
