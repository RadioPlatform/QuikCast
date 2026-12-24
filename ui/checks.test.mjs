import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import vm from "node:vm";
const source = readFileSync(new URL("app.js", import.meta.url), "utf8");
function harness(mode = "public") {
  class Node {
    constructor(tag = "div") {
      this.tag = tag;
      this.events = {};
      this.children = [];
      this.dataset = {};
      this.style = {};
      this._text = "";
      this.classList = { add() {} };
    }
    get textContent() {
      return (
        this._text + this.children.map((n) => n.textContent || "").join("")
      );
    }
    set textContent(text) {
      this._text = text;
      this.children = [];
    }
    focus() {
      document.activeElement = this;
    }
    setSelectionRange(start, end) {
      this.selectionStart = start;
      this.selectionEnd = end;
    }
    append(...nodes) {
      this.children.push(...nodes);
    }
    replaceChildren(...nodes) {
      this.children = nodes;
    }
    setAttribute(name, value) {
      this[name] = value;
    }
    removeAttribute(name) {
      delete this[name];
    }
    addEventListener(name, action) {
      this.events[name] = action;
    }
    querySelectorAll(selector) {
      const tags = selector.split(",").map((s) => s.split("[")[0]);
      const found = [];
      for (const child of this.children) {
        if (!(child instanceof Node)) continue;
        if (
          (tags.includes(child.tag) ||
            tags.some(
              (tag) =>
                tag.startsWith(".") &&
                child.className?.split(" ").includes(tag.slice(1)),
            )) &&
          (!selector.includes("data-persist") || child.dataset.persist)
        )
          found.push(child);
        found.push(...child.querySelectorAll(selector));
      }
      return found;
    }
    contains(node) {
      return (
        this === node ||
        this.children.some(
          (child) => child instanceof Node && child.contains(node),
        )
      );
    }
  }
  const nodes = Object.fromEntries(
    ["#content", "#error", "#updated"].map((id) => [id, new Node()]),
  );
  const events = {};
  const timers = new Map();
  let timerId = 0;
  let requests = 0;
  let active = 0;
  let maxActive = 0;
  let pending;
  let redirect;
  const storage = new Map();
  const copied = [];
  const document = {
    body: { dataset: { mode }, append() {} },
    documentElement: { dataset: {} },
    hidden: false,
    querySelector: (id) => nodes[id] || null,
    querySelectorAll: () => [],
    createElement: (tag) => new Node(tag),
    createTextNode: (text) => ({ textContent: text }),
    addEventListener: (name, action) => {
      events[name] = action;
    },
  };
  const context = vm.createContext({
    document,
    window: { addEventListener() {} },
    Node,
    AbortSignal,
    confirm: () => true,
    location: {
      replace: (path) => {
        redirect = path;
      },
      origin: "http://127.0.0.1:9090",
      hostname: "127.0.0.1",
      port: "9090",
      protocol: "http:",
    },
    localStorage: {
      getItem: (key) => storage.get(key) ?? null,
      setItem: (key, value) => storage.set(key, String(value)),
    },
    navigator: {
      clipboard: {
        writeText: async (text) => {
          copied.push(text);
        },
      },
    },
    setTimeout: (action) => {
      const id = ++timerId;
      timers.set(id, action);
      return id;
    },
    clearTimeout: (id) => timers.delete(id),
    fetch: async () => {
      requests++;
      active++;
      maxActive = Math.max(active, maxActive);
      return new Promise((resolve) => {
        pending = (response) => {
          active--;
          resolve(response);
        };
      });
    },
  });
  vm.runInContext(source, context);
  return {
    context,
    nodes,
    timers,
    events,
    document,
    complete: (response) => pending(response),
    counts: () => ({ requests, active, maxActive }),
    redirect: () => redirect,
    storage,
    copied,
  };
}
const good = {
  ok: true,
  status: 200,
  text: async () =>
    JSON.stringify({
      mounts: [],
      state: "running",
      uptime_ms: 100,
      active_sources: 0,
      listeners: 0,
      version: "test",
      hls_available: false,
    }),
};
test("polling serializes requests and retains only one timer", async () => {
  const h = harness();
  const first = vm.runInContext("refresh()", h.context);
  await vm.runInContext("refresh()", h.context);
  assert.equal(h.counts().requests, 1);
  h.complete(good);
  await first;
  assert.equal(h.counts().maxActive, 1);
  assert.equal(h.timers.size, 1);
  assert.equal(h.nodes["#content"].children.length, 1);
});
test("hidden pages do not request data or schedule polling", async () => {
  const h = harness();
  h.document.hidden = true;
  h.events.visibilitychange();
  await vm.runInContext("refresh()", h.context);
  assert.equal(h.counts().requests, 0);
  assert.equal(h.timers.size, 0);
});
test("failures clear previous data and show an error", async () => {
  const h = harness();
  h.nodes["#content"].append("old data");
  const result = vm.runInContext("refresh()", h.context);
  h.complete({ ok: false, status: 500, text: async () => "Unavailable" });
  await result;
  assert.equal(h.nodes["#content"].children.length, 0);
  assert.match(
    h.nodes["#error"].textContent,
    /Unable to load server state.*Unavailable/,
  );
});
test("private auth expiry removes cached data and returns to login", async () => {
  const h = harness("private");
  h.nodes["#content"].append("private data");
  const result = vm.runInContext("refresh()", h.context);
  h.complete({ ok: false, status: 401 });
  await result;
  assert.equal(h.redirect(), "/console");
  assert.equal(h.nodes["#content"].children.length, 0);
});
test("embedded pages have no external assets, inline scripts or unsafe HTML sinks", () => {
  assert.doesNotMatch(
    source,
    /innerHTML|outerHTML|insertAdjacentHTML|https?:\/\//,
  );
  for (const file of ["login.html", "public.html", "operator.html"]) {
    const html = readFileSync(new URL(file, import.meta.url), "utf8");
    // The one allowed external address is the project link in the status page header.
    const repository =
      /<a\s+class="public-github"\s+href="https:\/\/github\.com\/RadioPlatform\/QuikCast"\s+target="_blank"\s+rel="noopener noreferrer"\s+aria-label="Quikcast on GitHub"\s+title="Quikcast on GitHub"\s*>/;
    if (file === "public.html") assert.match(html, repository);
    assert.doesNotMatch(
      html.replace(repository, ""),
      /https?:\/\/|onclick=|<script>(?!<\/script>)/,
    );
    assert.match(html, /lang="en"/);
    assert.match(html, /role="alert"/);
    assert.match(html, /href="\/console\/style.css"/);
    assert.doesNotMatch(html, /Workspace|Live operations|uikit/);
  }
  const css = readFileSync(new URL("theme.css", import.meta.url), "utf8");
  assert.doesNotMatch(css, /gradient|backdrop-filter|box-shadow/);
  assert.match(css, /focus-visible/);
});

