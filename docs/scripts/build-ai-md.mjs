// Builds docs/public/ai.md: one Markdown file with the whole documentation, for AI agents.
//
//   npm run ai          write docs/public/ai.md
//   npm run ai:check    fail if docs/public/ai.md is out of date (used in CI)
//
// Layout: the hand-written intro (docs/internal/ai-intro.md), then every guide and
// reference page in sidebar order (headings demoted one level, VitePress containers
// turned into block quotes, links turned into `(see "Page title")`, images dropped),
// then the example configs as appendices.
import { readFileSync, writeFileSync, readdirSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join, relative } from "node:path";

const docs = join(dirname(fileURLToPath(import.meta.url)), "..");
const repo = join(docs, "..");
const OUT = join(docs, "public", "ai.md");

// Keep in step with the sidebar in .vitepress/config.mts. A page that is on disk but not
// listed here makes the build fail, so a new page cannot be forgotten.
const PARTS = [
  ["Part 1: Getting started", ["guide/introduction", "guide/installation", "guide/quickstart", "guide/connect-encoder"]],
  ["Part 2: Streaming", ["guide/mounts", "guide/fallback", "guide/silence", "guide/relays", "guide/replicas", "guide/hls", "guide/dash", "guide/icecast-api"]],
  ["Part 3: Security", ["guide/access-control", "guide/rules", "guide/signed-urls", "guide/url-auth", "guide/https-and-proxies"]],
  ["Part 4: Running it", ["guide/operator-console", "guide/monitoring", "guide/production", "guide/dokploy", "guide/troubleshooting"]],
  ["Part 5: Reference", ["reference/configuration", "reference/cli", "reference/rules", "reference/management-api", "reference/hls-ingest-api", "reference/metrics", "reference/limits", "reference/glossary"]],
  ["Part 6: Client libraries", ["clients/index", "clients/php"]],
];
const APPENDICES = [
  ["A", "config/quikcast.reference.toml", "every option, commented"],
  ["B", "config/quikcast.example.toml", "short starting point"],
  ["C", "config/quikcast.docker.toml", "container starting point"],
];

// Pages that are an interactive tool, with nothing for an agent to read.
const INTERACTIVE = new Set(["reference/config-generator"]);

const read = (path) => readFileSync(path, "utf8");
const listed = new Set(PARTS.flatMap(([, pages]) => pages));
for (const dir of ["guide", "clients", "reference"]) {
  for (const file of readdirSync(join(docs, dir))) {
    const page = `${dir}/${file.slice(0, -3)}`;
    if (file.endsWith(".md") && !listed.has(page) && !INTERACTIVE.has(page)) {
      throw new Error(`docs/${dir}/${file} is not listed in PARTS in scripts/build-ai-md.mjs`);
    }
  }
}

const titles = new Map();
for (const page of listed) {
  const first = read(join(docs, `${page}.md`)).split("\n").find((l) => /^# /.test(l));
  if (!first) throw new Error(`${page}.md has no # title`);
  titles.set(page, first.slice(2).trim());
}

// "/guide/mounts#supported-formats" or "./mounts.md" -> "guide/mounts"
function resolvePage(href, from) {
  let path = href.split("#")[0].split("?")[0];
  if (!path) return from;
  if (path.startsWith("/")) path = path.slice(1);
  else path = relative(docs, join(docs, dirname(from), path)).replace(/\\/g, "/");
  return path.replace(/\.md$/, "").replace(/\/$/, "");
}

function convertLinks(line, from) {
  return line
    .replace(/!\[[^\]]*\]\([^)]*\)/g, "")
    .replace(/\[((?:[^[\]\\]|\\.|\[[^\]]*\])+)\]\(((?:[^()\s]|\([^()\s]*\))+)\)/g, (all, text, href, offset, whole) => {
      // Wikipedia links are explainers for people; an agent already knows the term.
      if (/^https?:\/\/[a-z.]*wikipedia\.org\//i.test(href)) return text;
      if (/^[a-z][a-z0-9+.-]*:/i.test(href)) return all; // http(s), mailto
      const page = resolvePage(href, from);
      if (page === from || !titles.has(page)) return text;
      const title = titles.get(page);
      // "see [Metrics](...)" -> `see "Metrics"`; otherwise keep the words and add the pointer.
      if (/\bsee $/i.test(whole.slice(0, offset)) || text.toLowerCase() === title.toLowerCase()) return `"${title}"`;
      return `${text} (see "${title}")`;
    });
}

