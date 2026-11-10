// Generated CSS is checked in so Rust builds never require Node.
import { readFileSync } from "node:fs";
import { Script } from "node:vm";
for (const name of [
  "login.html",
  "operator.html",
  "public.html",
  "style.css",
  "app.js",
]) {
  const data = readFileSync(new URL(name, import.meta.url), "utf8");
  if (!data.trim()) throw new Error("Empty embedded asset: " + name);
  if (/(?:@import|url\()\s*["']?https?:|(?:src|href)=["']https?:/i.test(data))
    throw new Error("External runtime reference: " + name);
  if (
    name.endsWith(".html") &&
    (!data.includes("/console/app.js") || !data.includes("/console/style.css"))
  )
    throw new Error("Missing asset reference: " + name);
  if (name.endsWith(".js")) new Script(data);
}
console.log("Static embedded assets verified (5 files)");