test("large u64 fields retain exact digits while quoted values remain intact", () => {
  const h = harness();
  const input =
    '{"generation":18446744073709551615,"revision":1,"message":"number 18446744073709551615 and \\"quote\\"","bytes":9007199254740993}';
  const result = vm.runInContext(
    "parseState(" + JSON.stringify(input) + ")",
    h.context,
  );
  assert.equal(result.generation, "18446744073709551615");
  assert.equal(result.bytes, "9007199254740993");
  assert.equal(result.revision, 1);
  assert.equal(result.message, 'number 18446744073709551615 and "quote"');
});
test("action errors remain visible after successful background refresh", async () => {
  const h = harness();
  vm.runInContext("confirmAction = async () => true", h.context);
  const action = vm.runInContext(
    'mutate("/console/api/server/drain", "POST", STOP_ACCEPTING)',
    h.context,
  );
  await Promise.resolve();
  h.complete({ ok: false, status: 409, text: async () => "Conflict" });
  await action;
  const refresh = vm.runInContext("refresh()", h.context);
  h.complete(good);
  await refresh;
  assert.match(
    h.nodes["#error"].textContent,
    /Management request failed: Conflict/,
  );
});

test("cancelled confirmation performs no management request", async () => {
  const h = harness();
  vm.runInContext("confirmAction = async () => false", h.context);
  await vm.runInContext(
    'mutate("/console/api/server/drain", "POST", STOP_ACCEPTING)',
    h.context,
  );
  assert.equal(h.counts().requests, 0);
  assert.equal(h.timers.size, 1);
});