const LABELS = { tip: "Tip", warning: "Warning", danger: "Danger", info: "Note", note: "Note", details: "Details" };

function convertPage(page) {
  const out = [];
  const stack = []; // open containers: { quote: bool }
  let fence = null;
  const quote = () => stack.filter((c) => c.quote).length;
  const push = (line) => {
    const q = quote();
    out.push(q === 0 ? line : `${"> ".repeat(q)}${line}`.replace(/ +$/, ""));
  };
  for (const raw of read(join(docs, `${page}.md`)).split("\n")) {
    if (fence) {
      push(raw);
      if (raw.trim().startsWith(fence)) fence = null;
      continue;
    }
    const open = raw.match(/^(`{3,}|~{3,})(.*)$/);
    if (open) {
      fence = open[1];
      const label = open[2].match(/^(\S*)\s*\[([^\]]+)\]\s*$/);
      if (label) {
        push(`**${label[2]}**`);
        push("");
        push(open[1] + label[1]);
      } else push(raw);
      continue;
    }
    const container = raw.match(/^(:{3,})\s*([a-z-]+)?\s*(.*)$/);
    if (container) {
      if (!container[2]) {
        const closed = stack.pop();
        if (closed?.quote) out.push("");
        continue;
      }
      const type = container[2];
      if (type === "code-group") {
        stack.push({ quote: false });
        continue;
      }
      const title = container[3].trim();
      const label = LABELS[type] ?? type;
      stack.push({ quote: true });
      push(`**${label}${title ? `: ${title}` : ""}**`);
      push("");
      continue;
    }
    let line = raw;
    const heading = line.match(/^(#{1,5}) (.*)$/);
    if (heading) line = `${"#".repeat(heading[1].length + 1)} ${heading[2].replace(/\s*\{#[^}]+\}\s*$/, "")}`;
    push(convertLinks(line, page));
  }
  return out.join("\n").replace(/\n{3,}/g, "\n\n").trim();
}

function build() {
  const intro = read(join(docs, "internal", "ai-intro.md"));
  const toc = [
    ...PARTS.map(([name, pages]) => `- ${name}: ${pages.map((p) => titles.get(p)).join(", ")}`),
    ...APPENDICES.map(([letter, file, what]) => `- Appendix ${letter}: ${file} (${what})`),
  ].join("\n");
  if (!intro.includes("<!-- TOC -->")) throw new Error("docs/internal/ai-intro.md needs a <!-- TOC --> line");
  const sections = [intro.replace("<!-- TOC -->", toc).trimEnd()];
  for (const [name, pages] of PARTS) {
    sections.push(`---\n\n# ${name}\n\n${pages.map(convertPage).join("\n\n")}`);
  }
  for (const [letter, file, what] of APPENDICES) {
    sections.push(`---\n\n# Appendix ${letter}: ${file} (${what})\n\n\`\`\`toml\n${read(join(repo, file)).trimEnd()}\n\`\`\``);
  }
  return `${sections.join("\n\n")}\n`;
}

const text = build();
if (process.argv.includes("--check")) {
  let current = "";
  try {
    current = read(OUT);
  } catch {}
  if (current !== text) {
    console.error("docs/public/ai.md is out of date. Run: npm --prefix docs run ai");
    process.exit(1);
  }
  console.log("docs/public/ai.md is up to date.");
} else {
  writeFileSync(OUT, text);
  console.log(`Wrote docs/public/ai.md (${text.split("\n").length} lines).`);
}
