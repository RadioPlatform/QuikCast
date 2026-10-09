import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import vm from "node:vm";
const source = readFileSync(new URL("app.js", import.meta.url), "utf8");
function harness(mode = "public") {
  class Node {
    constructor() {
      this.children = [];
      this.dataset = {};
      this.textContent = "";
      this.classList = { add() {} };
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
    addEventListener() {}
    contains() {
      return false;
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
    createElement: () => new Node(),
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
    assert.match(html, /href="\/ui\/uikit.min.css"/);
  }
  const css = readFileSync(new URL("style.css", import.meta.url), "utf8");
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