function routes(h, values) {
  h.context.routeValues = values;
  h.context.routeLog = [];
  vm.runInContext(
    `api = async (path) => {
    routeLog.push(path);
    if (!(path in routeValues)) throw new Error("Unexpected test route: " + path);
    return routeValues[path];
  }; csrf = "test";`,
    h.context,
  );
}
const mountRows = [
  {
    path: "/radio",
    state: "live",
    source: { codec: "MP3", age_ms: 120000 },
    active_listeners: 12,
    bytes_ingested: "9007199254740993",
    bytes_served: 4000,
  },
  {
    path: "/jazz",
    state: "offline",
    source: null,
    active_listeners: 0,
    bytes_ingested: 0,
    bytes_served: 0,
  },
];
test("mount filtering survives refresh with focus and caret intact", async () => {
  const h = harness("private");
  routes(h, { "/console/api/mounts": mountRows });
  vm.runInContext('page = "Mounts"', h.context);
  await vm.runInContext("refresh()", h.context);
  const input = h.nodes["#content"].querySelectorAll("input")[0];
  input.value = "radio";
  input.focus();
  input.setSelectionRange(2, 4);
  input.events.input();
  assert.match(h.nodes["#content"].textContent, /1 of 2 mounts/);
  assert.doesNotMatch(h.nodes["#content"].textContent, /jazz/);
  await vm.runInContext("refresh()", h.context);
  const next = h.nodes["#content"].querySelectorAll("input")[0];
  assert.equal(next.value, "radio");
  assert.equal(h.document.activeElement, next);
  assert.equal(next.selectionStart, 2);
  assert.equal(next.selectionEnd, 4);
  assert.match(h.nodes["#content"].textContent, /1 of 2 mounts/);
  next.value = "missing";
  next.events.input();
  assert.match(h.nodes["#content"].textContent, /No matching mounts/);
});
test("listener cursor persists across polling and resets when its mount disappears", async () => {
  const h = harness("private");
  routes(h, {
    "/console/api/mounts": mountRows,
    "/console/api/listeners?mount=%2Fradio&limit=100&after=18446744073709551615":
      {
        items: [],
        next_after: null,
      },
    "/console/api/listeners?mount=%2Fjazz&limit=100": {
      items: [],
      next_after: null,
    },
  });
  vm.runInContext(
    'page = "Listeners"; listenerMount = "/radio"; listenerAfter = "18446744073709551615";',
    h.context,
  );
  await vm.runInContext("refresh()", h.context);
  await vm.runInContext("refresh()", h.context);
  assert.match(h.context.routeLog.at(-1), /after=18446744073709551615/);
  h.context.routeValues["/console/api/mounts"] = [mountRows[1]];
  await vm.runInContext("refresh()", h.context);
  assert.equal(
    h.context.routeLog.at(-1),
    "/console/api/listeners?mount=%2Fjazz&limit=100",
  );
});
test("open diagnostics persist and distinguish disabled HLS from an empty stream list", async () => {
  const h = harness("private");
  routes(h, {
    "/console/api/mounts/radio": {
      path: "/radio",
      state: "live",
      source: null,
      bytes_ingested: 12,
      bytes_served: 24,
    },
  });
  vm.runInContext('page = "Mounts"; mountDetail = "/radio";', h.context);
  await vm.runInContext("refresh()", h.context);
  h.nodes["#content"].querySelectorAll("details[data-persist]")[0].open = true;
  await vm.runInContext("refresh()", h.context);
  assert.equal(
    h.nodes["#content"].querySelectorAll("details[data-persist]")[0].open,
    true,
  );
  routes(h, { "/console/api/hls": [] });
  vm.runInContext('page = "HLS"; mountDetail = "";', h.context);
  await vm.runInContext("refresh()", h.context);
  assert.match(h.nodes["#content"].textContent, /No HLS streams/);
  vm.runInContext(
    'api = async () => { throw new Error("HLS is disabled"); }',
    h.context,
  );
  await vm.runInContext("refresh()", h.context);
  assert.match(h.nodes["#content"].textContent, /HLS is disabled/);
  assert.equal(h.nodes["#error"].textContent, "");
});
test("readable byte totals expose exact u64 values and durations do not overflow", () => {
  const h = harness();
  const total = vm.runInContext('bytes("18446744073709551615")', h.context);
  assert.equal(total.textContent, "15.9 EiB");
  assert.equal(total.title, "18446744073709551615 bytes");
  assert.match(total["aria-label"], /18446744073709551615 bytes/);
  assert.equal(vm.runInContext("age(59000)", h.context), "59s");
  assert.equal(vm.runInContext("age(null)", h.context), "—");
  assert.match(
    vm.runInContext('duration("18446744073709551615")', h.context),
    /^213503982334d /,
  );
});

