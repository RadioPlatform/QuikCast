// Generated CSS is checked in so Rust builds never require Node.
import { readFileSync } from "node:fs";
import { Script } from "node:vm";
const REPOSITORY_LINK =
  /<a\s+class="public-github"\s+href="https:\/\/github\.com\/RadioPlatform\/QuikCast"\s+target="_blank"\s+rel="noopener noreferrer"\s+aria-label="Quikcast on GitHub"\s+title="Quikcast on GitHub"\s*>/;
for (const name of [
  "login.html",
  "operator.html",
  "public.html",
  "style.css",
  "app.js",
]) {
  const data = readFileSync(new URL(name, import.meta.url), "utf8");
  if (!data.trim()) throw new Error("Empty embedded asset: " + name);
  // The status page header links to the project; nothing else may leave the server.
  const checked =
    name === "public.html" ? data.replace(REPOSITORY_LINK, "") : data;
  if (
    /(?:@import|url\()\s*["']?https?:|(?:src|href)=["']https?:/i.test(checked)
  )
    throw new Error("External runtime reference: " + name);
  if (
    name.endsWith(".html") &&
    (!data.includes("/console/app.js") || !data.includes("/console/style.css"))
  )
    throw new Error("Missing asset reference: " + name);
  if (name.endsWith(".js")) new Script(data);
}
console.log("Static embedded assets verified (5 files)");
