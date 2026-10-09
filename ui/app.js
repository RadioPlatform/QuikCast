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
    "uk-button uk-button-small " +
      (danger ? "uk-button-danger" : "uk-button-default"),
  );
  node.type = "button";
  node.dataset.focus = label;
  node.addEventListener("click", action);
  return node;
}
function table(columns, rows) {
  const wrap = element("div", undefined, "table-wrap uk-overflow-auto");
  const node = element(
    "table",
    undefined,
    "uk-table uk-table-small uk-table-divider uk-table-hover",
  );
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
  if (!rows.length) {
    const td = element("td", "No current entries");
    td.colSpan = columns.length;
    const tr = element("tr");
    tr.append(td);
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
  const entries = [];
  function visit(object, prefix = "") {
    for (const [key, v] of Object.entries(object)) {
      const label = prefix + key;
      if (v && typeof v === "object" && !Array.isArray(v))
        visit(v, label + ".");
      else entries.push({ label, v });
    }
  }
  visit(data);
  const node = table(
    [
      ["Field", (r) => r.label.replaceAll("_", " ")],
      ["Current value", (r) => r.v],
    ],
    entries,
  );
  node.classList.add("kv");
  return node;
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
  page = next;
  mountDetail = detail;
  revision++;
  actionError = "";
  schedule(0);
}
function confirmAction(label) {
  const dialog = element("dialog", undefined, "uk-modal-dialog uk-modal-body");
  const title = element("h2", label + "?");
  title.id = "confirm-title";
  dialog.setAttribute("aria-labelledby", title.id);
  const cancel = button("Cancel", () => dialog.close("cancel"));
  const accept = button(label, () => dialog.close("accept"), true);
  const actions = element("div", undefined, "toolbar");
  actions.append(cancel, accept);
  dialog.append(title, actions);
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
    const state =
      s.state === "running"
        ? "Operational"
        : s.state === "draining"
          ? "Draining"
          : "Shutting down";
    const summary = element("div", undefined, "public-service");
    const signal = element(
      "span",
      undefined,
      "status-signal " + (s.state === "running" ? "healthy" : "limited"),
    );
    signal.setAttribute("aria-hidden", "true");
    const heading = element("div");
    heading.append(
      element("strong", state),
      element(
        "p",
        s.state === "running"
          ? "The server is accepting connections."
          : "The server is not accepting new streams or listeners.",
        "muted",
      ),
    );
    summary.append(
      signal,
      heading,
      element("span", "Quikcast " + s.version, "public-version muted"),
    );
    view.append(summary);
    const metrics = element("div", undefined, "metric-strip public-metrics");
    for (const [label, count, context] of [
      ["Live sources", s.active_sources, "Across the server"],
      ["Listeners", s.listeners, "Connected right now"],
      ["Uptime", duration(s.uptime_ms), "Since server start"],
    ]) {
      const metric = element("div", undefined, "metric");
      metric.append(
        element("p", label, "metric-label"),
        element("strong", value(count), "metric-value"),
        element("p", context, "muted"),
      );
      metrics.append(metric);
    }
    view.append(metrics);
    const streamsHeading = element("div", undefined, "streams-heading");
    streamsHeading.append(
      element("h2", "Streams"),
      element(
        "span",
        "HLS playback " + (s.hls_available ? "available" : "unavailable"),
        "muted",
      ),
    );
    view.append(streamsHeading);
    if (s.mounts.length) {
      view.append(
        table(
          [
            [
              "Stream",
              (m) => {
                const name = element("div", undefined, "stream-name");
                name.append(
                  tech(m.mount),
                  element(
                    "span",
                    m.content_type || "No active source",
                    "muted",
                  ),
                );
                return name;
              },
            ],
            [
              "Status",
              (m) =>
                element(
                  "span",
                  m.available ? "Online" : "Offline",
                  m.available ? "stream-online" : "muted",
                ),
            ],
            ["Format", (m) => m.codec || "—"],
            ["Listeners", (m) => m.listeners],
          ],
          s.mounts,
        ),
      );
    } else {
      view.append(
        element("p", "No streams are shared publicly.", "streams-empty"),
      );
    }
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
      element("span", "Server " + value(s.state), "status-text"),
      element("span", "Uptime · " + duration(s.uptime_ms), "muted"),
    );
    view.append(status);
    const metrics = element("div", undefined, "metric-strip");
    for (const [label, count, context] of [
      [
        "Active sources",
        s.active_sources,
        s.configured_mounts + " configured mounts",
      ],
      ["Listeners", s.active_listeners, "Connected right now"],
      [
        "Connected relays",
        s.relays.connected,
        s.relays.configured + " configured relays",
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
        element("p", context, "muted"),
      );
      metrics.append(metric);
    }
    view.append(metrics);
    const groups = element("div", undefined, "overview-groups");
    for (const [title, description, data] of [
      [
        "Traffic",
        "Cumulative bytes since server start",
        {
          "Bytes received": s.bytes_ingested_total,
          "Bytes delivered": s.bytes_served_total,
        },
      ],
      [
        "Delivery",
        "Current relay and HLS state",
        {
          "Relays in backoff": s.relays.backoff,
          "HLS renditions": s.hls.rendition_count,
          "HLS objects": s.hls.object_count,
        },
      ],
      [
        "Access & validation",
        "Cumulative rejections since server start",
        {
          "Source authentication": s.source_auth_denials_total,
          "Listener access rules": s.listener_acl_denials_total,
          "Listener signed URLs": s.listener_signed_auth_denials_total,
          "HLS rejections": s.hls_rejections_total,
        },
      ],
    ]) {
      const section = element("section", undefined, "overview-group");
      section.append(
        element("h2", title),
        element("p", description, "muted"),
        kv(data),
      );
      groups.append(section);
    }
    view.append(groups);
  } else if (page === "Mounts") {
    if (mountDetail) {
      const m = await api("/ui/api/mounts" + mountPath(mountDetail));
      view.append(button("Back to mounts", () => navigate("Mounts")));
      view.append(element("h2", m.path));
      if (m.source)
        view.append(
          control(
            "Disconnect source",
            "/ui/api/sources" +
              mountPath(m.path) +
              "?generation=" +
              m.source.generation,
            "DELETE",
          ),
        );
      view.append(
        kv({
          state: m.state,
          fallback: m.fallback,
          active_listeners: m.active_listeners,
          effective_listener_limit: m.effective_listener_limit,
          remaining_listener_capacity: m.remaining_listener_capacity,
          bytes_ingested: m.bytes_ingested,
          bytes_served: m.bytes_served,
          source: m.source
            ? {
                generation: m.source.generation,
                state: m.source.state,
                connected_since: m.source.connected_since,
                age_ms: m.source.age_ms,
                content_type: m.source.content_type,
                format: m.source.format,
                codec: m.source.codec,
                sample_rate_hz: m.source.sample_rate_hz,
                channels: m.source.channels,
                bits_per_sample: m.source.bits_per_sample,
                track: m.source.track,
                ring: m.source.ring,
                bytes_received: m.source.bytes_received,
              }
            : null,
          relay: m.relay,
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
        table(
          [
            ["Mount", (m) => button(m.path, () => navigate("Mounts", m.path))],
            ["State", (m) => m.state],
            ["Source", (m) => (m.relay ? "relay" : m.source ? "push" : "—")],
            ["Codec", (m) => m.source?.codec],
            ["Listeners", (m) => m.active_listeners],
            ["Source age (ms)", (m) => m.source?.age_ms],
            ["Bytes in", (m) => m.bytes_ingested],
            ["Bytes out", (m) => m.bytes_served],
            ["Fallback", (m) => tech(m.fallback)],
            ["Last disconnect", (m) => m.last_source_disconnect_reason],
          ],
          mounts,
        ),
      );
    }
  } else if (page === "Relays") {
    const relays = await api("/ui/api/relays");
    view.append(
      table(
        [
          ["Mount", (r) => tech(r.mount)],
          ["State", (r) => r.state],
          ["Candidate", (r) => r.current_upstream_index],
          ["Candidates", (r) => r.upstream_count],
          ["Origin", (r) => r.current_upstream],
          ["Connected since", (r) => r.connected_since],
          ["Failovers", (r) => r.failovers_total],
          ["Upstream failures", (r) => r.upstream_failures_total],
          ["Backoff (ms)", (r) => r.retry_in_ms],
          [
            "Control",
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
      ),
    );
  } else if (page === "HLS") {
    const streams = await api("/ui/api/hls").catch((err) => {
      if (String(err.message).includes("HLS is disabled")) return [];
      throw err;
    });
    view.append(
      table(
        [
          [
            "Stream",
            (s) =>
              button(s.name, () => {
                hlsStream = s.name;
                revision++;
                schedule(0);
              }),
          ],
          ["State", (s) => s.state],
          ["Generation", (s) => s.generation],
          ["Playlist revision", (s) => s.playlist_revision],
          ["Renditions", (s) => s.rendition_count],
          ["Stored bytes", (s) => s.retained_bytes],
        ],
        streams,
      ),
    );
    if (hlsStream && streams.some((s) => s.name === hlsStream)) {
      const renditions = await api(
        "/ui/api/hls/" + encodeURIComponent(hlsStream) + "/renditions",
      );
      view.append(element("h2", hlsStream + " · Renditions"));
      view.append(
        table(
          [
            ["Name", (r) => tech(r.name)],
            ["Format", (r) => r.container],
            ["Codec", (r) => r.codec],
            ["Generation", (r) => r.generation],
            ["Revision", (r) => r.playlist_revision],
            ["Playlist version", (r) => r.playlist_version],
            ["Sequence", (r) => r.media_sequence],
            [
              "Objects",
              (r) => r.media_object_count + r.initialization_object_count,
            ],
            ["Stored bytes", (r) => r.retained_bytes],
            ["Allocated bytes", (r) => r.allocation_reserved_bytes],
            ["Publication", (r) => r.last_publication_since],
            ["Ingest", (r) => r.last_ingest_since],
          ],
          renditions,
        ),
      );
    }
  } else if (page === "Listeners") {
    const mounts = await api("/ui/api/mounts");
    if (!mounts.some((m) => m.path === listenerMount))
      listenerMount = mounts[0]?.path || "";
    const toolbar = element("div", undefined, "toolbar");
    const label = element("label", "Requested mount");
    label.htmlFor = "listener-mount";
    const select = element("select", undefined, "uk-select uk-form-small");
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
    if (listenerMount) {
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
            ["Duration (ms)", (l) => l.duration_ms],
            ["Bytes sent", (l) => l.bytes_sent],
            ["ICY", (l) => l.icy_metadata],
            ["Connection", (l) => l.connection],
            [
              "Control",
              (l) =>
                control(
                  "Disconnect listener",
                  "/ui/api/listeners/" + l.id,
                  "DELETE",
                ),
            ],
          ],
          result.items,
        ),
      );
      if (listenerAfter)
        view.append(
          button("First page", () => {
            listenerAfter = "";
            revision++;
            schedule(0);
          }),
        );
      if (result.next_after)
        view.append(
          button("Next page", () => {
            listenerAfter = result.next_after;
            revision++;
            schedule(0);
          }),
        );
    }
  } else if (page === "System") {
    const s = await api("/ui/api/server");
    view.append(control("Drain server", "/ui/api/server/drain", "POST"));
    view.append(kv(s));
    view.append(element("h2", "Aggregate counters"));
    view.append(kv(await api("/ui/api/stats")));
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
      const focused = content.contains(document.activeElement)
        ? document.activeElement.dataset.focus
        : null;
      content.replaceChildren(view);
      if (focused) {
        const next = Array.from(content.querySelectorAll("button,select")).find(
          (node) => node.dataset.focus === focused,
        );
        next?.focus({ preventScroll: true });
      }
      errorBox.textContent = actionError;
      const updated = document.querySelector("#updated");
      if (updated)
        updated.textContent =
          "Updated " +
          new Date().toLocaleTimeString() +
          " · refresh every 3 seconds";
      const title = document.querySelector("#title");
      if (title) title.textContent = mountDetail ? "Mount detail" : page;
      for (const tab of document.querySelectorAll("[data-page]")) {
        if (tab.dataset.page === page) tab.setAttribute("aria-current", "page");
        else tab.removeAttribute("aria-current");
      }
    }
  } catch (err) {
    content.replaceChildren();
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
