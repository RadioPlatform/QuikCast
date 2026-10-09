// Sources are the static build output: no bundler, runtime Node or CDN required.
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { Script } from "node:vm";
for (const name of [
  "login.html",
  "operator.html",
  "public.html",
  "style.css",
  "app.js",
  "vendor/uikit.min.css",
]) {
  const data = readFileSync(
    fileURLToPath(new URL(name, import.meta.url)),
    "utf8",
  );
  if (!data.trim()) throw new Error("Empty embedded asset: " + name);
  if (
    name.startsWith("vendor/")
      ? /(?:@import|url\()\s*["']?https?:/i.test(data)
      : /https?:\/\//.test(data)
  )
    throw new Error("External runtime reference: " + name);
  if (
    name.endsWith(".html") &&
    (!data.includes("/ui/app.js") ||
      !data.includes("/ui/style.css") ||
      !data.includes("/ui/uikit.min.css"))
  )
    throw new Error("Missing asset reference");
  if (name.endsWith(".js")) new Script(data);
}
console.log("Static embedded assets verified (6 files)");

const vendor = readFileSync(new URL("vendor/uikit.min.css", import.meta.url));
const upstream = readFileSync(
  new URL("node_modules/uikit/dist/css/uikit.min.css", import.meta.url),
);
if (!vendor.equals(upstream))
  throw new Error(
    "Vendored UIkit differs from pinned package; run npm run vendor",
  );