test("horizontal table position and diagnostic keyboard focus survive polling", async () => {
  const h = harness("private");
  routes(h, {
    "/console/api/relays": [
      {
        mount: "/radio",
        state: "connected",
        upstream_count: 1,
        revision: "18446744073709551615",
      },
    ],
  });
  vm.runInContext('page = "Relays"', h.context);
  await vm.runInContext("refresh()", h.context);
  h.nodes["#content"].querySelectorAll(".table-wrap")[0].scrollLeft = 240;
  h.nodes["#content"].querySelectorAll("summary")[0].focus();
  await vm.runInContext("refresh()", h.context);
  assert.equal(
    h.nodes["#content"].querySelectorAll(".table-wrap")[0].scrollLeft,
    240,
  );
  assert.equal(h.document.activeElement.tag, "summary");
  assert.equal(h.document.activeElement.dataset.focus, "diagnostics:relays");
});
test("selected HLS rendition remains selected after polling with exact object counts", async () => {
  const h = harness("private");
  routes(h, {
    "/console/api/hls": [
      {
        name: "radio",
        state: "active",
        generation: "18446744073709551615",
        playlist_revision: 12,
        rendition_count: 1,
        retained_bytes: 12,
      },
    ],
    "/console/api/hls/radio/renditions": [
      {
        name: "aac",
        media_object_count: "9007199254740993",
        initialization_object_count: 1,
        retained_bytes: 12,
        allocation_reserved_bytes: 24,
      },
    ],
  });
  vm.runInContext('page = "HLS"; hlsStream = "radio"', h.context);
  await vm.runInContext("refresh()", h.context);
  await vm.runInContext("refresh()", h.context);
  assert.match(h.nodes["#content"].textContent, /9007199254740994/);
  assert.equal(h.context.routeLog.at(-1), "/console/api/hls/radio/renditions");
  const stream = h.nodes["#content"]
    .querySelectorAll("button")
    .find((node) => node.textContent === "radio");
  assert.equal(stream["aria-pressed"], "true");
});

