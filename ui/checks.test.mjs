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
  const document = {
    body: { dataset: { mode } },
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
  assert.equal(h.redirect(), "/ui");
  assert.equal(h.nodes["#content"].children.length, 0);
});
test("embedded pages have no external assets, inline scripts or unsafe HTML sinks", () => {
  assert.doesNotMatch(
    source,
    /innerHTML|outerHTML|insertAdjacentHTML|https?:\/\//,
  );
  for (const file of ["login.html", "public.html", "operator.html"]) {
    const html = readFileSync(new URL(file, import.meta.url), "utf8");
    assert.doesNotMatch(html, /https?:\/\/|onclick=|<script>(?!<\/script>)/);
    assert.match(html, /lang="en"/);
    assert.match(html, /role="alert"/);
    assert.match(html, /href="\/ui\/style.css"/);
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
    'mutate("/ui/api/server/drain", "POST", "Drain server")',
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
    'mutate("/ui/api/server/drain", "POST", "Drain server")',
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
  routes(h, { "/ui/api/mounts": mountRows });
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
    "/ui/api/mounts": mountRows,
    "/ui/api/listeners?mount=%2Fradio&limit=100&after=18446744073709551615": {
      items: [],
      next_after: null,
    },
    "/ui/api/listeners?mount=%2Fjazz&limit=100": {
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
  h.context.routeValues["/ui/api/mounts"] = [mountRows[1]];
  await vm.runInContext("refresh()", h.context);
  assert.equal(
    h.context.routeLog.at(-1),
    "/ui/api/listeners?mount=%2Fjazz&limit=100",
  );
});
test("open diagnostics persist and distinguish disabled HLS from an empty stream list", async () => {
  const h = harness("private");
  routes(h, {
    "/ui/api/mounts/radio": {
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
  routes(h, { "/ui/api/hls": [] });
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
    "/ui/api/relays": [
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
    "/ui/api/hls": [
      {
        name: "radio",
        state: "active",
        generation: "18446744073709551615",
        playlist_revision: 12,
        rendition_count: 1,
        retained_bytes: 12,
      },
    ],
    "/ui/api/hls/radio/renditions": [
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
  assert.equal(h.context.routeLog.at(-1), "/ui/api/hls/radio/renditions");
  const stream = h.nodes["#content"]
    .querySelectorAll("button")
    .find((node) => node.textContent === "radio");
  assert.equal(stream["aria-pressed"], "true");
});