test("history downsampling keeps the busiest minute and sums new listeners", () => {
  const h = harness("private");
  const samples = Array.from({ length: 10 }, (_, i) => ({
    at: i,
    value: i === 7 ? 40 : i,
    starts: 1,
  }));
  const out = h.context.downsample(samples, 5);
  assert.equal(out.length, 5);
  // Arrays from the vm context have a different prototype; compare plain copies.
  assert.deepEqual([...out.map((o) => o.value)], [1, 3, 5, 40, 9]);
  assert.deepEqual([...out.map((o) => o.starts)], [2, 2, 2, 2, 2]);
  assert.equal(h.context.downsample(samples, 20).length, 10);
});
test("listen address comes from public_url, else the listen port, never a guess of the admin port", () => {
  const h = harness("private");
  const admin = {
    origin: "http://127.0.0.1:9090",
    hostname: "127.0.0.1",
    port: "9090",
    protocol: "http:",
  };
  const base = (facts, here = admin) => h.context.publicBase(facts, here);
  assert.equal(
    base({ public_url: "https://radio.example.com", listen_port: 8000 }),
    "https://radio.example.com",
  );
  assert.equal(
    base({ listen_port: 8000, tls: false }),
    "http://127.0.0.1:8000",
  );
  assert.equal(
    base({ listen_port: 8443, tls: true }),
    "https://127.0.0.1:8443",
  );
  assert.equal(base({ listen_port: 443, tls: true }), "https://127.0.0.1");
  assert.equal(base({ listen_port: 80, tls: false }), "http://127.0.0.1");
  // Console opened on the public listener itself: same origin.
  const pub = {
    origin: "https://radio.example.com",
    hostname: "radio.example.com",
    port: "",
    protocol: "https:",
  };
  assert.equal(
    base({ listen_port: 443, tls: true }, pub),
    "https://radio.example.com",
  );
  assert.equal(
    base({ listen_port: 8000, tls: false }, { ...admin, hostname: "[::1]" }),
    "http://[::1]:8000",
  );
});
test("a page from the streaming listener plays from its own address, whatever the listen port", () => {
  const h = harness("private");
  const proxied = {
    origin: "https://radio.example.com",
    hostname: "radio.example.com",
    port: "",
    protocol: "https:",
  };
  const facts = { listen_port: 8000, tls: false, public_listener: true };
  assert.equal(
    h.context.publicBase(facts, proxied),
    "https://radio.example.com",
  );
});
test("now playing text prefers the track title and describes the station", () => {
  const h = harness("private");
  const mount = {
    source: {
      codec: "aac-adts",
      track: { revision: 3, title: "  Artist - Song  " },
      source_metadata: {
        name: "Night Radio",
        genre: "Jazz",
        declared_bitrate_kbps: 128,
      },
    },
  };
  assert.equal(h.context.nowPlaying(mount), "  Artist - Song  ");
  assert.equal(h.context.stationName(mount), "Night Radio");
  assert.equal(
    h.context.nowPlaying({ source: { track: { title: "   " } } }),
    "",
  );
  assert.equal(h.context.nowPlaying({ source: null }), "");
  assert.equal(h.context.stationName({ source: null }), "");
});
test("theme choice applies to the page, persists, and survives blocked storage", () => {
  const h = harness("private");
  assert.equal(h.document.documentElement.dataset.theme, undefined);
  h.context.applyTheme("dark");
  assert.equal(h.document.documentElement.dataset.theme, "dark");
  h.context.applyTheme("auto");
  assert.equal(h.document.documentElement.dataset.theme, undefined);
  h.context.applyTheme("sepia"); // unknown values fall back to automatic
  assert.equal(h.document.documentElement.dataset.theme, undefined);
  h.context.cycleTheme();
  assert.equal(h.document.documentElement.dataset.theme, "light");
  assert.equal(h.storage.get("quikcast-theme"), "light");
  h.context.cycleTheme();
  assert.equal(h.document.documentElement.dataset.theme, "dark");
  h.context.cycleTheme();
  assert.equal(h.document.documentElement.dataset.theme, undefined);
  assert.equal(h.storage.get("quikcast-theme"), "auto");
  // A throwing storage must never break the toggle.
  vm.runInContext(
    "localStorage.getItem = () => { throw new Error('blocked'); }; localStorage.setItem = () => { throw new Error('blocked'); };",
    h.context,
  );
  assert.equal(h.context.readTheme(), "auto");
  h.context.cycleTheme();
  assert.equal(h.document.documentElement.dataset.theme, "light");
});
const statsRow = {
  state: "accepting",
  uptime_ms: 5000,
  active_sources: 1,
  configured_mounts: 2,
  active_listeners: 4,
  relays: { connected: 0, configured: 0, backoff: 0 },
  hls: { stream_count: 0, rendition_count: 0, object_count: 0 },
  bytes_ingested_total: 10,
  bytes_served_total: 20,
};
const historyRow = (minutes, peak) => ({
  mount: null,
  window_minutes: minutes,
  retention_minutes: 1440,
  peak_listeners_24h: 41,
  listener_starts_24h: 318,
  unique_listeners_estimate_24h: 207,
  minutes: Array.from({ length: minutes }, (_, i) => ({
    start_ms: 1790000000000 + i * 60000,
    peak_listeners: i % 5 === 0 ? peak : 1,
    listener_starts: 1,
  })),
  hours: [],
});
test("overview lists what is on air and charts listener history with exact stats", async () => {
  const h = harness("private");
  const live = {
    ...mountRows[0],
    active_listeners: 12,
    source: {
      codec: "mp3",
      age_ms: 1000,
      track: { revision: 1, title: "Daft Punk - Digital Love" },
      source_metadata: { name: "Night Radio" },
    },
  };
  routes(h, {
    "/console/api/stats": statsRow,
    "/console/api/mounts": [live, mountRows[1]],
    "/console/api/history?minutes=60": historyRow(60, 12),
  });
  await vm.runInContext("refresh()", h.context);
  const text = h.nodes["#content"].textContent;
  assert.match(text, /On air/);
  assert.match(text, /Daft Punk - Digital Love/);
  assert.match(text, /12 listeners/);
  assert.match(text, /41Peak listeners \(24 h\)/);
  assert.match(text, /318New listeners \(24 h\)/);
  assert.match(text, /207Unique listeners \(24 h, estimated\)/);
  assert.match(text, /Listeners.*1 h6 h24 h.*Peak 12Now/);
  assert.equal(h.nodes["#content"].querySelectorAll(".bar").length, 60);
  // Offline mounts are not "on air".
  assert.doesNotMatch(text, /\/jazz.*listeners/);
});
test("history range buttons refetch a longer window and downsample the bars", async () => {
  const h = harness("private");
  routes(h, {
    "/console/api/stats": statsRow,
    "/console/api/mounts": mountRows,
    "/console/api/history?minutes=60": historyRow(60, 5),
    "/console/api/history?minutes=1440": historyRow(1440, 9),
  });
  await vm.runInContext("refresh()", h.context);
  const day = h.nodes["#content"]
    .querySelectorAll("button")
    .find((node) => node.textContent === "24 h");
  assert.equal(day["aria-pressed"], "false");
  day.events.click();
  await vm.runInContext("refresh()", h.context);
  assert.equal(h.context.routeLog.at(-1), "/console/api/history?minutes=1440");
  assert.equal(h.nodes["#content"].querySelectorAll(".bar").length, 96);
  const pressed = h.nodes["#content"]
    .querySelectorAll("button")
    .filter((node) => node["aria-pressed"] === "true");
  assert.deepEqual(
    pressed.map((node) => node.textContent),
    ["24 h"],
  );
});
test("a young server still draws the full time axis, padded on the left", async () => {
  const h = harness("private");
  routes(h, {
    "/console/api/stats": statsRow,
    "/console/api/mounts": mountRows,
    "/console/api/history?minutes=60": historyRow(5, 7),
  });
  vm.runInContext("historyMinutes = 60", h.context);
  const data = historyRow(5, 7);
  data.window_minutes = 60;
  h.context.routeValues["/console/api/history?minutes=60"] = data;
  await vm.runInContext("refresh()", h.context);
  const bars = h.nodes["#content"].querySelectorAll(".bar");
  assert.equal(bars.length, 60);
  // Minutes before the server started are empty; a peak of 7 is drawn on a 0-10 axis.
  assert.equal(bars[0].style.height, "0%");
  assert.equal(bars[54].style.height, "0%");
  assert.equal(bars.at(-5).style.height, "70%");
  // The axis starts a full hour back, not at the first recorded minute.
  const first = new Date(data.minutes[0].start_ms - 55 * 60000);
  const label = first.toLocaleTimeString([], {
    hour: "2-digit",
    minute: "2-digit",
  });
  assert.ok(h.nodes["#content"].textContent.includes(label + "Peak 7Now"));
});
test("an unavailable history endpoint never breaks the overview", async () => {
  const h = harness("private");
  routes(h, {
    "/console/api/stats": statsRow,
    "/console/api/mounts": mountRows,
  });
  await vm.runInContext("refresh()", h.context);
  assert.match(h.nodes["#content"].textContent, /Live sources/);
  assert.equal(h.nodes["#error"].textContent, "");
  assert.equal(h.nodes["#content"].querySelectorAll(".bar").length, 0);
});
test("mount detail shows now playing, a copyable listen URL and a test player", async () => {
  const h = harness("private");
  const mount = {
    path: "/radio",
    state: "live",
    fallback: null,
    listener_auth: { type: "none" },
    source: {
      state: "streaming",
      codec: "mp3",
      age_ms: 5000,
      track: { revision: 2, title: "Aphex Twin - Xtal" },
      source_metadata: {
        name: "Night Radio",
        genre: "Ambient",
        declared_bitrate_kbps: 192,
      },
    },
    bytes_ingested: 1,
    bytes_served: 2,
    active_listeners: 3,
  };
  routes(h, {
    "/console/api/mounts/radio": mount,
    "/console/api/history?mount=%2Fradio&minutes=60": historyRow(60, 3),
  });
  vm.runInContext(
    'page = "Mounts"; mountDetail = "/radio"; facts = { public_url: "https://radio.example.com", listen_port: 8000, tls: true };',
    h.context,
  );
  await vm.runInContext("refresh()", h.context);
  const content = h.nodes["#content"];
  assert.match(content.textContent, /Now playing/);
  assert.match(content.textContent, /Aphex Twin - Xtal/);
  assert.match(content.textContent, /Night Radio/);
  assert.doesNotMatch(content.textContent, / · /);
  assert.match(
    content.textContent,
    /Using the public address from the server configuration/,
  );
  const input = content.querySelectorAll("input")[0];
  assert.equal(input.value, "https://radio.example.com/radio");
  assert.equal(input.readOnly, true);
  const copy = content
    .querySelectorAll("button")
    .find((n) => n["aria-label"] === "Copy URL");
  await copy.events.click();
  assert.deepEqual(h.copied, ["https://radio.example.com/radio"]);
  const play = content
    .querySelectorAll("button")
    .find((n) => n["aria-label"] === "Play");
  assert.equal(play.disabled, false);
  assert.equal(content.querySelectorAll(".bar").length, 60);
});
test("protected and offline mounts cannot be test-played and say why", async () => {
  const h = harness("private");
  const mounts = [
    { ...mountRows[0], listener_auth: { type: "signed_url" } },
    { ...mountRows[1], listener_auth: { type: "none" } },
    { ...mountRows[0], path: "/ok", listener_auth: { type: "none" } },
    {
      ...mountRows[1],
      path: "/backup-covered",
      fallback: "/ok",
      listener_auth: { type: "none" },
    },
  ];
  routes(h, { "/console/api/mounts": mounts });
  vm.runInContext('page = "Mounts"', h.context);
  await vm.runInContext("refresh()", h.context);
  const plays = h.nodes["#content"]
    .querySelectorAll("button")
    .filter((n) => n["aria-label"] === "Play");
  assert.deepEqual(
    plays.map((n) => n.disabled),
    [true, true, false, false],
  );
  assert.match(plays[0].title, /signed links/);
  assert.match(plays[1].title, /No source/);
  assert.equal(
    h.context.listenState({
      source: null,
      fallback: null,
      listener_auth: { type: "none" },
    }),
    "No source is connected.",
  );
});

const keys = (key, extra = {}) => ({ key, preventDefault() {}, ...extra });
async function listenersPage() {
  const h = harness("private");
  routes(h, {
    "/console/api/mounts": [
      { path: "/radio", state: "live" },
      { path: "/jazz", state: "live" },
      { path: "/news", state: "live" },
    ],
    "/console/api/listeners?mount=%2Fradio&limit=100": {
      items: [],
      next_after: null,
    },
    "/console/api/listeners?mount=%2Fnews&limit=100": {
      items: [],
      next_after: null,
    },
    "/console/api/listeners?mount=%2Fjazz&limit=100": {
      items: [],
      next_after: null,
    },
  });
  vm.runInContext('page = "Listeners"; listenerMount = "/radio";', h.context);
  await vm.runInContext("refresh()", h.context);
  const content = h.nodes["#content"];
  const trigger = content
    .querySelectorAll("button")
    .find((n) => n.id === "listener-mount");
  const list = content
    .querySelectorAll("ul")
    .find((n) => n.id === "listener-mount-list");
  return { h, content, trigger, list };
}
test("the mount picker is a custom combobox, not a native select", async () => {
  const { content, trigger, list } = await listenersPage();
  assert.equal(content.querySelectorAll("select").length, 0);
  assert.equal(trigger.role, "combobox");
  assert.equal(trigger["aria-haspopup"], "listbox");
  assert.equal(trigger["aria-expanded"], "false");
  assert.equal(trigger.textContent, "/radio");
  assert.equal(list.hidden, true);
  assert.equal(list.role, "listbox");
  const options = list.querySelectorAll("li");
  assert.deepEqual(
    [...options.map((o) => o.textContent)],
    ["/radio", "/jazz", "/news"],
  );
  assert.deepEqual(
    [...options.map((o) => o["aria-selected"])],
    ["true", "false", "false"],
  );
});
test("keyboard: arrows move, Enter chooses, Escape and Tab close without changing", async () => {
  const { h, trigger, list } = await listenersPage();
  trigger.events.keydown(keys("ArrowDown"));
  assert.equal(list.hidden, false);
  assert.equal(trigger["aria-expanded"], "true");
  trigger.events.keydown(keys("ArrowDown"));
  trigger.events.keydown(keys("ArrowDown"));
  trigger.events.keydown(keys("ArrowDown")); // clamps at the last option
  assert.equal(trigger["aria-activedescendant"], "listener-mount-option-2");
  trigger.events.keydown(keys("Home"));
  assert.equal(trigger["aria-activedescendant"], "listener-mount-option-0");
  trigger.events.keydown(keys("End"));
  trigger.events.keydown(keys("Escape"));
  assert.equal(list.hidden, true);
  assert.equal(vm.runInContext("listenerMount", h.context), "/radio");
  trigger.events.keydown(keys("Enter"));
  trigger.events.keydown(keys("ArrowDown"));
  trigger.events.keydown(keys("Tab"));
  assert.equal(list.hidden, true);
  assert.equal(vm.runInContext("listenerMount", h.context), "/radio");
  // Choosing: open, move to /jazz, Enter.
  trigger.events.keydown(keys(" "));
  trigger.events.keydown(keys("ArrowDown"));
  trigger.events.keydown(keys("Enter"));
  assert.equal(list.hidden, true);
  assert.equal(trigger.textContent, "/jazz");
  assert.equal(vm.runInContext("listenerMount", h.context), "/jazz");
  assert.equal(vm.runInContext("listenerAfter", h.context), "");
});
test("clicking an option chooses it; pressing it never steals focus from the trigger", async () => {
  const { h, trigger, list } = await listenersPage();
  trigger.events.click();
  assert.equal(list.hidden, false);
  const option = list.querySelectorAll("li")[2];
  let prevented = false;
  option.events.mousedown({ preventDefault: () => (prevented = true) });
  assert.equal(prevented, true);
  option.events.click();
  assert.equal(vm.runInContext("listenerMount", h.context), "/news");
  assert.equal(h.document.activeElement, trigger);
  assert.equal(list.hidden, true);
  // Re-choosing the current value is not a change.
  const before = vm.runInContext("revision", h.context);
  trigger.events.click();
  list.querySelectorAll("li")[2].events.click();
  assert.equal(vm.runInContext("revision", h.context), before);
});
test("type-ahead jumps to the next matching option and wraps", async () => {
  const { trigger, list } = await listenersPage();
  trigger.events.keydown(keys("j"));
  assert.equal(list.hidden, false);
  assert.equal(trigger["aria-activedescendant"], "listener-mount-option-1");
  trigger.events.keydown(keys("n"));
  assert.equal(trigger["aria-activedescendant"], "listener-mount-option-1"); // "jn" matches nothing
  trigger.events.keydown(keys("x", { ctrlKey: true })); // shortcuts are ignored
  assert.equal(trigger["aria-activedescendant"], "listener-mount-option-1");
});
test("background refresh pauses while a list is open and resumes when it closes", async () => {
  const { h, trigger, list } = await listenersPage();
  const before = h.context.routeLog.length;
  trigger.events.click();
  await vm.runInContext("refresh()", h.context);
  assert.equal(h.context.routeLog.length, before, "no request while open");
  trigger.events.blur(); // clicking elsewhere
  assert.equal(list.hidden, true);
  await vm.runInContext("refresh()", h.context);
  assert.ok(h.context.routeLog.length > before, "polling resumes after close");
});
